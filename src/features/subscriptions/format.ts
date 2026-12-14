import type { FormatRequest_Serialize } from "@/bindings";
import { i18n } from "@/i18n";
import { audioPresetOf } from "../settings/smartQuality";

/** Check intervals that can be offered, in minutes (15 minutes … 1 week). */
export const INTERVALS_M = [15, 30, 60, 180, 360, 720, 1440, 10080] as const;

const WEEK_M = 10080;
const DAY_M = 1440;

/** Readable interval: "every 15 minutes", "every hour", "every 6 hours", "every day"… */
export function formatInterval(minutes: number): string {
  if (minutes >= WEEK_M && minutes % WEEK_M === 0) {
    return i18n.t("subscriptions.every.weeks", { count: minutes / WEEK_M });
  }
  if (minutes >= DAY_M && minutes % DAY_M === 0) {
    return i18n.t("subscriptions.every.days", { count: minutes / DAY_M });
  }
  if (minutes >= 60 && minutes % 60 === 0) {
    return i18n.t("subscriptions.every.hours", { count: minutes / 60 });
  }
  return i18n.t("subscriptions.every.minutes", { count: minutes });
}

/** Time elapsed since `timestampMs`: "just now", "5 min ago", "3 h ago", "2 d ago". */
export function formatRelative(timestampMs: number, nowMs: number): string {
  const minutes = Math.max(0, Math.floor((nowMs - timestampMs) / 60_000));
  if (minutes < 1) return i18n.t("subscriptions.relative.now");
  if (minutes < 60) return i18n.t("subscriptions.relative.minutes", { count: minutes });
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return i18n.t("subscriptions.relative.hours", { count: hours });
  return i18n.t("subscriptions.relative.days", { count: Math.floor(hours / 24) });
}

/** Short description of the chosen quality: "1080p · MP4", "MP3 320". */
export function formatQuality(request: FormatRequest_Serialize): string {
  if (request.mode === "audio") return audioPresetOf(request).label;
  const container = request.container.toUpperCase();
  if (request.mode === "exact") return container;
  const height =
    request.maxHeight === null ? i18n.t("common.best") : `${String(request.maxHeight)}p`;
  return `${height} · ${container}`;
}
