import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Settings_Serialize } from "@/bindings";
import { makeSettings } from "../settings/fixtures";
import { DownloadsPage } from "./DownloadsPage";
import { makeRow } from "./fixtures";
import { NoticeBanner } from "./NoticeBanner";
import { useAnalyzeTarget, useNotice, useToast } from "./store";

const mocks = vi.hoisted(() => ({
  listDownloads: vi.fn(),
  getSettings: vi.fn(),
  setSettings: vi.fn(),
  enqueueSmart: vi.fn(),
  importUrlList: vi.fn(),
  analyzeUrl: vi.fn(),
  defaultOutputDir: vi.fn(),
  enqueue: vi.fn(),
}));

vi.mock("@/bindings", () => ({ commands: mocks, events: {} }));

const LINK = "https://example.com/watch?v=abc";

function renderPage(settings: Settings_Serialize = makeSettings()) {
  mocks.getSettings.mockResolvedValue({ status: "ok", data: settings });
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const onOpenSettings = vi.fn();
  const onOpenSubscriptions = vi.fn();
  render(
    <QueryClientProvider client={client}>
      <DownloadsPage onOpenSettings={onOpenSettings} onOpenSubscriptions={onOpenSubscriptions} />
      <NoticeBanner />
    </QueryClientProvider>,
  );
  return { onOpenSettings, onOpenSubscriptions };
}

async function settled() {
  const toggle = await screen.findByRole("switch", { name: "Smart Mode" });
  await waitFor(() => expect((toggle as HTMLInputElement).disabled).toBe(false));
  return toggle as HTMLInputElement;
}

function paste(text: string) {
  fireEvent.paste(document.body, { clipboardData: { getData: () => text } });
}

beforeEach(() => {
  for (const fn of Object.values(mocks)) fn.mockReset();
  mocks.listDownloads.mockResolvedValue({
    status: "ok",
    data: { items: [], nextCursor: null },
  });
  // The analysis never finishes: it is enough to see the dialog open.
  mocks.analyzeUrl.mockReturnValue(new Promise(() => {}));
  mocks.setSettings.mockImplementation(async (s: Settings_Serialize) => ({
    status: "ok",
    data: { ...makeSettings(), ...s },
  }));
  mocks.enqueueSmart.mockResolvedValue({ status: "ok", data: [makeRow()] });
  useAnalyzeTarget.setState({ url: null });
  useToast.setState({ toast: null });
  useNotice.setState({ error: null });
});

afterEach(cleanup);

