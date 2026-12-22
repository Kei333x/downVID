import type { DownloadStatus } from "@/bindings";
import { i18n } from "@/i18n";

/** Number locale for the current UI language. */
function currentLocale(): "it-IT" | "en-US" {
  return i18n.language === "en" ? "en-US" : "it-IT";
}

const formatters = new Map<string, { decimal: Intl.NumberFormat; integer: Intl.NumberFormat }>();

function numberFormats() {
  const locale = currentLocale();
  let found = formatters.get(locale);
  if (!found) {
    found = {
      decimal: new Intl.NumberFormat(locale, {
        maximumFractionDigits: 1,
        minimumFractionDigits: 1,
      }),
      integer: new Intl.NumberFormat(locale, { maximumFractionDigits: 0 }),
    };
    formatters.set(locale, found);
  }
  return found;
}

const UNITS = ["B", "KB", "MB", "GB", "TB"] as const;

/** Human-readable size with the locale's decimal separator: "1.5 MB". `null` or invalid values: "–". */
export function formatBytes(bytes: number | null | undefined): string {
  if (bytes === null || bytes === undefined || !Number.isFinite(bytes) || bytes < 0) return "–";
  let value = bytes;
  let unit = 0;
  // Compares the value as it will be shown: 1023.99 KB rounds to "1,024.0" and becomes 1.0 MB.
  const shown = () => (unit === 0 ? Math.round(value) : Math.round(value * 10) / 10);
  while (shown() >= 1024 && unit < UNITS.length - 1) {
    value /= 1024;
    unit += 1;
  }
  const { decimal, integer } = numberFormats();
  const text = unit === 0 ? integer.format(value) : decimal.format(value);
  return `${text} ${UNITS[unit]}`;
}

/** Speed in bytes per second: "2.4 MB/s". */
export function formatSpeed(bps: number | null | undefined): string {
  if (bps === null || bps === undefined || !Number.isFinite(bps) || bps < 0) return "–";
  return `${formatBytes(bps)}/s`;
}

/** Duration or remaining time: "45 s", "1 min 20 s", "2 h 5 min". */
export function formatDuration(seconds: number | null | undefined): string {
  if (seconds === null || seconds === undefined || !Number.isFinite(seconds) || seconds < 0) {
    return "–";
  }
  const total = Math.round(seconds);
  const h = Math.floor(total / 3600);
  const m = Math.floor((total % 3600) / 60);
  const s = total % 60;
  if (h > 0) return m > 0 ? `${h} h ${m} min` : `${h} h`;
  if (m > 0) return s > 0 ? `${m} min ${s} s` : `${m} min`;
  return `${s} s`;
}

/** Status label in the current language. */
export function statusLabel(status: DownloadStatus): string {
  return i18n.t(`status.${status}`);
}

export type RowAction = "pause" | "resume" | "retry" | "cancel" | "remove" | "open" | "reveal";

/** Actions available for a status, in display order. */
export function rowActions(status: DownloadStatus): RowAction[] {
  switch (status) {
    case "queued":
    case "analyzing":
    case "downloading":
    case "postprocessing":
      return ["pause", "cancel", "remove"];
    case "paused":
      return ["resume", "cancel", "remove"];
    case "error":
      return ["retry", "cancel", "remove"];
    case "done":
      return ["open", "reveal", "remove"];
    case "canceled":
      return ["remove"];
  }
}
