import { QueryClientProvider } from "@tanstack/react-query";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { SidecarUpdated_Serialize } from "@/bindings";
import { useNotice, useToast } from "../features/downloads/store";
import { makeSettings } from "../features/settings/fixtures";
import { App } from "./App";
import { createQueryClient } from "./queryClient";

const sidecarHandlers = vi.hoisted(() => [] as Array<(e: { payload: unknown }) => void>);
const mocks = vi.hoisted(() => ({
  listDownloads: vi.fn(),
  getSettings: vi.fn(),
  sidecarStatus: vi.fn(),
  listSubscriptions: vi.fn(),
}));

vi.mock("@/bindings", () => {
  const silent = { listen: vi.fn(async () => () => {}) };
  return {
    commands: mocks,
    events: {
      downloadAdded: silent,
      downloadRemoved: silent,
      downloadStatus: silent,
      downloadProgress: silent,
      clipboardUrl: silent,
      subsChecked: silent,
      sidecarUpdate: {
        listen: vi.fn(async (cb: (e: { payload: unknown }) => void) => {
          sidecarHandlers.push(cb);
          return () => {};
        }),
      },
    },
  };
});

const ok = <T,>(data: T) => ({ status: "ok" as const, data });

beforeEach(() => {
  sidecarHandlers.length = 0;
  mocks.listDownloads.mockResolvedValue(ok({ items: [], nextCursor: null }));
  mocks.getSettings.mockResolvedValue(ok(makeSettings()));
  mocks.sidecarStatus.mockResolvedValue(ok([]));
  mocks.listSubscriptions.mockResolvedValue(ok([]));
  useToast.setState({ toast: null });
  useNotice.setState({ error: null });
});

afterEach(cleanup);

function renderApp() {
  render(
    <QueryClientProvider client={createQueryClient()}>
      <App />
    </QueryClientProvider>,
  );
}

describe("App: page change", () => {
  it("the focus goes to the new view's title and, on return, to the originating button", async () => {
    renderApp();
    const nav = await screen.findByRole("button", { name: "Subscriptions" });
    nav.focus();
    fireEvent.click(nav);
    const heading = await screen.findByRole("heading", { level: 1, name: "Subscriptions" });
    await waitFor(() => expect(document.activeElement).toBe(heading));
    fireEvent.click(screen.getByRole("button", { name: "Back to downloads" }));
    const back = await screen.findByRole("button", { name: "Subscriptions" });
    await waitFor(() => expect(document.activeElement).toBe(back));
  });

  it("does not move the focus at startup", async () => {
    renderApp();
    await screen.findByRole("button", { name: "Subscriptions" });
    expect(document.activeElement).toBe(document.body);
  });

  it("an action error is also visible outside Downloads", async () => {
    renderApp();
    fireEvent.click(await screen.findByRole("button", { name: "Subscriptions" }));
    await screen.findByRole("heading", { level: 1, name: "Subscriptions" });
    act(() =>
      useNotice
        .getState()
        .setError({ code: "network", message: "Network unavailable.", detail: null }),
    );
    expect((await screen.findByRole("alert")).textContent).toContain("Network unavailable.");
    fireEvent.click(screen.getByRole("button", { name: "Close" }));
    expect(screen.queryByRole("alert")).toBeNull();
  });
});

describe("App", () => {
  it("the yt-dlp update notice also arrives with Settings closed", async () => {
    render(
      <QueryClientProvider client={createQueryClient()}>
        <App />
      </QueryClientProvider>,
    );
    await waitFor(() => expect(sidecarHandlers.length).toBe(1));
    const payload: SidecarUpdated_Serialize = { name: "yt-dlp", from: "1", to: "2026.03.03" };
    await act(async () => sidecarHandlers[0]?.({ payload }));
    expect(useToast.getState().toast).toMatchObject({
      kind: "info",
      message: "yt-dlp updated to version 2026.03.03",
    });
  });
});
