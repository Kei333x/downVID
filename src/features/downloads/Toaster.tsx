import { useEffect, useLayoutEffect, useRef, useState } from "react";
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
  const [hovered, setHovered] = useState(false);
  const [focused, setFocused] = useState(false);
  const paused = hovered || focused;

  const id = toast?.id;
  const kind = toast?.kind;

  // An action removes the focused button without any blur event: the pause is lifted here and the
  // focus goes back to where it was before entering the notice.
  const hadFocus = useRef(false);
  const returnTo = useRef<Element | null>(null);
  useLayoutEffect(() => {
    if (id === undefined) setHovered(false);
    const active = document.activeElement;
    if (!hadFocus.current || (active !== null && active !== document.body)) return;
    hadFocus.current = false;
    setFocused(false);
    const previous = returnTo.current;
    const target =
      previous instanceof HTMLElement && previous.isConnected && previous !== document.body
        ? previous
        : document.querySelector<HTMLElement>("main h1");
    target?.focus();
  }, [id]);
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
      onMouseEnter={() => setHovered(true)}
      onMouseLeave={() => setHovered(false)}
      onFocus={(e) => {
        if (!e.currentTarget.contains(e.relatedTarget)) returnTo.current = e.relatedTarget;
        hadFocus.current = true;
        setFocused(true);
      }}
      onBlur={(e) => {
        // React delivers no blur for a button it removes itself: that is left to the effect above.
        if (e.currentTarget.contains(e.relatedTarget)) return;
        hadFocus.current = false;
        setFocused(false);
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
