import type { InfiniteData } from "@tanstack/react-query";
import type {
  DownloadFilter,
  DownloadId,
  DownloadPage_Serialize,
  DownloadRow_Serialize,
  DownloadStatus,
} from "@/bindings";

export type DownloadsCache = InfiniteData<DownloadPage_Serialize, unknown>;

export const DOWNLOADS_KEY = ["downloads"] as const;

export function downloadsKey(filter: DownloadFilter) {
  return [...DOWNLOADS_KEY, filter] as const;
}

export const FILTERS: DownloadFilter[] = ["all", "active", "completed", "failed"];

/** Same rules as the backend: "active" = everything that is not finished, failed or canceled. */
export function matchesFilter(status: DownloadStatus, filter: DownloadFilter): boolean {
  switch (filter) {
    case "all":
      return true;
    case "active":
      return (
        status === "queued" ||
        status === "analyzing" ||
        status === "downloading" ||
        status === "postprocessing" ||
        status === "paused"
      );
    case "completed":
      return status === "done";
    case "failed":
      return status === "error";
  }
}

export function flattenRows(data: DownloadsCache | undefined): DownloadRow_Serialize[] {
  return data?.pages.flatMap((page) => page.items) ?? [];
}

export function findRow(
  data: DownloadsCache | undefined,
  id: DownloadId,
): DownloadRow_Serialize | undefined {
  if (!data) return undefined;
  for (const page of data.pages) {
    const row = page.items.find((item) => item.id === id);
    if (row) return row;
  }
  return undefined;
}

/** Map of id -> row across all pages (single pass, for looking up many ids). */
export function indexRows(
  data: DownloadsCache | undefined,
): Map<DownloadId, DownloadRow_Serialize> {
  const map = new Map<DownloadId, DownloadRow_Serialize>();
  for (const page of data?.pages ?? []) {
    for (const row of page.items) map.set(row.id, row);
  }
  return map;
}

/** Insertion position in a list sorted by descending id (binary search). */
function insertionIndex(items: DownloadRow_Serialize[], id: DownloadId): number {
  let lo = 0;
  let hi = items.length;
  while (lo < hi) {
    const mid = (lo + hi) >>> 1;
    if ((items[mid]?.id ?? "") > id) lo = mid + 1;
    else hi = mid;
  }
  return lo;
}

/**
 * Applies a batch of changes to the cache of a given filter in a single pass: rows in
 * `upserts` enter (UUID v7 id: larger = newer, descending order) or replace the existing
 * copy if they match the filter, otherwise they leave; those in `removes` leave.
 * A row that would fall beyond the loaded pages, when more pages remain to be read, is not
 * inserted: it will arrive with the page. If nothing changes it returns `data` itself.
 */
export function applyBatch(
  data: DownloadsCache,
  filter: DownloadFilter,
  upserts: readonly DownloadRow_Serialize[],
  removes: ReadonlySet<DownloadId>,
): DownloadsCache {
  if (data.pages.length === 0) return data;
  const drop = new Set(removes);
  const put = new Map<DownloadId, DownloadRow_Serialize>();
  for (const row of upserts) {
    if (matchesFilter(row.status, filter)) put.set(row.id, row);
    else drop.add(row.id);
  }
  if (drop.size === 0 && put.size === 0) return data;

  // Working copies of the pages: existing rows are replaced and leaving rows removed.
  let changed = false;
  const present = new Set<DownloadId>();
  const items = data.pages.map((page) => {
    const next: DownloadRow_Serialize[] = [];
    for (const item of page.items) {
      if (drop.has(item.id)) {
        changed = true;
        continue;
      }
      const replacement = put.get(item.id);
      if (replacement) {
        present.add(item.id);
        if (replacement !== item) changed = true;
        next.push(replacement);
      } else {
        next.push(item);
      }
    }
    return next;
  });

  // New rows, in the right page, by binary insertion (without re-sorting).
  const last = items.length - 1;
  for (const row of put.values()) {
    if (present.has(row.id)) continue;
    let target = items.findIndex((list) => {
      const tail = list[list.length - 1];
      return tail === undefined || tail.id < row.id;
    });
    if (target === -1) {
      if (data.pages[last]?.nextCursor) continue;
      target = last;
    }
    const list = items[target];
    if (!list) continue;
    list.splice(insertionIndex(list, row.id), 0, row);
    changed = true;
  }

  if (!changed) return data;
  return { ...data, pages: data.pages.map((page, i) => ({ ...page, items: items[i] ?? [] })) };
}

/** Removes the row from all pages. */
export function removeRow(data: DownloadsCache, id: DownloadId): DownloadsCache {
  return applyBatch(data, "all", [], new Set([id]));
}

/** Inserts the row or, if it already exists, replaces it in place. */
export function upsertRow(data: DownloadsCache, row: DownloadRow_Serialize): DownloadsCache {
  return applyBatch(data, "all", [row], new Set());
}

/** Applies `row` to the cache of a given filter: removes it if it no longer matches, otherwise upserts it. */
export function applyRow(
  data: DownloadsCache,
  filter: DownloadFilter,
  row: DownloadRow_Serialize,
): DownloadsCache {
  return applyBatch(data, filter, [row], new Set());
}
