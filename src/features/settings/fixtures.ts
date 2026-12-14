import type { Settings_Serialize } from "@/bindings";

/** Sample settings (the app defaults). */
export function makeSettings(overrides: Partial<Settings_Serialize> = {}): Settings_Serialize {
  return {
    outputDir: null,
    maxConcurrent: 3,
    resumeOnStart: true,
    filenameTemplate: "%(title)s [%(id)s].%(ext)s",
    embedMetadata: true,
    embedThumbnail: false,
    embedChapters: true,
    rateLimitKib: null,
    proxy: null,
    smartMode: false,
    smartRequest: {
      mode: "video",
      maxHeight: null,
      maxFps: null,
      codec: "any",
      hdr: false,
      container: "mp4",
    },
    smartSubtitles: null,
    clipboardWatch: true,
    notifications: true,
    autostart: false,
    closeToTray: false,
    theme: "system",
    language: "en",
    autoUpdateYtdlp: true,
    ytdlpChannel: "stable",
    ...overrides,
  };
}
