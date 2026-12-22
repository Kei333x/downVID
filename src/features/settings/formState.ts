import type {
  Settings_Deserialize,
  Settings_Serialize,
  SettingsError,
  SubtitleMode,
} from "@/bindings";
import { buildSubtitles } from "./smartQuality";

/** Form state: the settings plus the fields edited as text. */
export interface FormState {
  draft: Settings_Serialize;
  maxText: string;
  rateText: string;
  subtitleLanguages: string;
  subtitleAutomatic: boolean;
  subtitleMode: SubtitleMode;
}

export function fromSettings(settings: Settings_Serialize): FormState {
  const subs = settings.smartSubtitles;
  return {
    draft: settings,
    maxText: String(settings.maxConcurrent),
    rateText: settings.rateLimitKib === null ? "" : String(settings.rateLimitKib),
    subtitleLanguages: subs ? subs.languages.join(", ") : "",
    subtitleAutomatic: subs?.automatic ?? false,
    subtitleMode: subs?.mode ?? "file",
  };
}

function keepEdits<T extends object>(current: T, submitted: T, saved: T): T {
  const merged = { ...saved };
  for (const key in current) {
    if (current[key] !== submitted[key]) merged[key] = current[key];
  }
  return merged;
}

/** The form after a save: what was edited while it ran stays, the rest takes the saved values. */
export function mergeSaved(
  current: FormState,
  submitted: FormState,
  saved: Settings_Serialize,
): FormState {
  const next = fromSettings(saved);
  return {
    ...keepEdits(current, submitted, next),
    draft: keepEdits(current.draft, submitted.draft, next.draft),
  };
}

/** True if the form shows exactly these settings, with nothing left to save. */
export function isSaved(form: FormState, saved: Settings_Serialize): boolean {
  return JSON.stringify(form) === JSON.stringify(mergeSaved(form, form, saved));
}

const U32_MAX = 4_294_967_295;

function blankToNull(text: string | null): string | null {
  const trimmed = (text ?? "").trim();
  return trimmed === "" ? null : trimmed;
}

/** An unreadable or negative number, or one beyond `u32`, becomes 0, which the backend rejects with a message next to the field. */
export function toInt(text: string): number {
  const value = Number(text.trim());
  return Number.isInteger(value) && value >= 0 && value <= U32_MAX ? value : 0;
}

/** The settings to send to `setSettings`. */
export function toSettings(form: FormState): Settings_Deserialize {
  const { draft } = form;
  return {
    ...draft,
    outputDir: blankToNull(draft.outputDir),
    proxy: blankToNull(draft.proxy),
    maxConcurrent: toInt(form.maxText),
    rateLimitKib: form.rateText.trim() === "" ? null : toInt(form.rateText),
    smartSubtitles: buildSubtitles(
      form.subtitleLanguages,
      form.subtitleAutomatic,
      form.subtitleMode,
    ),
  };
}

export const KNOWN_FIELDS = [
  "outputDir",
  "maxConcurrent",
  "resumeOnStart",
  "filenameTemplate",
  "embedMetadata",
  "embedThumbnail",
  "embedChapters",
  "rateLimitKib",
  "proxy",
  "smartMode",
  "smartRequest",
  "smartSubtitles",
  "clipboardWatch",
  "notifications",
  "autostart",
  "closeToTray",
  "theme",
  "language",
  "autoUpdateYtdlp",
  "ytdlpChannel",
];

/** Errors for a field the form does not show: listed at the top so they are not lost. */
export function unmatchedErrors(errors: SettingsError[]): SettingsError[] {
  return errors.filter(
    (e) =>
      !KNOWN_FIELDS.some(
        (f) => e.field === f || e.field.startsWith(`${f}.`) || e.field.startsWith(`${f}[`),
      ),
  );
}
