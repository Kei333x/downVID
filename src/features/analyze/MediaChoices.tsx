import { useId, useState } from "react";
import type { Container, FormatChoices_Serialize, SubtitleMode } from "@/bindings";
import { Button } from "@/components/ui/Button";
import { ErrorMessage } from "@/components/ui/ErrorMessage";
import { TabList, tabPanelProps } from "@/components/ui/Tabs";
import { RemoteImage } from "@/features/settings/RemoteImage";
import { useTranslation } from "@/i18n";
import { cn } from "@/lib/cn";
import { toUserError } from "../downloads/commandError";
import { formatBytes, formatDuration } from "../downloads/format";
import { useStartDownload } from "./api";
import {
  exactAudioRequest,
  QUICK_AUDIO,
  selectableSubtitles,
  subtitleKey,
  subtitleLabel,
  subtitleRequest,
  VIDEO_CONTAINERS,
  type VideoResult,
  videoRequest,
} from "./build";

type Kind = "video" | "audio";
type Tab = Kind | "subtitles";

interface MediaChoicesProps {
  media: VideoResult;
  choices: FormatChoices_Serialize | null;
  onClose: () => void;
}

function RadioRow({
  name,
  checked,
  onChange,
  label,
  hint,
  disabled = false,
}: {
  name: string;
  checked: boolean;
  onChange: () => void;
  label: string;
  hint?: string;
  disabled?: boolean;
}) {
  return (
    <label
      className={cn(
        "flex cursor-pointer items-center gap-2 rounded-ctl px-3 py-2 text-sm hover:bg-hover",
        checked && "bg-selected",
      )}
    >
      <input type="radio" name={name} checked={checked} onChange={onChange} disabled={disabled} />
      <span className="flex-1">{label}</span>
      {hint ? <span className="text-xs text-muted">{hint}</span> : null}
    </label>
  );
}

