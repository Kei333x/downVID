import { useVirtualizer } from "@tanstack/react-virtual";
import { useId, useMemo, useRef, useState } from "react";
import type { Container, SubtitleMode } from "@/bindings";
import { Button } from "@/components/ui/Button";
import { ErrorMessage } from "@/components/ui/ErrorMessage";
import { TabList, tabPanelProps } from "@/components/ui/Tabs";
import { RemoteImage } from "@/features/settings/RemoteImage";
import { useTranslation } from "@/i18n";
import { VIDEO_CONTAINERS } from "../analyze/build";
import { toUserError } from "../downloads/commandError";
import { formatDuration } from "../downloads/format";
import { useEnqueuePlaylist } from "./api";
import {
  BEST_LABEL,
  entriesInRange,
  filterEntries,
  MAX_HEIGHTS,
  PLAYLIST_AUDIO,
  playlistSubtitles,
  playlistVideoRequest,
} from "./build";
import { PAGE_LINKS_EXTRACTOR } from "./pageLinks";
import type { PlaylistResult } from "./types";

const ROW_HEIGHT = 48;
const INPUT = "min-h-10 rounded-ctl border border-line-strong bg-control px-3 text-fg text-sm";

interface PlaylistChoicesProps {
  playlist: PlaylistResult;
  onClose: () => void;
}

