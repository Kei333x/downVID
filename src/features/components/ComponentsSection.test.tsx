import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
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
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { SidecarInfo_Serialize, SidecarUpdated_Serialize } from "@/bindings";
import { useToast } from "../downloads/store";
import { useSidecarUpdateEvents } from "./api";
import { ComponentsSection } from "./ComponentsSection";
import { LogsSection } from "./LogsSection";

const handlers = vi.hoisted(() => [] as Array<(e: { payload: unknown }) => void>);
const mocks = vi.hoisted(() => ({
  sidecarStatus: vi.fn(),
  updateYtdlp: vi.fn(),
  openLogsFolder: vi.fn(),
}));

vi.mock("@/bindings", () => ({
  commands: mocks,
  events: {
    sidecarUpdate: {
      listen: vi.fn(async (cb: (e: { payload: unknown }) => void) => {
        handlers.push(cb);
        return () => {};
      }),
    },
  },
}));

const ok = <T,>(data: T) => ({ status: "ok" as const, data });

const SIDECARS: SidecarInfo_Serialize[] = [
  { name: "yt-dlp", version: "2026.01.01", path: "C:\\bin\\yt-dlp.exe", updated: true },
  { name: "ffmpeg", version: "7.1", path: "C:\\app\\ffmpeg.exe", updated: false },
  { name: "deno", version: null, path: null, updated: false },
];

function renderUi() {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(
    <QueryClientProvider client={client}>
      <ComponentsSection />
      <LogsSection />
    </QueryClientProvider>,
  );
}

beforeEach(() => {
  for (const fn of Object.values(mocks)) fn.mockReset();
  handlers.length = 0;
  mocks.sidecarStatus.mockResolvedValue(ok(SIDECARS));
  useToast.setState({ toast: null });
});

afterEach(cleanup);

describe("ComponentsSection", () => {
  it("shows the table with a missing component and an updated one", async () => {
    renderUi();
    await screen.findByText("2026.01.01");
    expect(screen.getByText("updated")).toBeTruthy();
    expect(screen.getByText("C:\\bin\\yt-dlp.exe")).toBeTruthy();
    expect(screen.getByText("not found")).toBeTruthy();
    expect(screen.getByText("7.1")).toBeTruthy();
  });

  it("update succeeded: result and table refresh", async () => {
    mocks.updateYtdlp.mockResolvedValue(
      ok({ from: "2026.01.01", to: "2026.02.02", updated: true, restartNeeded: false }),
    );
    renderUi();
    await screen.findByText("2026.01.01");
    fireEvent.click(screen.getByRole("button", { name: "Update yt-dlp" }));
    await screen.findByText("yt-dlp updated from 2026.01.01 to 2026.02.02");
    expect(screen.queryByText(/Riavvia downVID/)).toBeNull();
    await waitFor(() => expect(mocks.sidecarStatus).toHaveBeenCalledTimes(2));
  });

  it("already up to date", async () => {
    mocks.updateYtdlp.mockResolvedValue(
      ok({ from: "2026.01.01", to: "2026.01.01", updated: false, restartNeeded: false }),
    );
    renderUi();
    await screen.findByText("2026.01.01");
    fireEvent.click(screen.getByRole("button", { name: "Update yt-dlp" }));
    await screen.findByText("yt-dlp is already up to date (2026.01.01)");
  });

  it("with restart needed", async () => {
    mocks.updateYtdlp.mockResolvedValue(
      ok({ from: "1", to: "2", updated: true, restartNeeded: true }),
    );
    renderUi();
    await screen.findByText("2026.01.01");
    fireEvent.click(screen.getByRole("button", { name: "Update yt-dlp" }));
    await screen.findByText("Restart downVID to use it for new downloads");
  });

  it("indicator during the operation and 'already running' error", async () => {
    let fail: (v: unknown) => void = () => {};
    mocks.updateYtdlp.mockReturnValue(new Promise((resolve) => (fail = resolve)));
    renderUi();
    await screen.findByText("2026.01.01");
    fireEvent.click(screen.getByRole("button", { name: "Update yt-dlp" }));
    const busy = await screen.findByRole("button", { name: "Updating…" });
    expect((busy as HTMLButtonElement).disabled).toBe(true);
    await act(async () => {
      fail({
        status: "error",
        error: { code: "unknown", message: "Update already in progress.", detail: null },
      });
    });
    await screen.findByText("Update already in progress.");
    expect(
      (screen.getByRole("button", { name: "Update yt-dlp" }) as HTMLButtonElement).disabled,
    ).toBe(false);
  });

  it("sidecar://update is listened to by App, not by the section (no double toasts)", async () => {
    renderUi();
    await screen.findByText("2026.01.01");
    expect(handlers.length).toBe(0);
  });

  it("the sidecar://update event re-reads the table", async () => {
    renderUi();
    await screen.findByText("2026.01.01");
    const client = new QueryClient();
    const wrapper = ({ children }: { children: ReactNode }) => (
      <QueryClientProvider client={client}>{children}</QueryClientProvider>
    );
    renderHook(() => useSidecarUpdateEvents(), { wrapper });
    await waitFor(() => expect(handlers.length).toBe(1));
    const spy = vi.spyOn(client, "invalidateQueries");
    const payload: SidecarUpdated_Serialize = { name: "yt-dlp", from: "1", to: "2026.03.03" };
    await act(async () => handlers[0]?.({ payload }));
    expect(spy).toHaveBeenCalledWith({ queryKey: ["sidecars"] });
    expect(useToast.getState().toast).toMatchObject({
      kind: "info",
      message: "yt-dlp updated to version 2026.03.03",
    });
  });
});

describe("LogsSection", () => {
  it("opens the logs folder", async () => {
    mocks.openLogsFolder.mockResolvedValue(ok(null));
    renderUi();
    fireEvent.click(screen.getByRole("button", { name: "Open logs folder" }));
    await waitFor(() => expect(mocks.openLogsFolder).toHaveBeenCalledTimes(1));
  });
});