export function MediaChoices({ media, choices, onClose }: MediaChoicesProps) {
  const { t } = useTranslation();
  const groupId = useId();
  const start = useStartDownload();
  const videos = choices?.video ?? [];
  const audios = choices?.audio ?? [];

  const [tab, setTab] = useState<Tab>(videos.length > 0 || audios.length === 0 ? "video" : "audio");
  const subtitleTracks = selectableSubtitles(media.subtitles);
  // What gets downloaded: the last of the Video and Audio tabs; Subtitles is only an add-on.
  const [kind, setKind] = useState<Kind>(tab === "audio" ? "audio" : "video");
  const [chosenSubs, setChosenSubs] = useState<Set<string>>(new Set());
  const [subMode, setSubMode] = useState<SubtitleMode>("file");
  const effectiveSubMode: SubtitleMode = kind === "audio" ? "file" : subMode;
  const [videoIndex, setVideoIndex] = useState(0);
  const [container, setContainer] = useState<Container>("mp4");
  // "exact:<index>" or "quick:<id>"
  const [audioChoice, setAudioChoice] = useState(audios.length > 0 ? "exact:0" : "quick:mp3");

  const submit = () => {
    let request = null;
    let qualityLabel = "";
    if (kind === "video") {
      const option = videos[videoIndex];
      if (!option) return;
      request = videoRequest(option, container);
      qualityLabel = option.label;
    } else if (audioChoice.startsWith("exact:")) {
      const option = audios[Number(audioChoice.slice("exact:".length))];
      if (!option) return;
      request = exactAudioRequest(option);
      qualityLabel = option.label;
    } else {
      const quick = QUICK_AUDIO.find((q) => `quick:${q.id}` === audioChoice);
      if (!quick) return;
      request = quick.request;
      qualityLabel = quick.label;
    }
    const subtitles = subtitleRequest(
      subtitleTracks.filter((t) => chosenSubs.has(subtitleKey(t))),
      effectiveSubMode,
    );
    start.mutate({ media, request, qualityLabel, subtitles }, { onSuccess: onClose });
  };

  const canDownload = kind === "video" ? videos.length > 0 : true;
  const tabs: Tab[] =
    subtitleTracks.length > 0 ? ["video", "audio", "subtitles"] : ["video", "audio"];
  const TAB_LABELS: Record<Tab, string> = {
    video: t("common.video"),
    audio: t("common.audio"),
    subtitles: t("common.subtitles"),
  };
  const selectTab = (value: Tab) => {
    setTab(value);
    if (value !== "subtitles") setKind(value);
  };
  const toggleSub = (key: string) =>
    setChosenSubs((prev) => {
      const next = new Set(prev);
      if (!next.delete(key)) next.add(key);
      return next;
    });
  const error = start.error ? toUserError(start.error) : null;

  return (
    <div className="flex flex-col gap-3">
      <div className="flex gap-3">
        {media.thumbnail ? (
          <RemoteImage src={media.thumbnail} className="h-20 w-36 shrink-0 rounded object-cover" />
        ) : null}
        <div className="min-w-0">
          <p className="truncate font-medium" title={media.title}>
            {media.title}
          </p>
          {media.uploader ? <p className="text-sm text-muted">{media.uploader}</p> : null}
          {media.durationS !== null ? (
            <p className="text-sm text-muted">{formatDuration(media.durationS)}</p>
          ) : null}
        </div>
      </div>

      <TabList
        tabs={tabs.map((value) => ({ value, label: TAB_LABELS[value] }))}
        value={tab}
        onChange={selectTab}
        label={t("analyze.kindLabel")}
        baseId={groupId}
      />

      <div {...tabPanelProps(groupId, tab)} tabIndex={0} className="max-h-64 overflow-auto">
        {tab === "subtitles" ? (
          <div className="flex flex-col gap-1">
            <div role="group" aria-label={t("analyze.subtitleLanguages")}>
              {subtitleTracks.map((track) => (
                <label
                  key={subtitleKey(track)}
                  className="flex cursor-pointer items-center gap-2 rounded-ctl px-3 py-2 text-sm hover:bg-hover"
                >
                  <input
                    type="checkbox"
                    checked={chosenSubs.has(subtitleKey(track))}
                    onChange={() => toggleSub(subtitleKey(track))}
                  />
                  <span className="flex-1">{subtitleLabel(track)}</span>
                  <span className="text-xs text-muted">{track.lang}</span>
                </label>
              ))}
            </div>
            <div role="radiogroup" aria-label={t("analyze.subtitleMode")} className="pt-2">
              <RadioRow
                name={`${groupId}-submode`}
                checked={effectiveSubMode === "file"}
                onChange={() => setSubMode("file")}
                label={t("analyze.subtitleFile")}
              />
              <RadioRow
                name={`${groupId}-submode`}
                checked={effectiveSubMode === "embed"}
                onChange={() => setSubMode("embed")}
                label={t("analyze.subtitleEmbed")}
                hint={kind === "audio" ? t("analyze.embedNeedsVideo") : undefined}
                disabled={kind === "audio"}
              />
            </div>
          </div>
        ) : tab === "video" ? (
          videos.length === 0 ? (
            <p className="p-2 text-sm text-muted">{t("analyze.noVideo")}</p>
          ) : (
            <div role="radiogroup" aria-label={t("analyze.videoQuality")}>
              {videos.map((option, i) => (
                <RadioRow
                  key={`${option.videoFormatId}-${option.audioFormatId ?? ""}`}
                  name={`${groupId}-video`}
                  checked={videoIndex === i}
                  onChange={() => setVideoIndex(i)}
                  label={option.label}
                  hint={
                    option.estimatedSize !== null ? formatBytes(option.estimatedSize) : undefined
                  }
                />
              ))}
            </div>
          )
        ) : (
          <div role="radiogroup" aria-label={t("analyze.audioQuality")}>
            {audios.map((option, i) => (
              <RadioRow
                key={option.formatId}
                name={`${groupId}-audio`}
                checked={audioChoice === `exact:${i}`}
                onChange={() => setAudioChoice(`exact:${i}`)}
                label={option.label}
                hint={option.estimatedSize !== null ? formatBytes(option.estimatedSize) : undefined}
              />
            ))}
            <p className="px-2 pt-2 text-xs text-muted">{t("analyze.convertTo")}</p>
            {QUICK_AUDIO.map((quick) => (
              <RadioRow
                key={quick.id}
                name={`${groupId}-audio`}
                checked={audioChoice === `quick:${quick.id}`}
                onChange={() => setAudioChoice(`quick:${quick.id}`)}
                label={quick.label}
              />
            ))}
          </div>
        )}
      </div>

      {tab === "video" ? (
        <label className="flex items-center gap-2 text-sm">
          {t("common.container")}
          <select
            value={container}
            onChange={(e) => setContainer(e.target.value as Container)}
            className="min-h-10 rounded-ctl border border-line-strong bg-control px-3 text-fg"
          >
            {VIDEO_CONTAINERS.map((c) => (
              <option key={c.value} value={c.value}>
                {c.label}
              </option>
            ))}
          </select>
        </label>
      ) : null}

      {error ? <ErrorMessage message={error.message} detail={error.detail} /> : null}

      <div className="flex justify-end gap-2">
        <Button onClick={onClose}>{t("common.close")}</Button>
        <Button variant="primary" disabled={!canDownload || start.isPending} onClick={submit}>
          {t("common.download")}
        </Button>
      </div>
    </div>
  );
}
