import { type KeyboardEvent, type ReactNode, useEffect, useId, useRef, useState } from "react";
import { cn } from "@/lib/cn";

interface ModalProps {
  title: string;
  onClose: () => void;
  /** `false` while a request is pending: `Esc` does not close the dialog. */
  dismissible?: boolean;
  children: ReactNode;
  className?: string;
  /**
   * Fallback for the focus on close when the element that opened the dialog is gone (e.g. a
   * confirmed "Remove": the row disappears). Without a fallback the focus goes to `main`.
   */
  restoreFocusTo?: () => HTMLElement | null | undefined;
}

const FOCUSABLE =
  'a[href], button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), summary, [tabindex]:not([tabindex="-1"])';

function focusableIn(root: HTMLElement): HTMLElement[] {
  return Array.from(root.querySelectorAll<HTMLElement>(FOCUSABLE));
}

/**
 * Modal window built on `<dialog>`: focus stays inside (even where `showModal` does not
 * guarantee it), `Esc` closes it and on close the focus returns to the element that opened it.
 * It is mounted only while open: unmounting it closes it.
 */
export function Modal({
  title,
  onClose,
  dismissible = true,
  children,
  className,
  restoreFocusTo,
}: ModalProps) {
  const ref = useRef<HTMLDialogElement>(null);
  const titleId = useId();
  // Read on first render: at that point the focus is still on the originating element.
  const [opener] = useState<Element | null>(() => document.activeElement);
  const fallbackRef = useRef(restoreFocusTo);
  fallbackRef.current = restoreFocusTo;

  useEffect(() => {
    const dialog = ref.current;
    if (!dialog) return;
    if (!dialog.open) {
      if (typeof dialog.showModal === "function") dialog.showModal();
      else dialog.setAttribute("open", "");
    }
    const keepFocusInside = () => {
      const active = document.activeElement;
      // A button disabled while focused loses the focus (to `body`), and with it `Esc`.
      if (!dialog.contains(active) || active?.matches(":disabled")) {
        (focusableIn(dialog)[0] ?? dialog).focus();
      }
    };
    keepFocusInside();
    // The content can change while the dialog is open (e.g. "Analyzing…" -> qualities):
    // if the focused element is removed, the focus would fall on `body`, outside the dialog.
    const observer = new MutationObserver(keepFocusInside);
    observer.observe(dialog, {
      childList: true,
      subtree: true,
      attributes: true,
      attributeFilter: ["disabled"],
    });
    return () => {
      observer.disconnect();
      if (opener instanceof HTMLElement && opener.isConnected) {
        opener.focus();
        return;
      }
      const fallback = fallbackRef.current?.() ?? document.querySelector<HTMLElement>("main");
      if (fallback) {
        if (!fallback.hasAttribute("tabindex")) fallback.setAttribute("tabindex", "-1");
        fallback.focus();
      }
    };
  }, [opener]);

  const onKeyDown = (e: KeyboardEvent<HTMLDialogElement>) => {
    if (e.key === "Escape") {
      e.preventDefault();
      if (dismissible) onClose();
      return;
    }
    if (e.key !== "Tab") return;
    const items = focusableIn(e.currentTarget);
    const first = items[0];
    const last = items[items.length - 1];
    if (!first || !last) {
      e.preventDefault();
      return;
    }
    const active = document.activeElement;
    if (e.shiftKey && (active === first || active === e.currentTarget)) {
      e.preventDefault();
      last.focus();
    } else if (!e.shiftKey && active === last) {
      e.preventDefault();
      first.focus();
    }
  };

  return (
    <dialog
      ref={ref}
      aria-labelledby={titleId}
      onCancel={(e) => {
        if (!dismissible) e.preventDefault();
      }}
      onClose={(e) => {
        // The browser can close a dialog even after a cancelled `Esc`: it is reopened.
        if (dismissible) onClose();
        else if (typeof e.currentTarget.showModal === "function") e.currentTarget.showModal();
        else e.currentTarget.setAttribute("open", "");
      }}
      onKeyDown={onKeyDown}
      className={cn(
        "m-auto w-[min(40rem,92vw)] rounded-card border border-line-strong bg-surface p-5 text-fg shadow-xl backdrop:bg-black/50",
        className,
      )}
    >
      <h2 id={titleId} className="mb-3 text-lg font-semibold">
        {title}
      </h2>
      {children}
    </dialog>
  );
}
