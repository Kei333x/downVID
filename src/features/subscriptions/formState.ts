import type {
  FormatRequest_Serialize,
  NewSubscription_Deserialize,
  Subscription_Serialize,
  SubtitleMode,
} from "@/bindings";
import { buildSubtitles } from "../settings/smartQuality";

export const MAX_DOWNLOAD_LATEST = 15;

/** State of the add/edit form. Numbers stay text until submitted. */
export interface SubscriptionForm {
  url: string;
  request: FormatRequest_Serialize;
  subtitleLanguages: string;
  subtitleAutomatic: boolean;
  subtitleMode: SubtitleMode;
  outputDir: string;
  checkEveryM: number;
  downloadLatest: string;
  skipShorts: boolean;
  skipLive: boolean;
}

export function emptyForm(): SubscriptionForm {
  return {
    url: "",
    request: {
      mode: "video",
      maxHeight: null,
      maxFps: null,
      codec: "any",
      hdr: false,
      container: "mp4",
    },
    subtitleLanguages: "",
    subtitleAutomatic: false,
    subtitleMode: "file",
    outputDir: "",
    checkEveryM: 360,
    downloadLatest: "0",
    skipShorts: false,
    skipLive: false,
  };
}

export function fromSubscription(sub: Subscription_Serialize): SubscriptionForm {
  return {
    url: sub.url,
    request: sub.request,
    subtitleLanguages: sub.subtitles?.languages.join(", ") ?? "",
    subtitleAutomatic: sub.subtitles?.automatic ?? false,
    subtitleMode: sub.subtitles?.mode ?? "file",
    outputDir: sub.outputDir ?? "",
    checkEveryM: sub.checkEveryM,
    downloadLatest: "0",
    skipShorts: sub.skipShorts,
    skipLive: sub.skipLive,
  };
}

/** Whole number from 0 to `MAX_DOWNLOAD_LATEST`, or `null` if the text is invalid. */
export function parseDownloadLatest(text: string): number | null {
  const trimmed = text.trim();
  if (!/^\d+$/.test(trimmed)) return null;
  const value = Number(trimmed);
  return value <= MAX_DOWNLOAD_LATEST ? value : null;
}

function folderOrNull(text: string): string | null {
  const trimmed = text.trim();
  return trimmed === "" ? null : trimmed;
}

/** The fields shared by add and edit, already in the backend's shape. */
export function commonFields(form: SubscriptionForm) {
  return {
    request: form.request,
    subtitles: buildSubtitles(form.subtitleLanguages, form.subtitleAutomatic, form.subtitleMode),
    outputDir: folderOrNull(form.outputDir),
    checkEveryM: form.checkEveryM,
    skipShorts: form.skipShorts,
    skipLive: form.skipLive,
  };
}

/** `null` if the URL is empty or "latest N" is invalid (the form shows the error). */
export function toNewSubscription(form: SubscriptionForm): NewSubscription_Deserialize | null {
  const url = form.url.trim();
  const downloadLatest = parseDownloadLatest(form.downloadLatest);
  if (url === "" || downloadLatest === null) return null;
  return { url, ...commonFields(form), downloadLatest };
}

/** The subscription updated with the form values (URL and history do not change). */
export function toUpdatedSubscription(
  sub: Subscription_Serialize,
  form: SubscriptionForm,
): Subscription_Serialize {
  return { ...sub, ...commonFields(form) };
}
