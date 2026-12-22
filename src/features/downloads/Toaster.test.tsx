import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import {
  act,
  cleanup,
  fireEvent,
  render,
  renderHook,
  screen,
  within,
} from "@testing-library/react";
import type { ReactNode } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { useClipboardUrlEvents } from "./api";
import { makeRow } from "./fixtures";
import { useToast } from "./store";
import { CLIPBOARD_TOAST_MS, INFO_TOAST_MS, Toaster } from "./Toaster";

const mocks = vi.hoisted(() => {
  const handlers: Array<(event: { payload: { url: string } }) => void> = [];
  const unlisten = vi.fn();
  return {
    handlers,
    unlisten,
    enqueueSmart: vi.fn(),
    clipboardUrl: {
      listen: vi.fn(async (cb: (event: { payload: { url: string } }) => void) => {
        handlers.push(cb);
        return unlisten;
      }),
    },
  };
});

vi.mock("@/bindings", () => ({
  commands: { enqueueSmart: mocks.enqueueSmart },
  events: { clipboardUrl: mocks.clipboardUrl },
}));

const A = "https://example.com/a";
const B = "https://example.com/b";

const client = new QueryClient();

function wrapper({ children }: { children: ReactNode }) {
  return <QueryClientProvider client={client}>{children}</QueryClientProvider>;
}

/** The live region stays in the DOM but contains no notice. */
function expectNoToast() {
  const region = screen.getByRole("status");
  expect(region.getAttribute("aria-live")).toBe("polite");
  expect(region.childElementCount).toBe(0);
  expect(region.textContent).toBe("");
  expect(within(region).queryAllByRole("button")).toHaveLength(0);
}

function show(url: string) {
  act(() => useToast.getState().show({ kind: "clipboard", url }));
}

beforeEach(() => {
  vi.useFakeTimers();
  mocks.handlers.length = 0;
  mocks.enqueueSmart.mockReset();
  mocks.enqueueSmart.mockResolvedValue({ status: "ok", data: [makeRow()] });
  useToast.setState({ toast: null });
});

afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

describe("Toaster: copied link", () => {
  it("shows the link with Download, Analyze and Ignore", () => {
    render(<Toaster onAnalyze={vi.fn()} />, { wrapper });
    expectNoToast();
    show(A);
    expect(screen.getByRole("status").textContent).toContain(`Link copied: ${A}`);
    for (const name of ["Download", "Analyze", "Ignore"]) {
      expect(screen.getByRole("button", { name })).toBeTruthy();
    }
  });

  it("Download uses enqueueSmart and closes the notice", async () => {
    render(<Toaster onAnalyze={vi.fn()} />, { wrapper });
    show(A);
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Download" }));
    });
    expect(mocks.enqueueSmart).toHaveBeenCalledWith(A);
    // The result appears in place of the invitation, no longer the link.
    expect(screen.queryByRole("button", { name: "Ignore" })).toBeNull();
    expect(useToast.getState().toast).toMatchObject({
      kind: "info",
      message: "1 download added",
    });
  });

  it("Analyze passes the link to whoever opens the dialog and closes the notice", () => {
    const onAnalyze = vi.fn();
    render(<Toaster onAnalyze={onAnalyze} />, { wrapper });
    show(A);
    fireEvent.click(screen.getByRole("button", { name: "Analyze" }));
    expect(onAnalyze).toHaveBeenCalledWith(A);
    expectNoToast();
  });

  it("Ignore closes the notice without doing anything else", async () => {
    const onAnalyze = vi.fn();
    render(<Toaster onAnalyze={onAnalyze} />, { wrapper });
    show(A);
    fireEvent.click(screen.getByRole("button", { name: "Ignore" }));
    await act(async () => {});
    expectNoToast();
    expect(mocks.enqueueSmart).not.toHaveBeenCalled();
    expect(onAnalyze).not.toHaveBeenCalled();
  });

  it("disappears on its own after 15 seconds", () => {
    render(<Toaster onAnalyze={vi.fn()} />, { wrapper });
    show(A);
    act(() => vi.advanceTimersByTime(CLIPBOARD_TOAST_MS - 1));
    expect(screen.getByRole("status")).toBeTruthy();
    act(() => vi.advanceTimersByTime(1));
    expectNoToast();
  });

  it("only one remains: the latest wins and the timer restarts", () => {
    render(<Toaster onAnalyze={vi.fn()} />, { wrapper });
    show(A);
    act(() => vi.advanceTimersByTime(10_000));
    show(B);
    expect(screen.getAllByRole("status")).toHaveLength(1);
    expect(screen.getByRole("status").textContent).toContain(B);
    expect(screen.getByRole("status").textContent).not.toContain(A);
    // 10 s after the second (20 s after the first): still visible.
    act(() => vi.advanceTimersByTime(10_000));
    expect(screen.getByRole("status")).toBeTruthy();
    act(() => vi.advanceTimersByTime(5_000));
    expectNoToast();
  });
});

