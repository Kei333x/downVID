import { type FormEvent, useState } from "react";
import type { Subscription_Serialize, SubtitleMode } from "@/bindings";
import { Button } from "@/components/ui/Button";
import { ErrorMessage } from "@/components/ui/ErrorMessage";
import { Modal } from "@/components/ui/Modal";
import { useTranslation } from "@/i18n";
import { toUserError } from "../downloads/commandError";
import { usePickFolder } from "../settings/api";
import { Check, CONTROL, Field } from "../settings/fields";
import {
  asVideo,
  audioPresetOf,
  audioRequest,
  kindOf,
  SMART_AUDIO,
  SMART_HEIGHTS,
  SMART_VIDEO_CONTAINERS,
  type SmartKind,
} from "../settings/smartQuality";
import { useAddSubscription, useUpdateSubscription } from "./api";
import { formatInterval, INTERVALS_M } from "./format";
import {
  emptyForm,
  fromSubscription,
  MAX_DOWNLOAD_LATEST,
  parseDownloadLatest,
  type SubscriptionForm,
  toNewSubscription,
  toUpdatedSubscription,
} from "./formState";

interface SubscriptionDialogProps {
  /** Absent = new subscription. */
  subscription?: Subscription_Serialize;
  onClose: () => void;
}

/** Form for adding and editing a subscription. */
export function SubscriptionDialog({ subscription, onClose }: SubscriptionDialogProps) {
  const { t } = useTranslation();
  const editing = subscription !== undefined;
  const add = useAddSubscription();
  const update = useUpdateSubscription();
  const pick = usePickFolder();
  const [form, setForm] = useState<SubscriptionForm>(() =>
    subscription ? fromSubscription(subscription) : emptyForm(),
  );
  const [invalid, setInvalid] = useState(false);

  const patch = (changes: Partial<SubscriptionForm>) => {
    setInvalid(false);
    setForm((f) => ({ ...f, ...changes }));
  };

  const saving = add.isPending || update.isPending;
  const failure = add.error ?? update.error ?? pick.error;
  const failureMessage = failure ? toUserError(failure) : null;

  const kind = kindOf(form.request);
  const video = asVideo(form.request);
  const setKind = (next: SmartKind) =>
    patch({ request: next === "video" ? video : audioRequest(audioPresetOf(form.request)) });

  const submit = (e: FormEvent) => {
    e.preventDefault();
    if (saving) return;
    if (subscription) {
      update.mutate(toUpdatedSubscription(subscription, form), { onSuccess: onClose });
      return;
    }
    const created = toNewSubscription(form);
    if (created === null) {
      setInvalid(true);
      return;
    }
    add.mutate(created, { onSuccess: onClose });
  };

  const browse = () =>
    pick.mutate(undefined, {
      onSuccess: (folder) => {
        if (folder !== null) patch({ outputDir: folder });
      },
    });

  const urlMissing = invalid && form.url.trim() === "";
  const latestInvalid = !editing && parseDownloadLatest(form.downloadLatest) === null;
  const field = (name: "url" | "downloadLatest", message: string, show: boolean) =>
    show ? [{ field: name, message }] : [];

  return (
    <Modal
      title={editing ? t("subscriptions.editTitle") : t("subscriptions.addTitle")}
      onClose={onClose}
      // While saving, closing would hide a failure.
      dismissible={!saving}
    >
      <form onSubmit={submit} className="flex flex-col gap-3" noValidate>
        {failureMessage ? (
          <ErrorMessage message={failureMessage.message} detail={failureMessage.detail} />
        ) : null}

        {editing ? null : (
          <Field
            label={t("subscriptions.form.url")}
            errors={field("url", t("subscriptions.form.urlRequired"), urlMissing)}
          >
            {(props) => (
              <input
                {...props}
                type="text"
                value={form.url}
                placeholder="https://www.youtube.com/@channel"
                onChange={(e) => patch({ url: e.target.value })}
                className={CONTROL}
              />
            )}
          </Field>
        )}

        <div className="flex flex-wrap gap-4">
          <Field label={t("settings.quality.kind")} errors={[]}>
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
                        request: {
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
                        request: { ...video, container: e.target.value as typeof video.container },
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
                  value={audioPresetOf(form.request).id}
                  onChange={(e) => {
                    const preset = SMART_AUDIO.find((p) => p.id === e.target.value);
                    if (preset) patch({ request: audioRequest(preset) });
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

        <Field label={t("settings.quality.subtitleLanguages")} errors={[]}>
          {(props) => (
            <input
              {...props}
              type="text"
              value={form.subtitleLanguages}
              placeholder="it, en"
              onChange={(e) => patch({ subtitleLanguages: e.target.value })}
              className={`${CONTROL} w-64`}
            />
          )}
        </Field>
        <Check
          label={t("settings.quality.subtitleAutomatic")}
          checked={form.subtitleAutomatic}
          onChange={(v) => patch({ subtitleAutomatic: v })}
        />
        <Field label={t("settings.quality.subtitleMode")} errors={[]}>
          {(props) => (
            <select
              {...props}
              value={form.subtitleMode}
              onChange={(e) => patch({ subtitleMode: e.target.value as SubtitleMode })}
              className={`${CONTROL} w-48`}
            >
              <option value="file">{t("settings.quality.subtitleFile")}</option>
              <option value="embed" disabled={kind === "audio"}>
                {t("settings.quality.subtitleEmbed")}
              </option>
            </select>
          )}
        </Field>

        <Field label={t("settings.general.outputDir")} errors={[]}>
          {(props) => (
            <div className="flex gap-2">
              <input
                {...props}
                type="text"
                value={form.outputDir}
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

        <Field label={t("subscriptions.form.interval")} errors={[]}>
          {(props) => (
            <select
              {...props}
              value={form.checkEveryM}
              onChange={(e) => patch({ checkEveryM: Number(e.target.value) })}
              className={`${CONTROL} w-48`}
            >
              {INTERVALS_M.map((m) => (
                <option key={m} value={m}>
                  {formatInterval(m)}
                </option>
              ))}
              {INTERVALS_M.some((m) => m === form.checkEveryM) ? null : (
                <option value={form.checkEveryM}>{formatInterval(form.checkEveryM)}</option>
              )}
            </select>
          )}
        </Field>

        {editing ? null : (
          <Field
            label={t("subscriptions.form.downloadLatest", { max: MAX_DOWNLOAD_LATEST })}
            errors={field(
              "downloadLatest",
              t("subscriptions.form.downloadLatestInvalid", { max: MAX_DOWNLOAD_LATEST }),
              latestInvalid,
            )}
          >
            {(props) => (
              <input
                {...props}
                type="number"
                min={0}
                max={MAX_DOWNLOAD_LATEST}
                value={form.downloadLatest}
                onChange={(e) => patch({ downloadLatest: e.target.value })}
                className={`${CONTROL} w-24`}
              />
            )}
          </Field>
        )}

        <Check
          label={t("subscriptions.form.skipShorts")}
          checked={form.skipShorts}
          onChange={(v) => patch({ skipShorts: v })}
        />
        <Check
          label={t("subscriptions.form.skipLive")}
          checked={form.skipLive}
          onChange={(v) => patch({ skipLive: v })}
        />

        <div className="flex items-center justify-end gap-2">
          <span role="status" className="mr-auto text-sm text-muted">
            {add.isPending ? t("subscriptions.form.firstCheck") : null}
          </span>
          <Button onClick={onClose} disabled={saving}>
            {t("common.cancel")}
          </Button>
          <Button type="submit" variant="primary" disabled={saving || latestInvalid}>
            {add.isPending
              ? t("subscriptions.form.adding")
              : editing
                ? t("settings.save")
                : t("subscriptions.form.add")}
          </Button>
        </div>
      </form>
    </Modal>
  );
}
