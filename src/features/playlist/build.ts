import type {
  Container,
  FormatRequest_Deserialize,
  NewDownload_Deserialize,
  PlaylistEntry_Serialize,
  SubtitleMode,
  SubtitleRequest,
} from "@/bindings";
import type { PlaylistResult } from "./types";

/** Reference label of the no-limit option: the UI translates it. */
export const BEST_LABEL = "Best";

export interface HeightOption {
  value: number | null;
  label: string;
}

/** Maximum quality for all items of a playlist. */
export const MAX_HEIGHTS: HeightOption[] = [
  { value: null, label: BEST_LABEL },
  { value: 2160, label: "2160p" },
  { value: 1440, label: "1440p" },
  { value: 1080, label: "1080p" },
  { value: 720, label: "720p" },
  { value: 480, label: "480p" },
  { value: 360, label: "360p" },
];

export interface PlaylistAudio {
  id: string;
  label: string;
  request: FormatRequest_Deserialize;
}

export const PLAYLIST_AUDIO: PlaylistAudio[] = [
  {
    id: "mp3",
    label: "MP3 320 kbit/s",
    request: { mode: "audio", container: "mp3", bitrateK: 320 },
  },
  { id: "m4a", label: "M4A", request: { mode: "audio", container: "m4a", bitrateK: 256 } },
  { id: "opus", label: "Opus", request: { mode: "audio", container: "opus", bitrateK: 160 } },
  { id: "flac", label: "FLAC", request: { mode: "audio", container: "flac", bitrateK: null } },
];

export function playlistVideoRequest(
  maxHeight: number | null,
  container: Container,
): FormatRequest_Deserialize {
  return { mode: "video", maxHeight, maxFps: null, codec: "any", hdr: false, container };
}

/** Items whose title (or URL, if missing) contains the text, case-insensitively. */
export function filterEntries(
  entries: PlaylistEntry_Serialize[],
  query: string,
): PlaylistEntry_Serialize[] {
  const needle = query.trim().toLowerCase();
  if (needle === "") return entries;
  return entries.filter((e) => (e.title ?? e.url).toLowerCase().includes(needle));
}

/** Positions (1-based) of the items between `from` and `to`, inclusive. */
export function entriesInRange(
  entries: PlaylistEntry_Serialize[],
  from: number,
  to: number,
): number[] {
  const lo = Math.min(from, to);
  const hi = Math.max(from, to);
  return entries.filter((e) => e.index >= lo && e.index <= hi).map((e) => e.index);
}

/** From "it, en" to `["it", "en"]`; accepts commas, semicolons and spaces. */
export function parseLanguages(text: string): string[] {
  return [...new Set(text.split(/[\s,;]+/).filter((l) => l !== ""))];
}

export function playlistSubtitles(
  languagesText: string,
  automatic: boolean,
  mode: SubtitleMode,
): SubtitleRequest | null {
  const languages = parseLanguages(languagesText);
  if (languages.length === 0) return null;
  return { languages, automatic, mode };
}

/** One `NewDownload` per chosen item, in playlist order. */
export function buildPlaylistDownloads(
  playlist: PlaylistResult,
  selected: ReadonlySet<number>,
  request: FormatRequest_Deserialize,
  qualityLabel: string,
  outputDir: string,
  subtitles: SubtitleRequest | null,
): NewDownload_Deserialize[] {
  const count = playlist.entryCount ?? playlist.entries.length;
  return playlist.entries
    .filter((e) => selected.has(e.index))
    .map((e) => ({
      url: e.url,
      extractor: null,
      mediaId: null,
      title: e.title,
      uploader: e.uploader,
      durationS: e.durationS,
      thumbnailUrl: e.thumbnail,
      request,
      qualityLabel,
      outputDir,
      priority: 0,
      subtitles,
      playlist: { title: playlist.title, index: e.index, count },
    }));
}
