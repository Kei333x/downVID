import type { DownloadRow_Serialize } from "@/bindings";

/** Sample row for tests. */
export function makeRow(overrides: Partial<DownloadRow_Serialize> = {}): DownloadRow_Serialize {
  return {
    id: "01900000-0000-7000-8000-000000000001",
    url: "https://example.com/watch?v=1",
    extractor: "youtube",
    mediaId: "1",
    title: "Test video",
    uploader: "Channel",
    durationS: 120,
    thumbnailUrl: null,
    request: { mode: "audio", container: "mp3", bitrateK: 320 },
    qualityLabel: "MP3 320",
    outputDir: "C:\\Video",
    outputPath: null,
    status: "queued",
    progress: null,
    bytesTotal: null,
    bytesDone: null,
    speedBps: null,
    etaS: null,
    error: null,
    attempts: 0,
    priority: 0,
    createdAt: 1,
    startedAt: null,
    finishedAt: null,
    subtitles: null,
    playlist: null,
    notice: null,
    ...overrides,
  };
}
