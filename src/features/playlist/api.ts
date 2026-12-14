import { useMutation } from "@tanstack/react-query";
import { commands, type FormatRequest_Deserialize, type SubtitleRequest } from "@/bindings";
import { unwrap } from "../downloads/commandError";
import { buildPlaylistDownloads } from "./build";
import type { PlaylistResult } from "./types";

interface EnqueuePlaylist {
  playlist: PlaylistResult;
  selected: ReadonlySet<number>;
  request: FormatRequest_Deserialize;
  qualityLabel: string;
  subtitles: SubtitleRequest | null;
}

/** Queues the chosen items with a single call, in the default folder. */
export function useEnqueuePlaylist() {
  return useMutation({
    mutationFn: async ({
      playlist,
      selected,
      request,
      qualityLabel,
      subtitles,
    }: EnqueuePlaylist) => {
      const outputDir = unwrap(await commands.defaultOutputDir());
      const downloads = buildPlaylistDownloads(
        playlist,
        selected,
        request,
        qualityLabel,
        outputDir,
        subtitles,
      );
      return unwrap(await commands.enqueue(downloads));
    },
  });
}
