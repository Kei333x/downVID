import { useEffect, useState } from "react";
import { Button } from "@/components/ui/Button";
import { useTranslation } from "@/i18n";
import { useSmartEnqueue } from "./api";
import { type Toast, useToast } from "./store";

/** How long before notices disappear. */
export const CLIPBOARD_TOAST_MS = 15_000;
export const INFO_TOAST_MS = 5_000;

interface ToasterProps {
  /** "Analyze" on a copied link: opens the analysis dialog. */
  onAnalyze: (url: string) => void;
}

/** Non-modal notice at the bottom: a copied link (Download / Analyze / Ignore) or an information message. */
export function Toaster({ onAnalyze }: ToasterProps) {
  const toast = useToast((s) => s.toast);
  const dismiss = useToast((s) => s.dismiss);

  // The timer is suspended while the pointer or focus is on the notice (WCAG 2.2.1): on resume
  // it restarts from zero, so someone reading or about to press an action does not see it vanish.
  const [paused, setPaused] = useState(false);

  const id = toast?.id;
  const kind = toast?.kind;
  useEffect(() => {
    if (id === undefined || paused) return;
    const timer = setTimeout(
      () => dismiss(id),
      kind === "clipboard" ? CLIPBOARD_TOAST_MS : INFO_TOAST_MS,
    );
    return () => clearTimeout(timer);
  }, [id, kind, paused, dismiss]);

  // The live region always stays in the DOM: screen readers already know it at the first notice.
  return (
    <div
      role="status"
      aria-live="polite"
      aria-atomic="true"
      onMouseEnter={() => setPaused(true)}
      onMouseLeave={() => setPaused(false)}
      onFocus={() => setPaused(true)}
      onBlur={(e) => {
        if (!e.currentTarget.contains(e.relatedTarget)) setPaused(false);
      }}
    >
      {toast ? <ToastCard toast={toast} onAnalyze={onAnalyze} /> : null}
    </div>
  );
}

function ToastCard({ toast, onAnalyze }: { toast: Toast } & ToasterProps) {
  const { t } = useTranslation();
  const dismiss = useToast((s) => s.dismiss);
  const smartEnqueue = useSmartEnqueue();

  return (
    <div className="fixed inset-x-0 bottom-4 z-50 mx-auto flex w-[min(40rem,92vw)] items-center gap-3 rounded-card border border-line-strong bg-surface p-3 text-sm shadow-lg">
      {toast.kind === "clipboard" ? (
        <>
          <span className="min-w-0 flex-1 truncate" title={toast.url}>
            {t("clipboard.copied", { url: toast.url })}
          </span>
          <Button
            variant="primary"
            onClick={() => {
              smartEnqueue.mutate(toast.url);
              dismiss(toast.id);
            }}
          >
            {t("clipboard.download")}
          </Button>
          <Button
            onClick={() => {
              onAnalyze(toast.url);
              dismiss(toast.id);
            }}
          >
            {t("clipboard.analyze")}
          </Button>
          <Button variant="ghost" onClick={() => dismiss(toast.id)}>
            {t("clipboard.ignore")}
          </Button>
        </>
      ) : (
        <>
          <span className="flex-1">{toast.message}</span>
          <Button variant="ghost" onClick={() => dismiss(toast.id)}>
            {t("common.close")}
          </Button>
        </>
      )}
    </div>
  );
}
