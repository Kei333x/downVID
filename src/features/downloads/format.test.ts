import { afterEach, describe, expect, it } from "vitest";
import type { DownloadStatus } from "@/bindings";
import { setLanguage } from "@/i18n";
import { formatBytes, formatDuration, formatSpeed, rowActions, statusLabel } from "./format";

afterEach(async () => {
  await setLanguage("en");
});

describe("English locale numbers", () => {
  it("uses the decimal point and the English thousands separator", async () => {
    await setLanguage("en");
    expect(formatBytes(1536)).toBe("1.5 KB");
    expect(formatBytes(1023)).toBe("1,023 B");
    expect(formatSpeed(2.4 * 1024 * 1024)).toBe("2.4 MB/s");
    expect(formatBytes(2048 * 1024 ** 4)).toBe("2,048.0 TB");
    expect(formatDuration(80)).toBe("1 min 20 s");
  });

  it("switches to Italian number formatting when the language changes", async () => {
    await setLanguage("en");
    await setLanguage("it");
    expect(formatBytes(1536)).toBe("1,5 KB");
  });
});

describe("formatBytes", () => {
  it("handles zero, null and invalid values", () => {
    expect(formatBytes(0)).toBe("0 B");
    expect(formatBytes(null)).toBe("–");
    expect(formatBytes(undefined)).toBe("–");
    expect(formatBytes(-1)).toBe("–");
    expect(formatBytes(Number.NaN)).toBe("–");
  });

  it("uses the decimal point and the right units", () => {
    expect(formatBytes(1023)).toBe("1,023 B");
    expect(formatBytes(1536)).toBe("1.5 KB");
    expect(formatBytes(2.4 * 1024 * 1024)).toBe("2.4 MB");
    expect(formatBytes(5 * 1024 ** 3)).toBe("5.0 GB");
  });

  it("does not go beyond TB", () => {
    expect(formatBytes(2048 * 1024 ** 4)).toBe("2,048.0 TB");
  });
});

describe("formatSpeed", () => {
  it("adds /s", () => {
    expect(formatSpeed(2.4 * 1024 * 1024)).toBe("2.4 MB/s");
    expect(formatSpeed(0)).toBe("0 B/s");
    expect(formatSpeed(null)).toBe("–");
  });
});

describe("formatDuration", () => {
  it("formats seconds, minutes and hours", () => {
    expect(formatDuration(0)).toBe("0 s");
    expect(formatDuration(45)).toBe("45 s");
    expect(formatDuration(80)).toBe("1 min 20 s");
    expect(formatDuration(120)).toBe("2 min");
    expect(formatDuration(7500)).toBe("2 h 5 min");
    expect(formatDuration(7200)).toBe("2 h");
    expect(formatDuration(86400 * 2)).toBe("48 h");
  });

  it("rounds and handles null and negatives", () => {
    expect(formatDuration(59.6)).toBe("1 min");
    expect(formatDuration(null)).toBe("–");
    expect(formatDuration(-5)).toBe("–");
    expect(formatDuration(Number.POSITIVE_INFINITY)).toBe("–");
  });
});

describe("statusLabel", () => {
  it("translates every status", () => {
    const all: DownloadStatus[] = [
      "queued",
      "analyzing",
      "downloading",
      "postprocessing",
      "paused",
      "done",
      "error",
      "canceled",
    ];
    const labels = all.map(statusLabel);
    expect(new Set(labels).size).toBe(all.length);
    expect(statusLabel("paused")).toBe("Paused");
    expect(statusLabel("done")).toBe("Completed");
  });
});

describe("rowActions", () => {
  it("assigns the actions per status", () => {
    expect(rowActions("queued")).toEqual(["pause", "cancel", "remove"]);
    expect(rowActions("analyzing")).toEqual(["pause", "cancel", "remove"]);
    expect(rowActions("downloading")).toEqual(["pause", "cancel", "remove"]);
    expect(rowActions("postprocessing")).toEqual(["pause", "cancel", "remove"]);
    expect(rowActions("paused")).toEqual(["resume", "cancel", "remove"]);
    expect(rowActions("error")).toEqual(["retry", "cancel", "remove"]);
    expect(rowActions("done")).toEqual(["open", "reveal", "remove"]);
    expect(rowActions("canceled")).toEqual(["remove"]);
  });
});

describe("formatBytes at a unit boundary", () => {
  it("moves to the next unit when the rounded value reaches 1024", () => {
    expect(formatBytes(1048570)).toBe("1.0 MB");
    expect(formatBytes(1024 ** 3 - 1)).toBe("1.0 GB");
    expect(formatBytes(1023.7)).toBe("1.0 KB");
    expect(formatBytes(1023)).toBe("1,023 B");
  });
});
