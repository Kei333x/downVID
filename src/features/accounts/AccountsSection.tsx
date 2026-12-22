import { type FormEvent, useEffect, useRef, useState } from "react";
import { Button } from "@/components/ui/Button";
import { ErrorMessage } from "@/components/ui/ErrorMessage";
import { i18n, useTranslation } from "@/i18n";
import { toUserError } from "../downloads/commandError";
import { CONTROL, Section } from "../settings/fields";
import {
  isNoLoginWindow,
  useAccounts,
  useCancelLogin,
  useOpenLogin,
  useRemoveAccount,
  useSaveLogin,
} from "./api";
import { domainOfUrl, formatSavedAt, normalizeSite } from "./domain";
import { useLoginRequest, useLoginWindow } from "./store";

const SHORTCUTS = [
  { label: "YouTube", site: "youtube.com" },
  { label: "Vimeo", site: "vimeo.com" },
  { label: "Instagram", site: "instagram.com" },
  { label: "X", site: "x.com" },
  { label: "Facebook", site: "facebook.com" },
  { label: "TikTok", site: "tiktok.com" },
  { label: "Twitch", site: "twitch.tv" },
];

/** "Accounts" section: saved sign-ins, adding an account and confirming the sign-in. */
export function AccountsSection() {
  const { t } = useTranslation();
  const accounts = useAccounts();
  const open = useOpenLogin();
  const save = useSaveLogin();
  const cancel = useCancelLogin();
  const remove = useRemoveAccount();
  const requested = useLoginRequest((s) => s.site);
  const clearRequest = useLoginRequest((s) => s.clear);

  const [site, setSite] = useState("");
  const [siteError, setSiteError] = useState(false);
  const pendingDomain = useLoginWindow((s) => s.pendingDomain);
  const [savedDomain, setSavedDomain] = useState<string | null>(null);
  const [confirming, setConfirming] = useState<string | null>(null);
  const [closed, setClosed] = useState(false);

  const startLogin = (value: string) => {
    const url = normalizeSite(value);
    if (url === null) {
      setSiteError(true);
      return;
    }
    setSiteError(false);
    setSavedDomain(null);
    setClosed(false);
    save.reset();
    open.mutate({ url, domain: domainOfUrl(url) ?? url });
  };
  const startRef = useRef(startLogin);
  startRef.current = startLogin;

  // Requested from the Downloads list: fills in the site and opens the sign-in window right away.
  useEffect(() => {
    if (requested === null) return;
    setSite(requested);
    clearRequest();
    startRef.current(requested);
  }, [requested, clearRequest]);

  // The focused button is replaced when asking for confirmation and again afterwards: the focus
  // goes to the confirmation, then back to the row or, if the account is gone, to the add field.
  const siteRef = useRef<HTMLInputElement>(null);
  const confirmRef = useRef<HTMLButtonElement>(null);
  const removeRefs = useRef(new Map<string, HTMLButtonElement>());
  const askedFor = useRef<string | null>(null);
  useEffect(() => {
    if (confirming !== null) {
      askedFor.current = confirming;
      confirmRef.current?.focus();
    } else if (askedFor.current !== null) {
      const button = removeRefs.current.get(askedFor.current);
      askedFor.current = null;
      (button ?? siteRef.current)?.focus();
    }
  }, [confirming]);

  const submit = (e: FormEvent) => {
    e.preventDefault();
    startLogin(site);
  };

  const confirm = () =>
    save.mutate(undefined, {
      onSuccess: (account) => {
        setSavedDomain(account.domain);
        setSite("");
      },
      onError: (error) => {
        // Window closed manually: nothing left to confirm, go back to the start.
        if (isNoLoginWindow(error)) {
          setClosed(true);
          save.reset();
        }
      },
    });

  const abort = () =>
    cancel.mutate(undefined, {
      onSuccess: () => save.reset(),
    });

  const errors = [open.error, cancel.error, remove.error, accounts.error]
    .filter((e): e is Error => e instanceof Error)
    .map((e) => toUserError(e));
  const saveError = save.error ? toUserError(save.error) : null;
  const busy = save.isPending || cancel.isPending;
  const now = Date.now();

  return (
    <Section title={t("accounts.title")}>
      <p className="text-sm text-muted">{t("accounts.intro")}</p>

      {accounts.data && accounts.data.length === 0 ? (
        <p className="text-sm">{t("accounts.empty")}</p>
      ) : null}
      {accounts.data && accounts.data.length > 0 ? (
        <ul aria-label={t("accounts.listLabel")} className="flex flex-col gap-2">
          {accounts.data.map((a) => (
            <li
              key={a.domain}
              className="flex items-center gap-3 rounded-ctl border border-line bg-surface px-3 py-2"
            >
              <div className="min-w-0 flex-1">
                <p className="truncate text-sm font-medium">{a.domain}</p>
                <p className="text-xs text-muted">
                  {t("accounts.cookies", { count: a.cookieCount })} ·{" "}
                  {t("accounts.saved", { when: formatSavedAt(a.savedAt, now, i18n.language) })}
                </p>
              </div>
              {confirming === a.domain ? (
                <>
                  <span className="text-sm">
                    {t("accounts.confirmRemove", { domain: a.domain })}
                  </span>
                  <Button
                    ref={confirmRef}
                    variant="danger"
                    disabled={remove.isPending}
                    // Resolves after the list has been read again: the row is already gone.
                    onClick={() =>
                      remove.mutate(a.domain, { onSettled: () => setConfirming(null) })
                    }
                  >
                    {t("accounts.confirmYes")}
                  </Button>
                  <Button onClick={() => setConfirming(null)}>{t("common.cancel")}</Button>
                </>
              ) : (
                <Button
                  ref={(node) => {
                    if (node) removeRefs.current.set(a.domain, node);
                    return () => {
                      removeRefs.current.delete(a.domain);
                    };
                  }}
                  aria-label={t("accounts.removeLabel", { domain: a.domain })}
                  onClick={() => setConfirming(a.domain)}
                >
                  {t("accounts.remove")}
                </Button>
              )}
            </li>
          ))}
        </ul>
      ) : null}

      {errors.map((e) => (
        <ErrorMessage key={e.message} message={e.message} detail={e.detail} />
      ))}
      <div role="status" className="flex flex-col gap-1">
        {closed ? <p className="text-sm">{t("accounts.closed")}</p> : null}
        {savedDomain ? (
          <p className="text-sm text-success">{t("accounts.savedFor", { domain: savedDomain })}</p>
        ) : null}
      </div>

      {pendingDomain !== null ? (
        <div
          role="group"
          aria-label={t("accounts.waitingTitle")}
          className="flex flex-col gap-2 rounded-ctl border border-line-strong bg-selected p-3 text-sm"
        >
          <p>{t("accounts.waiting", { domain: pendingDomain })}</p>
          {saveError ? (
            <ErrorMessage message={saveError.message} detail={saveError.detail} />
          ) : null}
          <div className="flex items-center gap-2">
            <Button variant="primary" onClick={confirm} disabled={busy}>
              {t("accounts.done")}
            </Button>
            <Button onClick={abort} disabled={busy}>
              {t("common.cancel")}
            </Button>
            {save.isPending ? (
              <span role="status" className="text-xs">
                {t("accounts.saving")}
              </span>
            ) : null}
          </div>
        </div>
      ) : (
        <form onSubmit={submit} className="flex flex-col gap-2" noValidate>
          <label htmlFor="accounts-site" className="text-sm font-medium">
            {t("accounts.addTitle")}
          </label>
          <div className="flex gap-2">
            <input
              ref={siteRef}
              id="accounts-site"
              type="text"
              value={site}
              placeholder={t("accounts.sitePlaceholder")}
              aria-invalid={siteError}
              aria-describedby={siteError ? "accounts-site-error" : undefined}
              onChange={(e) => {
                setSite(e.target.value);
                setSiteError(false);
              }}
              className={`${CONTROL} min-w-0 flex-1`}
            />
            <Button type="submit" variant="primary" disabled={open.isPending}>
              {t("accounts.add")}
            </Button>
          </div>
          {siteError ? (
            <p id="accounts-site-error" role="alert" className="text-xs text-danger">
              {t("accounts.siteInvalid")}
            </p>
          ) : null}
          <div className="flex flex-wrap gap-2">
            {SHORTCUTS.map((s) => (
              <Button key={s.site} onClick={() => setSite(s.site)}>
                {s.label}
              </Button>
            ))}
          </div>
        </form>
      )}
    </Section>
  );
}
