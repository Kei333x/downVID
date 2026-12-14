import type { Container, FormatRequest_Serialize, SubtitleMode, SubtitleRequest } from "@/bindings";

export type SmartKind = "video" | "audio";
export type VideoRequest = Extract<FormatRequest_Serialize, { mode: "video" }>;

/** Maximum qualities that can be offered (`null` = the best). */
export const SMART_HEIGHTS: Array<number | null> = [null, 2160, 1440, 1080, 720, 480, 360];

export const SMART_VIDEO_CONTAINERS: Container[] = ["mp4", "mkv"];

export interface AudioPreset {
  id: string;
  label: string;
  container: Container;
  bitrateK: number | null;
}

export const SMART_AUDIO: AudioPreset[] = [
  { id: "mp3", label: "MP3 320", container: "mp3", bitrateK: 320 },
  { id: "m4a", label: "M4A", container: "m4a", bitrateK: 256 },
  { id: "opus", label: "Opus", container: "opus", bitrateK: 160 },
  { id: "flac", label: "FLAC", container: "flac", bitrateK: null },
];

const DEFAULT_VIDEO: VideoRequest = {
  mode: "video",
  maxHeight: null,
  maxFps: null,
  codec: "any",
  hdr: false,
  container: "mp4",
};

export function kindOf(request: FormatRequest_Serialize): SmartKind {
  return request.mode === "audio" ? "audio" : "video";
}

/** The request as video: if it already is one it stays as is, otherwise it starts from the defaults. */
export function asVideo(request: FormatRequest_Serialize): VideoRequest {
  return request.mode === "video" ? request : DEFAULT_VIDEO;
}

export function audioPresetOf(request: FormatRequest_Serialize): AudioPreset {
  const found =
    request.mode === "audio" ? SMART_AUDIO.find((p) => p.container === request.container) : null;
  return (
    found ?? SMART_AUDIO[0] ?? { id: "mp3", label: "MP3 320", container: "mp3", bitrateK: 320 }
  );
}

export function audioRequest(preset: AudioPreset): FormatRequest_Serialize {
  return { mode: "audio", container: preset.container, bitrateK: preset.bitrateK };
}

/** Languages separated by commas (or spaces), without empty entries or duplicates. */
export function parseLanguages(text: string): string[] {
  const items = text
    .split(/[,\s]+/)
    .map((s) => s.trim())
    .filter((s) => s !== "");
  return [...new Set(items)];
}

/** `null` if no language is given. */
export function buildSubtitles(
  text: string,
  automatic: boolean,
  mode: SubtitleMode,
): SubtitleRequest | null {
  const languages = parseLanguages(text);
  return languages.length === 0 ? null : { languages, automatic, mode };
}
