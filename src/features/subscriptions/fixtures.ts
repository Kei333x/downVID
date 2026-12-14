import type { Subscription_Serialize } from "@/bindings";

/** Sample subscription for tests. */
export function makeSubscription(
  overrides: Partial<Subscription_Serialize> = {},
): Subscription_Serialize {
  return {
    id: "01900000-0000-7000-8000-0000000000a1",
    url: "https://www.youtube.com/@channel",
    title: "Test channel",
    request: {
      mode: "video",
      maxHeight: 1080,
      maxFps: null,
      codec: "any",
      hdr: false,
      container: "mp4",
    },
    subtitles: null,
    outputDir: null,
    checkEveryM: 360,
    enabled: true,
    skipShorts: false,
    skipLive: false,
    lastCheckAt: Date.now() - 5 * 60_000,
    lastError: null,
    queuedTotal: 3,
    createdAt: 1,
    ...overrides,
  };
}
