import { type FormEvent, useRef, useState } from "react";
import type { Language, Settings_Serialize, SubtitleMode, Theme, YtDlpChannel } from "@/bindings";
import { Button } from "@/components/ui/Button";
import { ErrorMessage } from "@/components/ui/ErrorMessage";
import { LANGUAGES, useTranslation } from "@/i18n";
import { AccountsSection } from "../accounts/AccountsSection";
import { ComponentsSection } from "../components/ComponentsSection";
import { LogsSection } from "../components/LogsSection";
import { toUserError } from "../downloads/commandError";
import { SettingsFormError, usePickFolder, useSaveSettings, useSettings } from "./api";
import { usePreviewAppearance } from "./appearance";
import { Check, CONTROL, errorsFor, Field, Section } from "./fields";
import {
  type FormState,
  fromSettings,
  isSaved,
  mergeSaved,
  toSettings,
  unmatchedErrors,
} from "./formState";
import {
  asVideo,
  audioPresetOf,
  audioRequest,
  kindOf,
  SMART_AUDIO,
  SMART_HEIGHTS,
  SMART_VIDEO_CONTAINERS,
  type SmartKind,
} from "./smartQuality";

const THEMES: Theme[] = ["system", "light", "dark"];

interface SettingsPageProps {
  onBack: () => void;
}

export function SettingsPage({ onBack }: SettingsPageProps) {
  const { t } = useTranslation();
  const settings = useSettings();

  return (
    <main className="mx-auto flex h-screen max-w-3xl flex-col gap-4 overflow-auto p-4">
      <header className="flex items-center gap-3 border-b border-line pb-4">
        <Button onClick={onBack}>{t("settings.back")}</Button>
        <h1 tabIndex={-1} className="text-xl font-bold text-fg">
          {t("settings.title")}
        </h1>
      </header>
      {settings.isError ? <ErrorMessage message={t("settings.loadError")} /> : null}
      {settings.data ? <SettingsForm settings={settings.data} /> : null}
      <AccountsSection />
      <ComponentsSection />
      <LogsSection />
    </main>
  );
}