describe("Toaster: timer pause (WCAG 2.2.1)", () => {
  it("with the pointer over the notice it does not expire, and restarts when it leaves", () => {
    render(<Toaster onAnalyze={vi.fn()} />, { wrapper });
    show(A);
    const region = screen.getByRole("status");
    fireEvent.mouseEnter(region);
    act(() => vi.advanceTimersByTime(CLIPBOARD_TOAST_MS * 3));
    expect(region.textContent).toContain(A);
    fireEvent.mouseLeave(region);
    act(() => vi.advanceTimersByTime(CLIPBOARD_TOAST_MS - 1));
    expect(region.textContent).toContain(A);
    act(() => vi.advanceTimersByTime(1));
    expectNoToast();
  });

  it("with the focus on an action it does not expire, and restarts when the focus leaves", () => {
    render(<Toaster onAnalyze={vi.fn()} />, { wrapper });
    show(A);
    const button = screen.getByRole("button", { name: "Analyze" });
    act(() => button.focus());
    act(() => vi.advanceTimersByTime(CLIPBOARD_TOAST_MS * 3));
    expect(screen.getByRole("status").textContent).toContain(A);
    act(() => button.blur());
    act(() => vi.advanceTimersByTime(CLIPBOARD_TOAST_MS));
    expectNoToast();
  });

  it("moving the focus between the actions of the same notice does not restart it", () => {
    render(<Toaster onAnalyze={vi.fn()} />, { wrapper });
    show(A);
    act(() => screen.getByRole("button", { name: "Download" }).focus());
    act(() => screen.getByRole("button", { name: "Analyze" }).focus());
    act(() => vi.advanceTimersByTime(CLIPBOARD_TOAST_MS * 2));
    expect(screen.getByRole("status").textContent).toContain(A);
  });
});

describe("useClipboardUrlEvents", () => {
  it("the clipboard://url event shows the notice and the listener closes on unmount", async () => {
    const { unmount } = renderHook(() => useClipboardUrlEvents(), { wrapper });
    await act(async () => {});
    expect(mocks.handlers).toHaveLength(1);
    act(() => mocks.handlers[0]?.({ payload: { url: A } }));
    expect(useToast.getState().toast).toMatchObject({ kind: "clipboard", url: A });
    unmount();
    await act(async () => {});
    expect(mocks.unlisten).toHaveBeenCalled();
  });
});

describe("Toaster: focus after an action", () => {
  it("the next notice still expires after closing one with the keyboard", () => {
    render(<Toaster onAnalyze={vi.fn()} />, { wrapper });
    act(() => useToast.getState().show({ kind: "info", message: "one" }));
    const close = screen.getByRole("button", { name: "Close" });
    act(() => close.focus());
    act(() => close.click());
    act(() => useToast.getState().show({ kind: "info", message: "two" }));
    act(() => vi.advanceTimersByTime(INFO_TOAST_MS + 1));
    expect(useToast.getState().toast).toBeNull();
  });

  it("the focus returns to where it was before entering the notice", () => {
    render(<Toaster onAnalyze={vi.fn()} />, { wrapper });
    const before = document.body.appendChild(document.createElement("button"));
    act(() => before.focus());
    act(() => useToast.getState().show({ kind: "info", message: "one" }));
    const close = screen.getByRole("button", { name: "Close" });
    act(() => close.focus());
    act(() => close.click());
    expect(document.activeElement).toBe(before);
    before.remove();
  });
});