export function PlaylistChoices({ playlist, onClose }: PlaylistChoicesProps) {
  const { t } = useTranslation();
  const enqueue = useEnqueuePlaylist();
  const scrollRef = useRef<HTMLDivElement>(null);
  const tabsId = useId();
  const total = playlist.entryCount ?? playlist.entries.length;

  // Positions (1-based) of the chosen items. Initially all are chosen.
  const [selected, setSelected] = useState<Set<number>>(
    () => new Set(playlist.entries.map((e) => e.index)),
  );
  const [query, setQuery] = useState("");
  const [from, setFrom] = useState("");
  const [to, setTo] = useState("");

  const [kind, setKind] = useState<"video" | "audio">("video");
  const [maxHeight, setMaxHeight] = useState<number | null>(null);
  const [container, setContainer] = useState<Container>("mp4");
  const [audioId, setAudioId] = useState(PLAYLIST_AUDIO[0]?.id ?? "mp3");
  const [languages, setLanguages] = useState("");
  const [automatic, setAutomatic] = useState(false);
  const [subMode, setSubMode] = useState<SubtitleMode>("file");
  const effectiveSubMode: SubtitleMode = kind === "audio" ? "file" : subMode;

  const visible = useMemo(() => filterEntries(playlist.entries, query), [playlist.entries, query]);

  const virtualizer = useVirtualizer({
    count: visible.length,
    getScrollElement: () => scrollRef.current,
    estimateSize: () => ROW_HEIGHT,
    overscan: 8,
  });

  const setMany = (indexes: number[], on: boolean) =>
    setSelected((prev) => {
      const next = new Set(prev);
      for (const i of indexes) {
        if (on) next.add(i);
        else next.delete(i);
      }
      return next;
    });
  const visibleIndexes = () => visible.map((e) => e.index);

  const applyRange = () => {
    const a = Number.parseInt(from, 10);
    const b = Number.parseInt(to, 10);
    if (Number.isNaN(a) && Number.isNaN(b)) return;
    const lo = Number.isNaN(a) ? 1 : a;
    const hi = Number.isNaN(b) ? Number.MAX_SAFE_INTEGER : b;
    setSelected(new Set(entriesInRange(playlist.entries, lo, hi)));
  };

  const heightLabel = (label: string | undefined) =>
    label === undefined || label === BEST_LABEL ? t("common.best") : label;

  const submit = () => {
    let request = playlistVideoRequest(maxHeight, container);
    let qualityLabel = heightLabel(MAX_HEIGHTS.find((h) => h.value === maxHeight)?.label);
    if (kind === "audio") {
      const audio = PLAYLIST_AUDIO.find((a) => a.id === audioId);
      if (!audio) return;
      request = audio.request;
      qualityLabel = audio.label;
    }
    enqueue.mutate(
      {
        playlist,
        selected,
        request,
        qualityLabel,
        subtitles: playlistSubtitles(languages, automatic, effectiveSubMode),
      },
      { onSuccess: onClose },
    );
  };

  const error = enqueue.error ? toUserError(enqueue.error) : null;
  const items = virtualizer.getVirtualItems();

  return (
    <div className="flex flex-col gap-3">
      <div>
        <p className="font-medium">{playlist.title}</p>
        <p className="text-sm text-muted">
          {playlist.uploader ? `${playlist.uploader} · ` : ""}
          {t("playlist.items", { count: total })}
        </p>
        {playlist.extractor === PAGE_LINKS_EXTRACTOR ? (
          <p className="text-sm text-muted">{t("playlist.pageLinksNotice")}</p>
        ) : null}
      </div>

      <div className="flex flex-wrap items-center gap-2">
        <input
          type="search"
          aria-label={t("playlist.filterByTitle")}
          placeholder={t("playlist.filterByTitle")}
          value={query}
          onChange={(e) => setQuery(e.target.value)}
          onKeyDown={(e) => {
            // The first Esc empties the search; the dialog closes only with an empty field.
            if (e.key !== "Escape" || query === "") return;
            e.preventDefault();
            e.stopPropagation();
            setQuery("");
          }}
          className={`${INPUT} min-w-0 flex-1`}
        />
        <Button onClick={() => setMany(visibleIndexes(), true)}>{t("playlist.selectAll")}</Button>
        <Button onClick={() => setMany(visibleIndexes(), false)}>{t("playlist.selectNone")}</Button>
      </div>

      <div className="flex flex-wrap items-center gap-2 text-sm">
        <label className="flex items-center gap-1">
          {t("playlist.fromNumber")}
          <input
            type="number"
            min={1}
            value={from}
            onChange={(e) => setFrom(e.target.value)}
            className={`${INPUT} w-20`}
          />
        </label>
        <label className="flex items-center gap-1">
          {t("playlist.toNumber")}
          <input
            type="number"
            min={1}
            value={to}
            onChange={(e) => setTo(e.target.value)}
            className={`${INPUT} w-20`}
          />
        </label>
        <Button onClick={applyRange}>{t("playlist.selectRange")}</Button>
        <span aria-live="polite" className="ml-auto text-muted">
          {t("playlist.selectedCount", { count: selected.size })}
        </span>
      </div>

      <div
        ref={scrollRef}
        role="group"
        aria-label={t("playlist.itemsGroup")}
        className="h-64 overflow-auto rounded border border-line"
      >
        <div style={{ height: virtualizer.getTotalSize(), position: "relative" }}>
          {items.map((item) => {
            const entry = visible[item.index];
            if (!entry) return null;
            const title = entry.title ?? entry.url;
            return (
              <label
                key={entry.index}
                style={{
                  position: "absolute",
                  top: 0,
                  left: 0,
                  width: "100%",
                  height: item.size,
                  transform: `translateY(${item.start}px)`,
                }}
                className="flex cursor-pointer items-center gap-2 px-2 text-sm hover:bg-hover"
              >
                <input
                  type="checkbox"
                  checked={selected.has(entry.index)}
                  onChange={() => setMany([entry.index], !selected.has(entry.index))}
                  aria-label={`${entry.index}. ${title}`}
                />
                <span className="w-10 shrink-0 text-right text-xs text-muted">{entry.index}</span>
                {entry.thumbnail ? (
                  <RemoteImage
                    src={entry.thumbnail}
                    className="h-9 w-16 shrink-0 rounded object-cover"
                    fallback={<div className="h-9 w-16 shrink-0 rounded bg-thumb" />}
                  />
                ) : (
                  <div className="h-9 w-16 shrink-0 rounded bg-thumb" />
                )}
                <span className="min-w-0 flex-1 truncate" title={title}>
                  {title}
                </span>
                <span className="shrink-0 text-xs text-muted">
                  {formatDuration(entry.durationS)}
                </span>
              </label>
            );
          })}
        </div>
      </div>

      <div className="flex flex-col gap-2 text-sm">
        <TabList
          tabs={[
            { value: "video", label: t("common.video") },
            { value: "audio", label: t("common.audio") },
          ]}
          value={kind}
          onChange={setKind}
          label={t("analyze.kindLabel")}
          baseId={tabsId}
        />
        <div {...tabPanelProps(tabsId, kind)}>
          {kind === "video" ? (
            <div className="flex flex-wrap gap-3">
              <label className="flex items-center gap-2">
                {t("playlist.maxQuality")}
                <select
                  value={maxHeight ?? ""}
                  onChange={(e) =>
                    setMaxHeight(e.target.value === "" ? null : Number(e.target.value))
                  }
                  className={INPUT}
                >
                  {MAX_HEIGHTS.map((h) => (
                    <option key={h.label} value={h.value ?? ""}>
                      {heightLabel(h.label)}
                    </option>
                  ))}
                </select>
              </label>
              <label className="flex items-center gap-2">
                {t("common.container")}
                <select
                  value={container}
                  onChange={(e) => setContainer(e.target.value as Container)}
                  className={INPUT}
                >
                  {VIDEO_CONTAINERS.map((c) => (
                    <option key={c.value} value={c.value}>
                      {c.label}
                    </option>
                  ))}
                </select>
              </label>
            </div>
          ) : (
            <label className="flex items-center gap-2">
              {t("playlist.audioFormat")}
              <select
                value={audioId}
                onChange={(e) => setAudioId(e.target.value)}
                className={INPUT}
              >
                {PLAYLIST_AUDIO.map((a) => (
                  <option key={a.id} value={a.id}>
                    {a.label}
                  </option>
                ))}
              </select>
            </label>
          )}
        </div>
        <div className="flex flex-wrap items-center gap-3">
          <label className="flex items-center gap-2">
            {t("playlist.subtitleLanguages")}
            <input
              type="text"
              placeholder="it, en"
              value={languages}
              onChange={(e) => setLanguages(e.target.value)}
              className={`${INPUT} w-32`}
            />
          </label>
          <label className="flex items-center gap-1">
            <input
              type="checkbox"
              checked={automatic}
              onChange={(e) => setAutomatic(e.target.checked)}
            />
            {t("playlist.alsoAutomatic")}
          </label>
          <label className="flex items-center gap-2">
            {t("playlist.mode")}
            <select
              value={effectiveSubMode}
              onChange={(e) => setSubMode(e.target.value as SubtitleMode)}
              className={INPUT}
            >
              <option value="file">{t("analyze.subtitleFile")}</option>
              <option value="embed" disabled={kind === "audio"}>
                {t("analyze.subtitleEmbed")}
              </option>
            </select>
          </label>
        </div>
      </div>

      {error ? <ErrorMessage message={error.message} detail={error.detail} /> : null}

      <div className="flex justify-end gap-2">
        <Button onClick={onClose}>{t("common.close")}</Button>
        <Button
          variant="primary"
          disabled={selected.size === 0 || enqueue.isPending}
          onClick={submit}
        >
          {t("playlist.downloadItems", { count: selected.size })}
        </Button>
      </div>
    </div>
  );
}
