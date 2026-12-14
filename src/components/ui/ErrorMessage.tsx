import { useTranslation } from "@/i18n";
import { cn } from "@/lib/cn";

interface ErrorMessageProps {
  message: string;
  detail?: string | null;
  className?: string;
  /** `false` in list rows: no `role="alert"`, so N errors are not announced at once. */
  live?: boolean;
}

/** User-facing error: plain message, technical detail in an expandable element. */
export function ErrorMessage({ message, detail, className, live = true }: ErrorMessageProps) {
  const { t } = useTranslation();
  return (
    <div
      role={live ? "alert" : undefined}
      className={cn(
        "rounded-ctl border border-danger-line bg-danger-bg p-3 text-sm text-danger",
        className,
      )}
    >
      <p>{message}</p>
      {detail ? (
        <details className="mt-1">
          <summary className="cursor-pointer text-xs">{t("common.details")}</summary>
          <pre className="mt-1 max-h-40 overflow-auto whitespace-pre-wrap text-xs">{detail}</pre>
        </details>
      ) : null}
    </div>
  );
}
