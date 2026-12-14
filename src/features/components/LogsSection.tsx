import { Button } from "@/components/ui/Button";
import { ErrorMessage } from "@/components/ui/ErrorMessage";
import { useTranslation } from "@/i18n";
import { toUserError } from "../downloads/commandError";
import { Section } from "../settings/fields";
import { useOpenLogsFolder } from "./api";

/** "Logs" section: opens the logs folder in File Explorer. */
export function LogsSection() {
  const { t } = useTranslation();
  const open = useOpenLogsFolder();
  const error = open.error ? toUserError(open.error) : null;
  return (
    <Section title={t("components.logsTitle")}>
      <div>
        <Button onClick={() => open.mutate()} disabled={open.isPending}>
          {t("components.openLogs")}
        </Button>
      </div>
      {error ? <ErrorMessage message={error.message} detail={error.detail} /> : null}
    </Section>
  );
}