function SettingsForm({ settings }: { settings: Settings_Serialize }) {
  const { t } = useTranslation();
  const save = useSaveSettings();
  const pick = usePickFolder();
  const [form, setForm] = useState<FormState>(() => fromSettings(settings));
  const [justSaved, setJustSaved] = useState(false);
  const formRef = useRef(form);
  formRef.current = form;
  const { draft } = form;
  usePreviewAppearance(draft, settings);

  const patch = (changes: Partial<Settings_Serialize>) => {
    setJustSaved(false);
    setForm((f) => ({ ...f, draft: { ...f.draft, ...changes } }));
  };
  const patchForm = (changes: Partial<FormState>) => {
    setJustSaved(false);
    setForm((f) => ({ ...f, ...changes }));
  };

  const formErrors = save.error instanceof SettingsFormError ? save.error.errors : [];
  const otherError =
    save.error && !(save.error instanceof SettingsFormError) ? toUserError(save.error) : null;
  const general = unmatchedErrors(formErrors);
  const err = (name: string) => errorsFor(formErrors, name);

  const submit = (e: FormEvent) => {
    e.preventDefault();
    setJustSaved(false);
    const submitted = form;
    save.mutate(toSettings(submitted), {
      onSuccess: (saved) => {
        const merged = mergeSaved(formRef.current, submitted, saved);
        setForm(merged);
        // Text typed during the save is still to be saved.
        setJustSaved(isSaved(merged, saved));
      },
    });
  };

  const discard = () => {
    save.reset();
    setJustSaved(false);
    setForm(fromSettings(settings));
  };

  const browse = () =>
    pick.mutate(undefined, {
      onSuccess: (folder) => {
        if (folder !== null) patch({ outputDir: folder });
      },
    });

  const kind = kindOf(draft.smartRequest);
  const video = asVideo(draft.smartRequest);
  const setKind = (next: SmartKind) =>
    patch({
      smartRequest: next === "video" ? video : audioRequest(audioPresetOf(draft.smartRequest)),
    });
  const pickError = pick.error ? toUserError(pick.error) : null;

  return (
    <form onSubmit={submit} className="flex flex-col gap-4" noValidate>
      {general.length > 0 ? (
        <div
          role="alert"
          className="rounded-ctl border border-danger-line bg-danger-bg p-2 text-sm text-danger"
        >
          {general.map((e) => (
            <p key={`${e.field}:${e.message}`}>{e.message}</p>
          ))}
        </div>
      ) : null}
      {otherError ? (
        <ErrorMessage message={t("settings.saveError")} detail={otherError.message} />
      ) : null}

      <Section title={t("settings.sections.general")}>
        <Field label={t("settings.general.outputDir")} errors={err("outputDir")}>
          {(props) => (
            <div className="flex gap-2">
              <input
                {...props}
                type="text"
                value={draft.outputDir ?? ""}
                placeholder={t("settings.general.outputDirPlaceholder")}
                onChange={(e) => patch({ outputDir: e.target.value })}
                className={`${CONTROL} min-w-0 flex-1`}
              />
              <Button onClick={browse} disabled={pick.isPending}>
                {t("settings.general.browse")}
              </Button>
            </div>
          )}
        </Field>
        {pickError ? <ErrorMessage message={pickError.message} detail={pickError.detail} /> : null}
        <Field label={t("settings.general.maxConcurrent")} errors={err("maxConcurrent")}>
          {(props) => (
            <input
              {...props}
              type="number"
              min={1}
              max={10}
              value={form.maxText}
              onChange={(e) => patchForm({ maxText: e.target.value })}
              className={`${CONTROL} w-24`}
            />
          )}
        </Field>
        <Check
          label={t("settings.general.resumeOnStart")}
          checked={draft.resumeOnStart}
          onChange={(v) => patch({ resumeOnStart: v })}
          errors={err("resumeOnStart")}
        />
        <div className="flex flex-wrap gap-4">
          <Field label={t("settings.general.language")} errors={err("language")}>
            {(props) => (
              <select
                {...props}
                value={draft.language}
                onChange={(e) => patch({ language: e.target.value as Language })}
                className={CONTROL}
              >
                {LANGUAGES.map((l) => (
                  <option key={l} value={l}>
                    {t(`settings.languages.${l}`)}
                  </option>
                ))}
              </select>
            )}
          </Field>
          <Field label={t("settings.general.theme")} errors={err("theme")}>
            {(props) => (
              <select
                {...props}
                value={draft.theme}
                onChange={(e) => patch({ theme: e.target.value as Theme })}
                className={CONTROL}
              >
                {THEMES.map((v) => (
                  <option key={v} value={v}>
                    {t(`settings.themes.${v}`)}
                  </option>
                ))}
              </select>
            )}
          </Field>
        </div>
        <Check
          label={t("settings.general.autostart")}
          checked={draft.autostart}
          onChange={(v) => patch({ autostart: v })}
          errors={err("autostart")}
        />
        <Check
          label={t("settings.general.closeToTray")}
          checked={draft.closeToTray}
          onChange={(v) => patch({ closeToTray: v })}
          errors={err("closeToTray")}
        />
        <Check
          label={t("settings.general.notifications")}
          checked={draft.notifications}
          onChange={(v) => patch({ notifications: v })}
          errors={err("notifications")}
        />
        <Check
          label={t("settings.general.clipboardWatch")}
          checked={draft.clipboardWatch}
          onChange={(v) => patch({ clipboardWatch: v })}
          errors={err("clipboardWatch")}
        />
      </Section>

      <Section title={t("settings.sections.quality")}>
        <div className="flex flex-wrap gap-4">
          <Field label={t("settings.quality.kind")} errors={err("smartRequest")}>
            {(props) => (
              <select
                {...props}
                value={kind}
                onChange={(e) => setKind(e.target.value as SmartKind)}
                className={CONTROL}
              >
                <option value="video">{t("common.video")}</option>
                <option value="audio">{t("common.audio")}</option>
              </select>
            )}
          </Field>
          {kind === "video" ? (
            <>
              <Field label={t("settings.quality.maxHeight")} errors={[]}>
                {(props) => (
                  <select
                    {...props}
                    value={video.maxHeight ?? ""}
                    onChange={(e) =>
                      patch({
                        smartRequest: {
                          ...video,
                          maxHeight: e.target.value === "" ? null : Number(e.target.value),
                        },
                      })
                    }
                    className={CONTROL}
                  >
                    {SMART_HEIGHTS.map((h) => (
                      <option key={h ?? "best"} value={h ?? ""}>
                        {h === null ? t("common.best") : `${h}p`}
                      </option>
                    ))}
                  </select>
                )}
              </Field>
              <Field label={t("settings.quality.container")} errors={[]}>
                {(props) => (
                  <select
                    {...props}
                    value={video.container}
                    onChange={(e) =>
                      patch({
                        smartRequest: {
                          ...video,
                          container: e.target.value as typeof video.container,
                        },
                      })
                    }
                    className={CONTROL}
                  >
                    {SMART_VIDEO_CONTAINERS.map((c) => (
                      <option key={c} value={c}>
                        {c.toUpperCase()}
                      </option>
                    ))}
                  </select>
                )}
              </Field>
            </>
          ) : (
            <Field label={t("settings.quality.audioFormat")} errors={[]}>
              {(props) => (
                <select
                  {...props}
                  value={audioPresetOf(draft.smartRequest).id}
                  onChange={(e) => {
                    const preset = SMART_AUDIO.find((p) => p.id === e.target.value);
                    if (preset) patch({ smartRequest: audioRequest(preset) });
                  }}
                  className={CONTROL}
                >
                  {SMART_AUDIO.map((p) => (
                    <option key={p.id} value={p.id}>
                      {p.label}
                    </option>
                  ))}
                </select>
              )}
            </Field>
          )}
        </div>
        <Field label={t("settings.quality.subtitleLanguages")} errors={err("smartSubtitles")}>
          {(props) => (
            <input
              {...props}
              type="text"
              value={form.subtitleLanguages}
              placeholder="it, en"
              onChange={(e) => patchForm({ subtitleLanguages: e.target.value })}
              className={`${CONTROL} w-64`}
            />
          )}
        </Field>
        <Check
          label={t("settings.quality.subtitleAutomatic")}
          checked={form.subtitleAutomatic}
          onChange={(v) => patchForm({ subtitleAutomatic: v })}
        />
        <Field label={t("settings.quality.subtitleMode")} errors={[]}>
          {(props) => (
            <select
              {...props}
              value={form.subtitleMode}
              onChange={(e) => patchForm({ subtitleMode: e.target.value as SubtitleMode })}
              className={`${CONTROL} w-48`}
            >
              <option value="file">{t("settings.quality.subtitleFile")}</option>
              <option value="embed" disabled={kind === "audio"}>
                {t("settings.quality.subtitleEmbed")}
              </option>
            </select>
          )}
        </Field>
      </Section>

      <Section title={t("settings.sections.network")}>
        <Field label={t("settings.network.rateLimit")} errors={err("rateLimitKib")}>
          {(props) => (
            <input
              {...props}
              type="number"
              min={1}
              value={form.rateText}
              onChange={(e) => patchForm({ rateText: e.target.value })}
              className={`${CONTROL} w-32`}
            />
          )}
        </Field>
        <Field
          label={t("settings.network.proxy")}
          hint={t("settings.network.proxyHint")}
          errors={err("proxy")}
        >
          {(props) => (
            <input
              {...props}
              type="text"
              value={draft.proxy ?? ""}
              placeholder={t("settings.network.proxyPlaceholder")}
              onChange={(e) => patch({ proxy: e.target.value })}
              className={CONTROL}
            />
          )}
        </Field>
      </Section>

      <Section title={t("settings.sections.advanced")}>
        <Field
          label={t("settings.advanced.filenameTemplate")}
          hint={t("settings.advanced.filenameHint")}
          errors={err("filenameTemplate")}
        >
          {(props) => (
            <input
              {...props}
              type="text"
              value={draft.filenameTemplate}
              onChange={(e) => patch({ filenameTemplate: e.target.value })}
              className={CONTROL}
            />
          )}
        </Field>
        <Check
          label={t("settings.advanced.embedMetadata")}
          checked={draft.embedMetadata}
          onChange={(v) => patch({ embedMetadata: v })}
          errors={err("embedMetadata")}
        />
        <Check
          label={t("settings.advanced.embedThumbnail")}
          checked={draft.embedThumbnail}
          onChange={(v) => patch({ embedThumbnail: v })}
          errors={err("embedThumbnail")}
        />
        <Check
          label={t("settings.advanced.embedChapters")}
          checked={draft.embedChapters}
          onChange={(v) => patch({ embedChapters: v })}
          errors={err("embedChapters")}
        />
        <Check
          label={t("settings.ytdlp.autoUpdate")}
          checked={draft.autoUpdateYtdlp}
          onChange={(v) => patch({ autoUpdateYtdlp: v })}
          errors={err("autoUpdateYtdlp")}
        />
        <Field
          label={t("settings.ytdlp.channel")}
          hint={t("settings.ytdlp.channelHint")}
          errors={err("ytdlpChannel")}
        >
          {(props) => (
            <select
              {...props}
              value={draft.ytdlpChannel}
              onChange={(e) => patch({ ytdlpChannel: e.target.value as YtDlpChannel })}
              className={`${CONTROL} w-48`}
            >
              <option value="stable">{t("settings.ytdlp.stable")}</option>
              <option value="nightly">{t("settings.ytdlp.nightly")}</option>
            </select>
          )}
        </Field>
      </Section>

      <div className="flex items-center gap-2 pb-4">
        <Button type="submit" variant="primary" disabled={save.isPending}>
          {save.isPending ? t("settings.saving") : t("settings.save")}
        </Button>
        <Button onClick={discard} disabled={save.isPending}>
          {t("settings.discard")}
        </Button>
        <span role="status" className="text-sm text-success">
          {justSaved ? t("settings.saved") : null}
        </span>
      </div>
    </form>
  );
}
