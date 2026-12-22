import { type ReactNode, useEffect, useRef, useState } from "react";
import { Button } from "@/components/ui/Button";
import { ErrorMessage } from "@/components/ui/ErrorMessage";
import { Modal } from "@/components/ui/Modal";
import { useTranslation } from "@/i18n";
import { isNoLoginWindow, useCancelLogin, useOpenLogin, useSaveLogin } from "../accounts/api";
import { loginSiteFor, needsLogin, normalizeSite } from "../accounts/domain";
import { useLoginWindow } from "../accounts/store";
import { toUserError } from "../downloads/commandError";
import { PlaylistChoices } from "../playlist/PlaylistChoices";
import { useAnalysis } from "./api";
import { MediaChoices } from "./MediaChoices";

interface AnalyzeDialogProps {
  url: string;
  onClose: () => void;
}

/** After this time the analysis is probably searching the page for the video (unsupported site). */
const SLOW_ANALYSIS_MS = 10_000;

/** Explains a long analysis: the backend opens the page and starts the player to find the video. */
function SlowAnalysisHint() {
  const { t } = useTranslation();
  const [slow, setSlow] = useState(false);
  useEffect(() => {
    const timer = window.setTimeout(() => setSlow(true), SLOW_ANALYSIS_MS);
    return () => window.clearTimeout(timer);
  }, []);
  return slow ? <p className="text-sm text-muted">{t("analyze.searchingPage")}</p> : null;
}

export function AnalyzeDialog({ url, onClose }: AnalyzeDialogProps) {
  const { t } = useTranslation();
  const analysis = useAnalysis(url);
  const openLogin = useOpenLogin();
  const saveLogin = useSaveLogin();
  const cancelLogin = useCancelLogin();
  const pendingDomain = useLoginWindow((s) => s.pendingDomain);
  // A sign-in started in Settings is confirmed there: only the one started here is shown.
  const waitingDomain = openLogin.isSuccess ? pendingDomain : null;
  const closed = useRef(false);
  const [loginClosed, setLoginClosed] = useState(false);

  const close = () => {
    // Also covers a window still opening: it is cancelled as soon as it has opened.
    closed.current = true;
    // A sign-in window left open would be orphaned.
    if (waitingDomain !== null) cancelLogin.mutate();
    onClose();
  };
  const busy = openLogin.isPending || saveLogin.isPending || cancelLogin.isPending;

  const startLogin = (domain: string) => {
    const siteUrl = normalizeSite(domain);
    if (siteUrl === null) return;
    saveLogin.reset();
    cancelLogin.reset();
    setLoginClosed(false);
    openLogin.mutate({ url: siteUrl, domain, abandoned: () => closed.current });
  };
  const confirmLogin = () =>
    saveLogin.mutate(undefined, {
      onSuccess: () => {
        openLogin.reset();
        void analysis.refetch();
      },
      onError: (error) => {
        // Window closed manually: nothing left to confirm, go back to the analysis error.
        if (isNoLoginWindow(error)) {
          setLoginClosed(true);
          saveLogin.reset();
        }
      },
    });
  const abortLogin = () =>
    cancelLogin.mutate(undefined, {
      onSuccess: () => saveLogin.reset(),
    });

  let body: ReactNode;
  if (waitingDomain !== null) {
    const failure = saveLogin.error ?? cancelLogin.error;
    const message = failure ? toUserError(failure) : null;
    body = (
      <div className="flex flex-col gap-3">
        <p role="status" className="text-sm">
          {t("accounts.waiting", { domain: waitingDomain })}
        </p>
        {message ? <ErrorMessage message={message.message} detail={message.detail} /> : null}
        <div className="flex items-center justify-end gap-2">
          {saveLogin.isPending ? (
            <span role="status" className="text-xs">
              {t("accounts.saving")}
            </span>
          ) : null}
          <Button onClick={abortLogin} disabled={busy}>
            {t("common.cancel")}
          </Button>
          <Button variant="primary" onClick={confirmLogin} disabled={busy}>
            {t("accounts.done")}
          </Button>
        </div>
      </div>
    );
  } else if (analysis.isPending || analysis.isFetching) {
    body = (
      <div className="flex flex-col gap-3">
        <p role="status" className="text-sm">
          {t("analyze.inProgress")}
        </p>
        <SlowAnalysisHint />
        <div className="flex justify-end">
          <Button onClick={close}>{t("common.cancel")}</Button>
        </div>
      </div>
    );
  } else if (analysis.isError) {
    const error = toUserError(analysis.error);
    const loginDomain = needsLogin(error.code) ? loginSiteFor(null, url) : null;
    const loginError = openLogin.error ? toUserError(openLogin.error) : null;
    body = (
      <div className="flex flex-col gap-3">
        <ErrorMessage message={error.message} detail={error.detail} />
        {loginError ? (
          <ErrorMessage message={loginError.message} detail={loginError.detail} />
        ) : null}
        {loginClosed ? (
          <p role="status" className="text-sm">
            {t("accounts.closed")}
          </p>
        ) : null}
        <div className="flex justify-end gap-2">
          <Button onClick={close}>{t("common.close")}</Button>
          {loginDomain !== null ? (
            <Button disabled={busy} onClick={() => startLogin(loginDomain)}>
              {t("downloads.signIn", { domain: loginDomain })}
            </Button>
          ) : null}
          <Button variant="primary" onClick={() => void analysis.refetch()}>
            {t("common.retry")}
          </Button>
        </div>
      </div>
    );
  } else if (analysis.data.result.kind === "playlist") {
    body = <PlaylistChoices playlist={analysis.data.result} onClose={onClose} />;
  } else {
    body = (
      <MediaChoices
        media={analysis.data.result}
        choices={analysis.data.choices}
        onClose={onClose}
      />
    );
  }

  return (
    <Modal title={t("analyze.title")} onClose={close}>
      {body}
    </Modal>
  );
}
