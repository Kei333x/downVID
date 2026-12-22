import { describe, expect, it } from "vitest";
import { buildNewDownload, type VideoResult } from "./build";

const PAGE = "https://page.example/ep1";
const VIDEO = "https://cdn.example/ep1.mp4";

function video(pageUrl: string | null): VideoResult {
  return {
    kind: "video",
    id: "ep1",
    extractor: "generic",
    webpageUrl: VIDEO,
    pageUrl,
    title: "Episode 1",
    uploader: null,
    channelUrl: null,
    durationS: 80,
    thumbnail: null,
    uploadDate: null,
    isLive: false,
    formats: [],
    subtitles: [],
    hasChapters: false,
  };
}

const request = { mode: "audio", container: "mp3", bitrateK: 320 } as const;

describe("buildNewDownload", () => {
  it("queues the page link and the address of the video found in it", () => {
    const built = buildNewDownload(video(PAGE), request, "MP3 320", "C:\\Video");
    expect(built.url).toBe(PAGE);
    expect(built.mediaUrl).toBe(VIDEO);
  });

  it("queues the video address alone when the video is the link itself", () => {
    const built = buildNewDownload(video(null), request, "MP3 320", "C:\\Video");
    expect(built.url).toBe(VIDEO);
    expect(built.mediaUrl ?? null).toBeNull();
  });
});
