import { QueryClient, QueryClientProvider, QueryObserver } from "@tanstack/react-query";
import { cleanup, renderHook, waitFor } from "@testing-library/react";
import type { ReactNode } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { DownloadFilter, DownloadRow_Serialize } from "@/bindings";
import { useDownloadEvents } from "./api";
import { type DownloadsCache, downloadsKey } from "./cache";
import { makeRow } from "./fixtures";

const mocks = vi.hoisted(() => {
  const handlers: Record<string, (event: { payload: unknown }) => void> = {};
  const unlisten = vi.fn();
  const make = (name: string) => ({
    listen: vi.fn(async (cb: (event: { payload: unknown }) => void) => {
      handlers[name] = cb;
      return unlisten;
    }),
  });
  return {
    handlers,
    unlisten,
    events: {
      downloadAdded: make("added"),
      downloadRemoved: make("removed"),
      downloadStatus: make("status"),
      downloadProgress: make("progress"),
    },
  };
});

vi.mock("@/bindings", () => ({ commands: {}, events: mocks.events }));

const ID_A = "01900000-0000-7000-8000-00000000000a";
const ID_B = "01900000-0000-7000-8000-00000000000b";

function seed(client: QueryClient, filter: DownloadFilter, rows: DownloadRow_Serialize[]) {
  const data: DownloadsCache = { pages: [{ items: rows, nextCursor: null }], pageParams: [null] };
  client.setQueryData(downloadsKey(filter), data);
}

function rowsOf(client: QueryClient, filter: DownloadFilter): DownloadRow_Serialize[] {
  return client.getQueryData<DownloadsCache>(downloadsKey(filter))?.pages[0]?.items ?? [];
}

function setup() {
  const client = new QueryClient();
  const wrapper = ({ children }: { children: ReactNode }) => (
    <QueryClientProvider client={client}>{children}</QueryClientProvider>
  );
  const hook = renderHook(() => useDownloadEvents(), { wrapper });
  return { client, hook };
}

async function ready() {
  await waitFor(() => expect(Object.keys(mocks.handlers)).toHaveLength(4));
  vi.useFakeTimers();
}

beforeEach(() => {
  for (const key of Object.keys(mocks.handlers)) delete mocks.handlers[key];
  mocks.unlisten.mockClear();
});
afterEach(() => {
  vi.useRealTimers();
  cleanup();
});

/** Lets one frame pass: events are applied in a batch. */
function frame() {
  vi.advanceTimersByTime(300);
}

