import type { QueryClient } from "@tanstack/react-query";
import type { DownloadId, DownloadRow_Serialize } from "@/bindings";
import { applyBatch, DOWNLOADS_KEY, type DownloadsCache, FILTERS, indexRows } from "./cache";

/** Delay before re-reading the lists after a missed event. */
export const INVALIDATE_DELAY_MS = 100;

/** Changes accumulated for a download since the last frame. */
interface Pending {
  removed: boolean;
  /** Full row (`added` event) to which later changes are applied. */
  row: DownloadRow_Serialize | null;
  /** Partial changes (status, progress) for a row already in the cache. */
  patch: Partial<DownloadRow_Serialize>;
  /** Event other than progress: if the list is being read it might be lost. */
  significant: boolean;
}

const invalidateTimers = new WeakMap<QueryClient, ReturnType<typeof setTimeout>>();

/** Reads the lists again. A read already running may hold older data: it is discarded. */
export function reread(client: QueryClient) {
  // Without the cancel, a first read (no data yet) would be joined instead of restarted.
  void client.cancelQueries({ queryKey: DOWNLOADS_KEY });
  void client.invalidateQueries({ queryKey: DOWNLOADS_KEY });
}

/** Re-reads the lists shortly; several close requests become a single read. */
export function scheduleInvalidate(client: QueryClient) {
  if (invalidateTimers.has(client)) return;
  invalidateTimers.set(
    client,
    setTimeout(() => {
      invalidateTimers.delete(client);
      reread(client);
    }, INVALIDATE_DELAY_MS),
  );
}

/** Cancels the scheduled read (on unmount). */
export function cancelScheduledInvalidate(client: QueryClient) {
  const timer = invalidateTimers.get(client);
  if (timer !== undefined) clearTimeout(timer);
  invalidateTimers.delete(client);
}

/**
 * Accumulates `download://*` events and applies them to the cache with a single `setQueryData` per
 * filter per frame (`requestAnimationFrame`, falling back to `setTimeout`).
 */
export class DownloadEventBatcher {
  private readonly pending = new Map<DownloadId, Pending>();
  private frame: number | null = null;
  private timeout: ReturnType<typeof setTimeout> | null = null;

  constructor(private readonly client: QueryClient) {}

  added(row: DownloadRow_Serialize) {
    this.pending.set(row.id, { removed: false, row, patch: {}, significant: true });
    this.schedule();
  }

  removed(id: DownloadId) {
    this.pending.set(id, { removed: true, row: null, patch: {}, significant: true });
    this.schedule();
  }

  /** Partial change; `significant` = false for progress. */
  patch(id: DownloadId, patch: Partial<DownloadRow_Serialize>, significant = true) {
    const entry = this.pending.get(id);
    if (entry?.removed) return;
    if (entry) {
      if (entry.row) entry.row = { ...entry.row, ...patch };
      else entry.patch = { ...entry.patch, ...patch };
      entry.significant ||= significant;
    } else {
      this.pending.set(id, { removed: false, row: null, patch, significant });
    }
    this.schedule();
  }

  /** Applies what has accumulated right away. */
  flush() {
    if (this.frame !== null) cancelAnimationFrame(this.frame);
    if (this.timeout !== null) clearTimeout(this.timeout);
    this.frame = null;
    this.timeout = null;
    this.apply();
  }

  /** Discards what has accumulated and the timers (on unmount). */
  dispose() {
    if (this.frame !== null) cancelAnimationFrame(this.frame);
    if (this.timeout !== null) clearTimeout(this.timeout);
    this.frame = null;
    this.timeout = null;
    this.pending.clear();
  }

  private schedule() {
    if (this.frame !== null || this.timeout !== null) return;
    const run = () => {
      this.frame = null;
      this.timeout = null;
      this.apply();
    };
    if (typeof requestAnimationFrame === "function") {
      this.frame = requestAnimationFrame(run);
      // With the window hidden frames do not run: the timer still guarantees the application.
      this.timeout = setTimeout(() => {
        if (this.frame !== null) cancelAnimationFrame(this.frame);
        run();
      }, 250);
    } else {
      this.timeout = setTimeout(run, 16);
    }
  }

  private apply() {
    if (this.pending.size === 0) return;
    const entries = [...this.pending];
    this.pending.clear();
    const client = this.client;

    const caches = client.getQueriesData<DownloadsCache>({ queryKey: DOWNLOADS_KEY });
    // Index of known rows, built only if needed for rows that did not arrive with `added`.
    let known: Map<DownloadId, DownloadRow_Serialize> | null = null;
    const lookup = (id: DownloadId) => {
      if (known === null) {
        known = new Map();
        for (const [, data] of caches) {
          for (const [rid, row] of indexRows(data)) if (!known.has(rid)) known.set(rid, row);
        }
      }
      return known.get(id);
    };

    const upserts: DownloadRow_Serialize[] = [];
    const removes = new Set<DownloadId>();
    let missed = false;
    let leftAnalysis = false;

    for (const [id, entry] of entries) {
      if (entry.removed) {
        removes.add(id);
        continue;
      }
      if (entry.row) {
        upserts.push(entry.row);
        continue;
      }
      const base = lookup(id);
      if (!base) {
        // Row not yet in the cache: the event cannot be applied, re-read the list.
        if (entry.significant) missed = true;
        continue;
      }
      const next = { ...base, ...entry.patch };
      if (base.status === "analyzing" && next.status !== "analyzing") leftAnalysis = true;
      upserts.push(next);
    }

    for (const [key] of caches) {
      const filter = FILTERS.find((f) => f === key[1]);
      if (!filter) continue;
      client.setQueryData<DownloadsCache>(key, (data) =>
        data ? applyBatch(data, filter, upserts, removes) : data,
      );
    }

    // An event that arrived while a list was being read may not be in the result.
    const fetching = client.isFetching({ queryKey: DOWNLOADS_KEY }) > 0;
    const significant = entries.some(([, e]) => e.significant);
    // Leaving the analysis: title and thumbnail do not travel with the event.
    if (missed || leftAnalysis || (fetching && significant)) scheduleInvalidate(client);
  }
}
