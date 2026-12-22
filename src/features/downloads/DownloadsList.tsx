import { useVirtualizer } from "@tanstack/react-virtual";
import { type KeyboardEvent, useCallback, useEffect, useRef, useState } from "react";
import type { DownloadRow_Serialize } from "@/bindings";
import { useTranslation } from "@/i18n";
import { DownloadRow } from "./DownloadRow";
import type { RowAction } from "./format";

const ROW_HEIGHT = 112;

interface DownloadsListProps {
  rows: DownloadRow_Serialize[];
  selectedId: string | null;
  hasMore: boolean;
  onLoadMore: () => void;
  onSelect: (id: string | null) => void;
  onAction: (action: RowAction, row: DownloadRow_Serialize) => void;
  onLogin?: (domain: string) => void;
}

/** Virtualized list. `Arrow keys` select, `Space` pauses/resumes, `Delete` removes. */
export function DownloadsList({
  rows,
  selectedId,
  hasMore,
  onLoadMore,
  onSelect,
  onAction,
  onLogin,
}: DownloadsListProps) {
  const { t } = useTranslation();
  const scrollRef = useRef<HTMLDivElement>(null);
  // Heights are cached per download, so they follow their row when new ones are inserted above.
  const getItemKey = useCallback((index: number) => rows[index]?.id ?? index, [rows]);
  const virtualizer = useVirtualizer({
    count: rows.length,
    getScrollElement: () => scrollRef.current,
    estimateSize: () => ROW_HEIGHT,
    getItemKey,
    overscan: 6,
  });
  const items = virtualizer.getVirtualItems();
  const lastIndex = items[items.length - 1]?.index ?? -1;

  useEffect(() => {
    if (hasMore && lastIndex >= rows.length - 5) onLoadMore();
  }, [hasMore, lastIndex, rows.length, onLoadMore]);

  // If the focused row is removed, the focus moves to the list instead of falling on <body>.
  const hadFocus = useRef(false);
  useEffect(() => {
    const active = document.activeElement;
    if (hadFocus.current && (active === null || active === document.body)) {
      scrollRef.current?.focus();
    }
  }, [rows.length]);

  const selectedIndex = rows.findIndex((r) => r.id === selectedId);

  const move = (delta: number) => {
    const next = Math.min(
      rows.length - 1,
      Math.max(0, (selectedIndex < 0 ? -1 : selectedIndex) + delta),
    );
    const row = rows[next];
    if (row) {
      onSelect(row.id);
      virtualizer.scrollToIndex(next);
    }
  };

  const onKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    if (e.target !== e.currentTarget) return;
    const selected = rows[selectedIndex];
    if (e.key === "ArrowDown") {
      e.preventDefault();
      move(1);
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      move(-1);
    } else if (e.key === " " && selected) {
      e.preventDefault();
      if (selected.status === "paused") onAction("resume", selected);
      else if (
        selected.status === "queued" ||
        selected.status === "analyzing" ||
        selected.status === "downloading" ||
        selected.status === "postprocessing"
      ) {
        onAction("pause", selected);
      }
    } else if (e.key === "Delete" && selected) {
      e.preventDefault();
      onAction("remove", selected);
    }
  };

  // Announce only when the selection changes: title, position and total also change on progress
  // events and must not repeat the announcement. The text is read from the latest render.
  const [announcement, setAnnouncement] = useState("");
  const latest = useRef({ rows, selectedIndex, t });
  latest.current = { rows, selectedIndex, t };
  useEffect(() => {
    const { rows: current, selectedIndex: index, t: translate } = latest.current;
    const row = current[index];
    setAnnouncement(
      row
        ? translate("downloads.selectedAnnounce", {
            title: row.title ?? row.url,
            position: index + 1,
            total: current.length,
          })
        : "",
    );
  }, [selectedId]);

  return (
    <>
      <p role="status" className="sr-only">
        {announcement}
      </p>
      <div
        ref={scrollRef}
        role="list"
        aria-label={t("downloads.listLabel")}
        tabIndex={0}
        onKeyDown={onKeyDown}
        onFocus={() => {
          hadFocus.current = true;
        }}
        onBlur={(e) => {
          // The focus is ours only if the element was unmounted, not if the user moved elsewhere.
          const target = e.target;
          queueMicrotask(() => {
            if (target.isConnected) hadFocus.current = false;
          });
        }}
        className="min-h-0 flex-1 overflow-auto"
      >
        <div style={{ height: virtualizer.getTotalSize(), position: "relative" }}>
          {items.map((item) => {
            const row = rows[item.index];
            if (!row) return null;
            return (
              <div
                key={row.id}
                ref={virtualizer.measureElement}
                data-index={item.index}
                className="pb-2.5"
                style={{
                  position: "absolute",
                  top: 0,
                  left: 0,
                  width: "100%",
                  transform: `translateY(${item.start}px)`,
                }}
              >
                <DownloadRow
                  row={row}
                  selected={row.id === selectedId}
                  position={item.index + 1}
                  total={rows.length}
                  onSelect={onSelect}
                  onAction={onAction}
                  onLogin={onLogin}
                />
              </div>
            );
          })}
        </div>
      </div>
    </>
  );
}
