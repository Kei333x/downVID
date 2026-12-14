import { useMutation, useQuery } from "@tanstack/react-query";
import { commands, type FormatRequest_Deserialize, type SubtitleRequest } from "@/bindings";
import { unwrap } from "../downloads/commandError";
import { buildNewDownload, type VideoResult } from "./build";

/** Analyzes a URL. Closing the dialog unmounts the query and discards the incoming result. */
export function useAnalysis(url: string) {
  return useQuery({
    queryKey: ["analyze", url],
    queryFn: async () => unwrap(await commands.analyzeUrl(url)),
    retry: false,
    staleTime: 0,
    gcTime: 0,
    refetchOnWindowFocus: false,
  });
}

interface StartDownload {
  media: VideoResult;
  request: FormatRequest_Deserialize;
  qualityLabel: string;
  subtitles?: SubtitleRequest | null;
}

/** Queues the chosen download in the default folder. */
export function useStartDownload() {
  return useMutation({
    mutationFn: async ({ media, request, qualityLabel, subtitles = null }: StartDownload) => {
      const outputDir = unwrap(await commands.defaultOutputDir());
      return unwrap(
        await commands.enqueue([
          buildNewDownload(media, request, qualityLabel, outputDir, subtitles),
        ]),
      );
    },
  });
}
