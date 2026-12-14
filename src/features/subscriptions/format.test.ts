import { afterEach, describe, expect, it } from "vitest";
import { setLanguage } from "@/i18n";
import { formatInterval, formatQuality, formatRelative } from "./format";

afterEach(() => setLanguage("en"));

describe("formatInterval", () => {
  it("writes the offered intervals in readable form", () => {
    expect(formatInterval(15)).toBe("every 15 minutes");
    expect(formatInterval(30)).toBe("every 30 minutes");
    expect(formatInterval(60)).toBe("every hour");
    expect(formatInterval(180)).toBe("every 3 hours");
    expect(formatInterval(360)).toBe("every 6 hours");
    expect(formatInterval(720)).toBe("every 12 hours");
    expect(formatInterval(1440)).toBe("every day");
    expect(formatInterval(10080)).toBe("every week");
  });

  it("handles values outside the list", () => {
    expect(formatInterval(90)).toBe("every 90 minutes");
    expect(formatInterval(2880)).toBe("every 2 days");
  });

  it("follows the language", async () => {
    await setLanguage("it");
    expect(formatInterval(60)).toBe("ogni ora");
    expect(formatInterval(360)).toBe("ogni 6 ore");
  });
});

describe("formatRelative", () => {
  const now = 1_000_000_000_000;
  it("picks the suitable unit", () => {
    expect(formatRelative(now - 10_000, now)).toBe("just now");
    expect(formatRelative(now - 5 * 60_000, now)).toBe("5 min ago");
    expect(formatRelative(now - 3 * 3_600_000, now)).toBe("3 h ago");
    expect(formatRelative(now - 2 * 86_400_000, now)).toBe("2 d ago");
  });

  it("a clock set back does not give negative values", () => {
    expect(formatRelative(now + 60_000, now)).toBe("just now");
  });
});

describe("formatQuality", () => {
  it("describes video and audio", () => {
    expect(
      formatQuality({
        mode: "video",
        maxHeight: 1080,
        maxFps: null,
        codec: "any",
        hdr: false,
        container: "mp4",
      }),
    ).toBe("1080p · MP4");
    expect(formatQuality({ mode: "audio", container: "mp3", bitrateK: 320 })).toBe("MP3 320");
  });
});
