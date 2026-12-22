import type {
  AnalyzeResult_Serialize,
  AudioOption_Serialize,
  Container,
  FormatRequest_Deserialize,
  NewDownload_Deserialize,
  SubtitleMode,
  SubtitleRequest,
  SubtitleTrack_Serialize,
  VideoOption_Serialize,
} from "@/bindings";
import { i18n } from "@/i18n";

export type VideoResult = Extract<AnalyzeResult_Serialize, { kind: "video" }>;

/** Containers offered for video (no WebM for now: the labels do not tell the codec). */
export const VIDEO_CONTAINERS: Array<{ value: Container; label: string }> = [
  { value: "mp4", label: "MP4" },
  { value: "mkv", label: "MKV" },
];

export interface QuickAudio {
  id: string;
  label: string;
  request: FormatRequest_Deserialize;
}

/** Quick audio conversions. */
export const QUICK_AUDIO: QuickAudio[] = [
  {
    id: "mp3",
    label: "MP3 320",
    request: { mode: "audio", container: "mp3", bitrateK: 320 },
  },
  {
    id: "m4a",
    label: "M4A",
    request: { mode: "audio", container: "m4a", bitrateK: 256 },
  },
  {
    id: "opus",
    label: "Opus",
    request: { mode: "audio", container: "opus", bitrateK: 160 },
  },
  {
    id: "flac",
    label: "FLAC",
    request: { mode: "audio", container: "flac", bitrateK: null },
  },
];

export function videoRequest(
  option: VideoOption_Serialize,
  container: Container,
): FormatRequest_Deserialize {
  return {
    mode: "exact",
    videoFormatId: option.videoFormatId,
    audioFormatId: option.audioFormatId,
    container,
  };
}

const AUDIO_CONTAINERS: Record<AudioOption_Serialize["codec"], Container> = {
  aac: "m4a",
  opus: "opus",
  vorbis: "ogg",
  mp3: "mp3",
  flac: "flac",
  other: "m4a",
};

/** Exact copy of an audio track, in the matching container. */
export function exactAudioRequest(option: AudioOption_Serialize): FormatRequest_Deserialize {
  return {
    mode: "exact",
    videoFormatId: null,
    audioFormatId: option.formatId,
    container: AUDIO_CONTAINERS[option.codec],
  };
}

export function buildNewDownload(
  media: VideoResult,
  request: FormatRequest_Deserialize,
  qualityLabel: string,
  outputDir: string,
  subtitles: SubtitleRequest | null = null,
): NewDownload_Deserialize {
  return {
    // A video found in a page is queued as the page link, like a download added without the
    // dialog: cookies and retries go by the link the user gave.
    url: media.pageUrl ?? media.webpageUrl,
    ...(media.pageUrl ? { mediaUrl: media.webpageUrl } : {}),
    extractor: media.extractor,
    mediaId: media.id,
    title: media.title,
    uploader: media.uploader,
    durationS: media.durationS,
    thumbnailUrl: media.thumbnail,
    request,
    qualityLabel,
    outputDir,
    priority: 0,
    subtitles,
  };
}

/**
 * Subtitles that can be offered: all the manual ones and, among the automatic ones, only the
 * transcript in the original language (code ending in `-orig`). Translated automatic ones are
 * excluded: YouTube rate-limits them (HTTP 429) and they add no value.
 */
export function selectableSubtitles(tracks: SubtitleTrack_Serialize[]): SubtitleTrack_Serialize[] {
  return tracks.filter((t) => !t.automatic || t.lang.endsWith("-orig"));
}

export function subtitleKey(track: SubtitleTrack_Serialize): string {
  return `${track.automatic ? "auto" : "manual"}:${track.lang}`;
}

export function subtitleLabel(track: SubtitleTrack_Serialize): string {
  const base = track.name ?? track.lang;
  return track.automatic ? i18n.t("analyze.automaticSuffix", { name: base }) : base;
}

/** `null` if no language was chosen. */
export function subtitleRequest(
  chosen: SubtitleTrack_Serialize[],
  mode: SubtitleMode,
): SubtitleRequest | null {
  if (chosen.length === 0) return null;
  return {
    languages: [...new Set(chosen.map((t) => t.lang))],
    automatic: chosen.some((t) => t.automatic),
    mode,
  };
}
