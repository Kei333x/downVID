import { QueryClientProvider } from "@tanstack/react-query";
import {
  act,
  cleanup,
  fireEvent,
  render,
  renderHook,
  screen,
  waitFor,
} from "@testing-library/react";
import type { ReactNode } from "react";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { createQueryClient } from "@/app/queryClient";
import type { DownloadStatus } from "@/bindings";
import { makeSettings } from "../settings/fixtures";
import { useDownloadEvents, useDownloads } from "./api";
import { flattenRows } from "./cache";
import { DownloadsPage } from "./DownloadsPage";
import { makeRow } from "./fixtures";

const mocks = vi.hoisted(() => {
  const handlers: Record<string, (event: { payload: unknown }) => void> = {};
  const state = { gate: Promise.resolve() };
  const make = (name: string) => ({
    listen: vi.fn(async (cb: (event: { payload: unknown }) => void) => {
      await state.gate;
      handlers[name] = cb;
      return () => {};
    }),
  });
  return {
    handlers,
    state,
    commands: { listDownloads: vi.fn(), getSettings: vi.fn() },
    events: {
      downloadAdded: make("added"),
      downloadRemoved: make("removed"),
      downloadStatus: make("status"),
      downloadProgress: make("progress"),
    },
  };
});

vi.mock("@/bindings", () => ({ commands: mocks.commands, events: mocks.events }));

const ok = <T,>(data: T) => ({ status: "ok" as const, data });
const failed = { status: "error", error: { code: "unknown", message: "db", detail: null } };
const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));
const id = (n: number) => `01900000-0000-7000-8000-${String(n).padStart(12, "0")}`;

beforeAll(() => {
  // jsdom has no layout: the virtualizer needs a fake visible window.
  for (const [key, value] of [
    ["clientHeight", 600],
    ["clientWidth", 800],
    ["offsetHeight", 100],
    ["offsetWidth", 800],
  ] as const) {
    Object.defineProperty(HTMLElement.prototype, key, { configurable: true, value });
  }
});

beforeEach(() => {
  mocks.state.gate = Promise.resolve();
  for (const key of Object.keys(mocks.handlers)) delete mocks.handlers[key];
  mocks.commands.listDownloads.mockReset();
  mocks.commands.getSettings.mockReset().mockResolvedValue(ok(makeSettings()));
});

afterEach(cleanup);

function wrapper() {
  const client = createQueryClient();
  return ({ children }: { children: ReactNode }) => (
    <QueryClientProvider client={client}>{children}</QueryClientProvider>
  );
}

function Page() {
  useDownloadEvents();
  return <DownloadsPage onOpenSettings={vi.fn()} onOpenSubscriptions={vi.fn()} />;
}

const renderPage = () => render(<Page />, { wrapper: wrapper() });

function emit(name: string, payload: unknown) {
  act(() => mocks.handlers[name]?.({ payload }));
}

function renderList() {
  return renderHook(
    () => {
      useDownloadEvents();
      return useDownloads("all");
    },
    { wrapper: wrapper() },
  );
}

describe("list synchronization", () => {
  it("loading the next page does not cancel a pending re-read", async () => {
    let title: string | null = null;
    mocks.commands.listDownloads.mockImplementation(async (_f: unknown, cursor: unknown) => {
      const status: DownloadStatus = title ? "downloading" : "analyzing";
      const items =
        cursor === null
          ? [makeRow({ id: id(100), title, status })]
          : [makeRow({ id: id(50), status: "done", title: "Older" })];
      await sleep(cursor === null ? 40 : 500);
      return ok({ items, nextCursor: cursor === null ? id(51) : null });
    });
    renderPage();
    await waitFor(() =>
      expect(mocks.commands.listDownloads.mock.calls.some((c) => c[1] !== null)).toBe(true),
    );
    title = "Real title";
    emit("status", { id: id(100), status: "downloading", error: null });
    expect(await screen.findByText("Real title", {}, { timeout: 2500 })).toBeTruthy();
  });

  it("a failing next page is not requested again until Retry", async () => {
    let pageTwo = 0;
    let broken = true;
    mocks.commands.listDownloads.mockImplementation(async (_f: unknown, cursor: unknown) => {
      if (cursor === null) return ok({ items: [makeRow({ id: id(2) })], nextCursor: id(2) });
      pageTwo++;
      await sleep(2);
      return broken ? failed : ok({ items: [makeRow({ id: id(1) })], nextCursor: null });
    });
    renderPage();
    await act(() => sleep(300));
    expect(pageTwo).toBe(1);
    broken = false;
    fireEvent.click(screen.getByRole("button", { name: "Retry" }));
    await waitFor(() => expect(screen.queryByRole("alert")).toBeNull());
    expect(pageTwo).toBe(2);
  });

  it("an event during a slow first read is not lost", async () => {
    let status: DownloadStatus = "queued";
    mocks.commands.listDownloads.mockImplementation(async () => {
      const snapshot = status;
      await sleep(300);
      return ok({ items: [makeRow({ id: id(1), status: snapshot })], nextCursor: null });
    });
    const { result } = renderList();
    await act(() => sleep(50));
    status = "downloading";
    emit("status", { id: id(1), status: "downloading", error: null });
    await waitFor(() => expect(flattenRows(result.current.data)[0]?.status).toBe("downloading"), {
      timeout: 2000,
    });
  });

  it("a change made before the listeners are registered is picked up", async () => {
    let status: DownloadStatus = "queued";
    let register: () => void = () => {};
    mocks.state.gate = new Promise<void>((r) => {
      register = r;
    });
    mocks.commands.listDownloads.mockImplementation(async () =>
      ok({ items: [makeRow({ id: id(1), status })], nextCursor: null }),
    );
    const { result } = renderList();
    await waitFor(() => expect(result.current.data).toBeTruthy());
    status = "downloading";
    register();
    await waitFor(() => expect(flattenRows(result.current.data)[0]?.status).toBe("downloading"));
  });
});

describe("downloads page states", () => {
  it("a failed read shows Retry and does not claim the list is empty", async () => {
    mocks.commands.listDownloads.mockResolvedValue(failed);
    renderPage();
    await screen.findByText("Unable to read the downloads list.");
    expect(screen.queryByText("No downloads")).toBeNull();
    mocks.commands.listDownloads.mockResolvedValue(ok({ items: [], nextCursor: null }));
    fireEvent.click(screen.getByRole("button", { name: "Retry" }));
    expect(await screen.findByText("No downloads")).toBeTruthy();
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("removing the last download moves the focus to the page title", async () => {
    mocks.commands.listDownloads.mockResolvedValue(
      ok({ items: [makeRow({ id: id(1), status: "done", title: "One" })], nextCursor: null }),
    );
    renderPage();
    const remove = await screen.findByRole("button", { name: "Remove: One" });
    act(() => remove.focus());
    emit("removed", { id: id(1) });
    await screen.findByText("No downloads");
    expect(document.activeElement).toBe(screen.getByRole("heading", { level: 1 }));
  });

  it("the last download disappearing does not take a focus that was not in the list", async () => {
    mocks.commands.listDownloads.mockResolvedValue(
      ok({ items: [makeRow({ id: id(1), status: "done", title: "One" })], nextCursor: null }),
    );
    renderPage();
    await screen.findByRole("button", { name: "Remove: One" });
    emit("removed", { id: id(1) });
    await screen.findByText("No downloads");
    expect(document.activeElement).toBe(document.body);
  });
});
