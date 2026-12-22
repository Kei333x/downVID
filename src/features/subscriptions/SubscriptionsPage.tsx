import { useEffect, useRef, useState } from "react";
import type { Subscription_Serialize } from "@/bindings";
import { Button } from "@/components/ui/Button";
import { ErrorMessage } from "@/components/ui/ErrorMessage";
import { Modal } from "@/components/ui/Modal";
import { useTranslation } from "@/i18n";
import { toUserError } from "../downloads/commandError";
import {
  useCheckSubscriptionNow,
  useRemoveSubscription,
  useSubscriptions,
  useUpdateSubscription,
} from "./api";
import { formatInterval, formatQuality, formatRelative } from "./format";
import { SubscriptionDialog } from "./SubscriptionDialog";
import { useChecking } from "./store";

interface SubscriptionsPageProps {
  onBack: () => void;
}

type Dialog = { kind: "add" } | { kind: "edit"; sub: Subscription_Serialize };

export function SubscriptionsPage({ onBack }: SubscriptionsPageProps) {
  const { t } = useTranslation();
  const list = useSubscriptions();
  const update = useUpdateSubscription();
  const check = useCheckSubscriptionNow();
  const checkingIds = useChecking((s) => s.ids);
  const remove = useRemoveSubscription();
  const [dialog, setDialog] = useState<Dialog | null>(null);
  const [toRemove, setToRemove] = useState<Subscription_Serialize | null>(null);

  const actionError = update.error ?? check.error ?? remove.error;
  const notice = actionError ? toUserError(actionError) : null;
  const subs = list.data ?? [];

  // If the removed subscription had the focus (the button disappears with the row), the focus moves to
  // the page title instead of falling on <body>.
  const headingRef = useRef<HTMLHeadingElement>(null);
  const previousCount = useRef(subs.length);
  useEffect(() => {
    const active = document.activeElement;
    if (
      subs.length < previousCount.current &&
      (active === null || active === document.body) &&
      !document.querySelector("dialog[open]")
    ) {
      headingRef.current?.focus();
    }
    previousCount.current = subs.length;
  }, [subs.length]);

  return (
    <main className="mx-auto flex h-screen max-w-3xl flex-col gap-4 overflow-auto p-4">
      <header className="flex items-center gap-3 border-b border-line pb-4">
        <Button onClick={onBack}>{t("settings.back")}</Button>
        <h1 ref={headingRef} tabIndex={-1} className="flex-1 text-xl font-bold text-fg">
          {t("subscriptions.title")}
        </h1>
        <Button variant="primary" onClick={() => setDialog({ kind: "add" })}>
          {t("subscriptions.add")}
        </Button>
      </header>

      {list.isError ? <ErrorMessage message={t("subscriptions.loadError")} /> : null}
      {notice ? <ErrorMessage message={notice.message} detail={notice.detail} /> : null}

      {list.data && subs.length === 0 ? (
        <div className="p-6 text-center text-muted">
          <p className="font-medium">{t("subscriptions.emptyTitle")}</p>
          <p className="text-sm">{t("subscriptions.emptyHint")}</p>
        </div>
      ) : null}

      <ul aria-label={t("subscriptions.listLabel")} className="flex flex-col gap-2">
        {subs.map((sub) => (
          <li
            key={sub.id}
            className="flex flex-col gap-2 rounded-card border border-line bg-surface p-3"
          >
            <SubscriptionItem
              sub={sub}
              checking={checkingIds.has(sub.id)}
              checkBusy={checkingIds.size > 0}
              toggling={update.isPending}
              onToggle={() => {
                update.reset();
                update.mutate({ ...sub, enabled: !sub.enabled });
              }}
              onCheck={() => {
                check.reset();
                check.mutate(sub.id);
              }}
              onEdit={() => setDialog({ kind: "edit", sub })}
              onRemove={() => setToRemove(sub)}
            />
          </li>
        ))}
      </ul>

      {dialog ? (
        <SubscriptionDialog
          subscription={dialog.kind === "edit" ? dialog.sub : undefined}
          onClose={() => setDialog(null)}
        />
      ) : null}

      {toRemove ? (
        <Modal title={t("subscriptions.removeTitle")} onClose={() => setToRemove(null)}>
          <p className="mb-4 text-sm">
            {t("subscriptions.removeText", { name: toRemove.title ?? toRemove.url })}
          </p>
          <div className="flex justify-end gap-2">
            <Button onClick={() => setToRemove(null)}>{t("common.cancel")}</Button>
            <Button
              variant="danger"
              onClick={() => {
                remove.reset();
                remove.mutate(toRemove.id);
                setToRemove(null);
              }}
            >
              {t("common.remove")}
            </Button>
          </div>
        </Modal>
      ) : null}
    </main>
  );
}

interface SubscriptionItemProps {
  sub: Subscription_Serialize;
  checking: boolean;
  /** A check is running (on this or another row): "Check now" stays disabled. */
  checkBusy: boolean;
  /** An on/off change is being saved: the switches ignore clicks. */
  toggling: boolean;
  onToggle: () => void;
  onCheck: () => void;
  onEdit: () => void;
  onRemove: () => void;
}

function SubscriptionItem({
  sub,
  checking,
  checkBusy,
  toggling,
  onToggle,
  onCheck,
  onEdit,
  onRemove,
}: SubscriptionItemProps) {
  const { t } = useTranslation();
  const name = sub.title ?? sub.url;
  const checkLabel = checking ? t("subscriptions.checking") : t("subscriptions.checkNow");
  return (
    <>
      <div className="flex items-start gap-3">
        <div className="min-w-0 flex-1">
          <h2 className="truncate text-base font-semibold" title={sub.url}>
            {name}
          </h2>
          <p className="text-sm text-muted">
            {formatQuality(sub.request)} · {formatInterval(sub.checkEveryM)} ·{" "}
            {t("subscriptions.queuedTotal", { count: sub.queuedTotal })}
          </p>
          <p className="text-sm text-muted">
            {sub.lastCheckAt === null
              ? t("subscriptions.neverChecked")
              : t("subscriptions.lastCheck", { when: formatRelative(sub.lastCheckAt, Date.now()) })}
          </p>
        </div>
        <label className="flex shrink-0 items-center gap-2 text-sm">
          <input
            type="checkbox"
            role="switch"
            checked={sub.enabled}
            aria-label={t("subscriptions.enabledLabel", { name })}
            // `aria-disabled` and not `disabled`, which would take the focus away.
            aria-disabled={toggling}
            onChange={() => {
              if (!toggling) onToggle();
            }}
          />
          {sub.enabled ? t("subscriptions.enabled") : t("subscriptions.disabled")}
        </label>
      </div>
      {sub.lastError ? (
        <ErrorMessage message={sub.lastError.message} detail={sub.lastError.detail} live={false} />
      ) : null}
      <div className="flex gap-2">
        {/* The row being checked keeps the focus: it is only marked as unavailable. */}
        <Button
          aria-label={`${checkLabel}: ${name}`}
          aria-disabled={checking || undefined}
          disabled={checkBusy && !checking}
          className="aria-disabled:cursor-not-allowed aria-disabled:opacity-50"
          onClick={() => {
            if (!checkBusy) onCheck();
          }}
        >
          {checkLabel}
        </Button>
        <Button aria-label={`${t("subscriptions.edit")}: ${name}`} onClick={onEdit}>
          {t("subscriptions.edit")}
        </Button>
        <Button variant="ghost" aria-label={`${t("common.remove")}: ${name}`} onClick={onRemove}>
          {t("common.remove")}
        </Button>
      </div>
    </>
  );
}
