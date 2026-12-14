import { Button } from "@/components/ui/Button";
import { ErrorMessage } from "@/components/ui/ErrorMessage";
import { useTranslation } from "@/i18n";
import { toUserError } from "../downloads/commandError";
import { Section } from "../settings/fields";
import { useSidecars, useUpdateYtdlp } from "./api";

/** "Components" section: versions of the bundled programs and yt-dlp update. */
export function ComponentsSection() {
  const { t } = useTranslation();
  const sidecars = useSidecars();
  const update = useUpdateYtdlp();
  const updateError = update.error ? toUserError(update.error) : null;
  const report = update.data;
  const unknown = "?";

  return (
    <Section title={t("components.title")}>
      {sidecars.isError ? <ErrorMessage message={t("components.loadError")} /> : null}
      {sidecars.data ? (
        <table className="w-full text-left text-sm">
          <caption className="sr-only">{t("components.tableLabel")}</caption>
          <thead>
            <tr className="text-xs text-muted">
              <th scope="col" className="py-1 pr-3 font-medium">
                {t("components.name")}
              </th>
              <th scope="col" className="py-1 font-medium">
                {t("components.version")}
              </th>
            </tr>
          </thead>
          <tbody>
            {sidecars.data.map((s) => (
              <tr key={s.name} className="border-t border-line">
                <th scope="row" className="py-1.5 pr-3 text-left align-top font-medium">
                  {s.name}
                </th>
                <td className="py-1.5">
                  <span>{s.version ?? t("components.notFound")}</span>
                  {s.updated ? (
                    <span className="ml-2 rounded bg-success-bg px-1.5 py-0.5 text-xs text-success">
                      {t("components.updatedBadge")}
                    </span>
                  ) : null}
                  {s.path ? (
                    <p className="select-text break-all text-xs text-muted">{s.path}</p>
                  ) : null}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      ) : null}

      <div className="flex flex-wrap items-center gap-3">
        <Button onClick={() => update.mutate()} disabled={update.isPending}>
          {update.isPending ? t("components.updating") : t("components.updateYtdlp")}
        </Button>
        <div role="status" aria-live="polite" className="text-sm">
          {report ? (
            <>
              <p>
                {report.updated
                  ? t("components.updatedFromTo", {
                      from: report.from ?? unknown,
                      to: report.to ?? unknown,
                    })
                  : t("components.upToDate", { version: report.to ?? report.from ?? unknown })}
              </p>
              {report.restartNeeded ? <p>{t("components.restartNeeded")}</p> : null}
            </>
          ) : null}
        </div>
      </div>
      {updateError ? (
        <ErrorMessage message={updateError.message} detail={updateError.detail} />
      ) : null}
    </Section>
  );
}