describe("Smart Mode in the top bar", () => {
  it("the toggle saves smartMode right away and the button becomes Download", async () => {
    renderPage();
    const toggle = await settled();
    expect(toggle.checked).toBe(false);
    expect(screen.getByRole("button", { name: "Analyze" })).toBeTruthy();

    fireEvent.click(toggle);
    await waitFor(() => expect(mocks.setSettings).toHaveBeenCalledTimes(1));
    expect(mocks.setSettings.mock.calls[0]?.[0]).toMatchObject({ smartMode: true });
    expect(await screen.findByRole("button", { name: "Download" })).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Analyze" })).toBeNull();
    expect(((await settled()) as HTMLInputElement).checked).toBe(true);
  });

  it("a save error stays visible and Smart Mode does not change", async () => {
    mocks.setSettings.mockResolvedValue({
      status: "error",
      error: [{ field: "smartMode", message: "Cannot be changed now." }],
    });
    renderPage();
    fireEvent.click(await settled());
    expect(await screen.findByText("Cannot be changed now.")).toBeTruthy();
    expect(screen.getByRole("button", { name: "Analyze" })).toBeTruthy();
  });

  it("without Smart Mode the link from the bar opens the analysis", async () => {
    renderPage();
    await settled();
    fireEvent.change(screen.getByLabelText("Link to download"), { target: { value: LINK } });
    fireEvent.click(screen.getByRole("button", { name: "Analyze" }));
    await waitFor(() => expect(useAnalyzeTarget.getState().url).toBe(LINK));
    expect(await screen.findByRole("dialog", { name: "Link analysis", hidden: true })).toBeTruthy();
    await act(async () => {});
    expect(mocks.enqueueSmart).not.toHaveBeenCalled();
  });

  it("with Smart Mode the link from the bar is queued without a dialog", async () => {
    renderPage(makeSettings({ smartMode: true }));
    await screen.findByRole("button", { name: "Download" });
    fireEvent.change(screen.getByLabelText("Link to download"), { target: { value: LINK } });
    fireEvent.click(screen.getByRole("button", { name: "Download" }));
    await waitFor(() => expect(mocks.enqueueSmart).toHaveBeenCalledWith(LINK));
    expect(useAnalyzeTarget.getState().url).toBeNull();
    expect(screen.queryByRole("dialog", { hidden: true })).toBeNull();
    await waitFor(() =>
      expect(useToast.getState().toast).toMatchObject({
        kind: "info",
        message: "1 download added",
      }),
    );
  });

  it("Ctrl+V without Smart Mode opens the analysis", async () => {
    renderPage();
    await settled();
    paste(LINK);
    await waitFor(() => expect(useAnalyzeTarget.getState().url).toBe(LINK));
    expect(mocks.enqueueSmart).not.toHaveBeenCalled();
  });

  it("Ctrl+V with Smart Mode queues the link", async () => {
    renderPage(makeSettings({ smartMode: true }));
    await screen.findByRole("button", { name: "Download" });
    paste(LINK);
    await waitFor(() => expect(mocks.enqueueSmart).toHaveBeenCalledWith(LINK));
    await act(async () => {});
    expect(useAnalyzeTarget.getState().url).toBeNull();
  });

  it("Ctrl+V is ignored if a modal dialog is open", async () => {
    renderPage(makeSettings({ smartMode: true }));
    await screen.findByRole("button", { name: "Download" });
    const dialog = document.createElement("dialog");
    dialog.setAttribute("open", "");
    document.body.append(dialog);
    try {
      paste(LINK);
      await act(async () => {});
      expect(mocks.enqueueSmart).not.toHaveBeenCalled();
      expect(useAnalyzeTarget.getState().url).toBeNull();
    } finally {
      dialog.remove();
    }
  });

  it("Ctrl+V ignores text that is not a link", async () => {
    renderPage(makeSettings({ smartMode: true }));
    await screen.findByRole("button", { name: "Download" });
    paste("not a link");
    await act(async () => {});
    expect(mocks.enqueueSmart).not.toHaveBeenCalled();
    expect(useAnalyzeTarget.getState().url).toBeNull();
  });

  it("the enqueueSmart error shows in the notice", async () => {
    mocks.enqueueSmart.mockResolvedValue({
      status: "error",
      error: { code: "unsupported", message: "Site not supported.", detail: null },
    });
    renderPage(makeSettings({ smartMode: true }));
    await screen.findByRole("button", { name: "Download" });
    paste(LINK);
    expect(await screen.findByText("Site not supported.")).toBeTruthy();
  });
});

describe("Import URL list", () => {
  it("queues the links and reports how many were added", async () => {
    mocks.importUrlList.mockResolvedValue({ status: "ok", data: [makeRow(), makeRow()] });
    renderPage();
    fireEvent.click(await screen.findByRole("button", { name: "Import URL list…" }));
    await waitFor(() =>
      expect(useToast.getState().toast).toMatchObject({
        kind: "info",
        message: "2 downloads added",
      }),
    );
  });

  it("if the user cancels it shows nothing", async () => {
    mocks.importUrlList.mockResolvedValue({ status: "ok", data: null });
    renderPage();
    fireEvent.click(await screen.findByRole("button", { name: "Import URL list…" }));
    await waitFor(() => expect(mocks.importUrlList).toHaveBeenCalledTimes(1));
    await act(async () => {});
    expect(useToast.getState().toast).toBeNull();
    expect(useNotice.getState().error).toBeNull();
  });
});

describe("Settings", () => {
  it("the button opens the settings page", async () => {
    const { onOpenSettings } = renderPage();
    fireEvent.click(await screen.findByRole("button", { name: "Settings" }));
    expect(onOpenSettings).toHaveBeenCalledTimes(1);
  });

  it("the Subscriptions button opens the subscriptions page", async () => {
    const { onOpenSubscriptions } = renderPage();
    fireEvent.click(await screen.findByRole("button", { name: "Subscriptions" }));
    expect(onOpenSubscriptions).toHaveBeenCalledTimes(1);
  });
});

describe("Ctrl+V with the focus on a control", () => {
  it("is handled when the focus is on the Smart Mode switch", async () => {
    renderPage();
    const toggle = await settled();
    toggle.focus();
    fireEvent.paste(toggle, { clipboardData: { getData: () => LINK } });
    await waitFor(() => expect(useAnalyzeTarget.getState().url).toBe(LINK));
  });

  it("is left to the link field", async () => {
    renderPage();
    await settled();
    fireEvent.paste(screen.getByRole("textbox", { name: "Link to download" }), {
      clipboardData: { getData: () => LINK },
    });
    await act(async () => {});
    expect(useAnalyzeTarget.getState().url).toBeNull();
  });
});