describe("useDownloadEvents", () => {
  it("added: adds on top of the lists that include it", async () => {
    const { client } = setup();
    const old = makeRow({ id: ID_A, status: "downloading" });
    seed(client, "all", [old]);
    seed(client, "active", [old]);
    seed(client, "failed", []);
    await ready();

    const added = makeRow({ id: ID_B, status: "queued" });
    mocks.handlers.added?.({ payload: { row: added } });
    frame();

    expect(rowsOf(client, "all").map((r) => r.id)).toEqual([ID_B, ID_A]);
    expect(rowsOf(client, "active").map((r) => r.id)).toEqual([ID_B, ID_A]);
    expect(rowsOf(client, "failed")).toEqual([]);
  });

  it("status: the notice of a completed download reaches its row", async () => {
    const { client } = setup();
    seed(client, "all", [makeRow({ id: ID_A, status: "postprocessing" })]);
    await ready();

    mocks.handlers.status?.({
      payload: { id: ID_A, status: "done", error: null, notice: "noSound" },
    });
    frame();

    expect(rowsOf(client, "all")[0]?.notice).toBe("noSound");

    mocks.handlers.status?.({
      payload: { id: ID_A, status: "queued", error: null, notice: null },
    });
    frame();

    expect(rowsOf(client, "all")[0]?.notice).toBeNull();
  });

  it("removed: removes the row from all lists", async () => {
    const { client } = setup();
    const row = makeRow({ id: ID_A });
    seed(client, "all", [row]);
    seed(client, "active", [row]);
    await ready();

    mocks.handlers.removed?.({ payload: { id: ID_A } });
    frame();

    expect(rowsOf(client, "all")).toEqual([]);
    expect(rowsOf(client, "active")).toEqual([]);
  });

  it("status: updates status and error and moves the row between filters", async () => {
    const { client } = setup();
    const row = makeRow({ id: ID_A, status: "downloading", speedBps: 1000, etaS: 5 });
    seed(client, "all", [row]);
    seed(client, "active", [row]);
    seed(client, "failed", []);
    await ready();

    const error = { code: "network" as const, message: "Network unavailable", detail: "timeout" };
    mocks.handlers.status?.({ payload: { id: ID_A, status: "error", error } });
    frame();

    const all = rowsOf(client, "all")[0];
    expect(all?.status).toBe("error");
    expect(all?.error).toEqual(error);
    expect(all?.speedBps).toBeNull();
    expect(all?.etaS).toBeNull();
    expect(rowsOf(client, "active")).toEqual([]);
    expect(rowsOf(client, "failed").map((r) => r.id)).toEqual([ID_A]);
  });

  it("status: on leaving the analysis it re-reads the list (title saved by the queue), only once", async () => {
    const { client } = setup();
    seed(client, "all", [makeRow({ id: ID_A, status: "analyzing", title: null })]);
    await ready();
    const invalidate = vi.spyOn(client, "invalidateQueries");

    mocks.handlers.status?.({ payload: { id: ID_A, status: "downloading", error: null } });
    frame();
    expect(invalidate).toHaveBeenCalledTimes(1);
    expect(invalidate).toHaveBeenCalledWith({ queryKey: ["downloads"] });

    // Other status changes only update the cache.
    mocks.handlers.status?.({ payload: { id: ID_A, status: "paused", error: null } });
    frame();
    expect(invalidate).toHaveBeenCalledTimes(1);
  });

  it("progress: updates progress, bytes, speed and ETA", async () => {
    const { client } = setup();
    seed(client, "all", [makeRow({ id: ID_A, status: "downloading" })]);
    await ready();

    mocks.handlers.progress?.({
      payload: {
        progress: {
          id: ID_A,
          progress: 0.5,
          bytesDone: 500,
          bytesTotal: 1000,
          speedBps: 250,
          etaS: 2,
          phase: "download",
        },
      },
    });
    frame();

    const row = rowsOf(client, "all")[0];
    expect(row).toMatchObject({
      progress: 0.5,
      bytesDone: 500,
      bytesTotal: 1000,
      speedBps: 250,
      etaS: 2,
      status: "downloading",
    });
  });

  it("event for a row not in the cache: the cache stays as is and the list is re-read", async () => {
    const { client, hook } = setup();
    seed(client, "all", [makeRow({ id: ID_A })]);
    await ready();
    const invalidate = vi.spyOn(client, "invalidateQueries");

    mocks.handlers.status?.({ payload: { id: ID_B, status: "done", error: null } });
    frame();
    expect(rowsOf(client, "all").map((r) => r.status)).toEqual(["queued"]);
    expect(invalidate).toHaveBeenCalledTimes(1);

    hook.unmount();
    vi.useRealTimers();
    await waitFor(() => expect(mocks.unlisten).toHaveBeenCalledTimes(4));
  });

  it("several close events become a single write per filter", async () => {
    const { client } = setup();
    seed(client, "all", [makeRow({ id: ID_A, status: "downloading" })]);
    await ready();
    const set = vi.spyOn(client, "setQueryData");

    for (let i = 1; i <= 10; i++) {
      mocks.handlers.progress?.({
        payload: {
          progress: {
            id: ID_A,
            progress: i / 10,
            bytesDone: i,
            bytesTotal: 10,
            speedBps: 1,
            etaS: 1,
            phase: "download",
          },
        },
      });
    }
    expect(set).not.toHaveBeenCalled();
    frame();
    // One write for each of the filters in the cache (here only "all").
    expect(set).toHaveBeenCalledTimes(1);
    expect(rowsOf(client, "all")[0]?.progress).toBe(1);
  });

  it("race: a status that arrives during a list read is not lost", async () => {
    const client = new QueryClient();
    const wrapper = ({ children }: { children: ReactNode }) => (
      <QueryClientProvider client={client}>{children}</QueryClientProvider>
    );
    renderHook(() => useDownloadEvents(), { wrapper });
    await ready();

    // The "server": the read snapshots the state at the start and answers later.
    let serverStatus: DownloadRow_Serialize["status"] = "queued";
    const releases: Array<() => void> = [];
    const queryFn = async (): Promise<DownloadsCache> => {
      const snapshot = serverStatus;
      await new Promise<void>((resolve) => releases.push(resolve));
      return {
        pages: [{ items: [makeRow({ id: ID_A, status: snapshot })], nextCursor: null }],
        pageParams: [null],
      };
    };
    const observer = new QueryObserver(client, { queryKey: downloadsKey("all"), queryFn });
    const unsubscribe = observer.subscribe(() => {});
    await vi.advanceTimersByTimeAsync(0);
    releases.shift()?.();
    await vi.advanceTimersByTimeAsync(0);
    expect(rowsOf(client, "all")[0]?.status).toBe("queued");

    // A new read is in progress when the status arrives.
    void client.refetchQueries({ queryKey: downloadsKey("all") });
    await vi.advanceTimersByTimeAsync(0);
    expect(client.isFetching({ queryKey: ["downloads"] })).toBe(1);
    serverStatus = "downloading";
    mocks.handlers.status?.({ payload: { id: ID_A, status: "downloading", error: null } });
    frame();
    // The read in progress answers with the old state...
    releases.shift()?.();
    await vi.advanceTimersByTimeAsync(0);
    // ...but the re-read scheduled after 100 ms brings the right one.
    await vi.advanceTimersByTimeAsync(150);
    releases.shift()?.();
    await vi.advanceTimersByTimeAsync(0);
    expect(rowsOf(client, "all")[0]?.status).toBe("downloading");
    unsubscribe();
  });

  it("5000 added events: applied in a single pass, in under a second", async () => {
    const { client } = setup();
    seed(client, "all", []);
    seed(client, "active", []);
    seed(client, "completed", []);
    seed(client, "failed", []);
    await ready();

    const rows = Array.from({ length: 5000 }, (_, i) =>
      makeRow({
        id: `01900000-0000-7000-8000-${String(i + 1).padStart(12, "0")}`,
        status: "queued",
      }),
    );
    const start = performance.now();
    for (const row of rows) mocks.handlers.added?.({ payload: { row } });
    frame();
    const elapsed = performance.now() - start;
    console.info(`5000 eventi added: ${elapsed.toFixed(0)} ms`);

    const all = rowsOf(client, "all");
    expect(all).toHaveLength(5000);
    expect(rowsOf(client, "active")).toHaveLength(5000);
    expect(rowsOf(client, "failed")).toHaveLength(0);
    // Descending order by id (the newest on top).
    expect(all[0]?.id).toBe(rows[4999]?.id);
    expect(all[4999]?.id).toBe(rows[0]?.id);
    expect(elapsed).toBeLessThan(1000);
  });
});
