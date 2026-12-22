import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { DownloadFilter, DownloadRow_Serialize } from "@/bindings";
import { Button } from "@/components/ui/Button";
import { ErrorMessage } from "@/components/ui/ErrorMessage";
import { Icon } from "@/components/ui/Icon";
import { PILL_GROUP, pillClass } from "@/components/ui/pill";
import { useTranslation } from "@/i18n";
import { cn } from "@/lib/cn";
import { useLoginRequest } from "../accounts/store";
import { AnalyzeDialog } from "../analyze/AnalyzeDialog";
import { useSmartMode } from "../settings/api";
import { useDownloadActions, useDownloads, useImportUrlList, useSubmitUrl } from "./api";
import { flattenRows } from "./cache";
import { DownloadsList } from "./DownloadsList";
import type { RowAction } from "./format";
import { RemoveDialog } from "./RemoveDialog";
import { useAnalyzeTarget } from "./store";
import { UrlBar } from "./UrlBar";
import { isLikelyUrl } from "./url";

const FILTERS: DownloadFilter[] = ["all", "active", "completed", "failed"];

interface DownloadsPageProps {
  onOpenSettings: () => void;
  onOpenSubscriptions: () => void;
}

const TEXT_INPUTS = ["text", "search", "url", "email", "tel", "password", "number"];

/** `true` if a paste on the target inserts text there. */
function isEditable(target: EventTarget | null): boolean {
  if (target instanceof HTMLInputElement) return TEXT_INPUTS.includes(target.type);
  if (!(target instanceof HTMLElement)) return false;
  return target.isContentEditable || target.tagName === "TEXTAREA";
}

export function DownloadsPage({ onOpenSettings, onOpenSubscriptions }: DownloadsPageProps) {
  const { t } = useTranslation();
  const [filter, setFilter] = useState<DownloadFilter>("all");
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [removeTarget, setRemoveTarget] = useState<DownloadRow_Serialize | null>(null);
  const analyzeUrl = useAnalyzeTarget((s) => s.url);
  const setAnalyzeUrl = useAnalyzeTarget((s) => s.setUrl);
  const { smart, submit } = useSubmitUrl();
  const smartMode = useSmartMode();
  const importList = useImportUrlList();
  const requestLogin = useLoginRequest((s) => s.request);

  const query = useDownloads(filter);
  const actions = useDownloadActions();
  const rows = useMemo(() => flattenRows(query.data), [query.data]);
  const { hasNextPage, isFetching, isFetchNextPageError, fetchNextPage, refetch } = query;

  // Ctrl+V outside text fields: with Smart Mode it downloads right away, otherwise it opens the analysis.
  useEffect(() => {
    const onPaste = (e: ClipboardEvent) => {
      if (isEditable(e.target) || analyzeUrl !== null) return;
      // An open modal dialog (removal, settings…) takes precedence.
      if (document.querySelector("dialog[open]")) return;
      const text = e.clipboardData?.getData("text")?.trim() ?? "";
      if (isLikelyUrl(text)) {
        e.preventDefault();
        submit(text);
      }
    };
    window.addEventListener("paste", onPaste);
    return () => window.removeEventListener("paste", onPaste);
  }, [analyzeUrl, submit]);

  const loadMore = useCallback(() => {
    // Not while the list is being read (the next page would cancel the re-read), and not after a
    // failure (it would be requested forever): then only "Retry" goes on.
    if (hasNextPage && !isFetching && !isFetchNextPageError) void fetchNextPage();
  }, [hasNextPage, isFetching, isFetchNextPageError, fetchNextPage]);

  // Removing the last download unmounts the list together with the focused button.
  const headingRef = useRef<HTMLHeadingElement>(null);
  const previousCount = useRef(rows.length);
  const focusInList = useRef(false);
  useEffect(() => {
    const active = document.activeElement;
    if (
      focusInList.current &&
      previousCount.current > 0 &&
      rows.length === 0 &&
      !query.isPending &&
      (active === null || active === document.body) &&
      !document.querySelector("dialog[open]")
    ) {
      headingRef.current?.focus();
    }
    previousCount.current = rows.length;
  }, [rows.length, query.isPending]);

  const onAction = (action: RowAction, row: DownloadRow_Serialize) => {
    if (action === "remove") setRemoveTarget(row);
    else if (action === "open") actions.open(row.id);
    else if (action === "reveal") actions.reveal(row.id);
    else actions.run(action, row.id);
  };

  return (
    <main className="flex h-screen flex-col bg-app">
      <header className="flex flex-wrap items-center gap-4 border-b border-line bg-surface px-6 py-4">
        <h1
          ref={headingRef}
          tabIndex={-1}
          className="flex items-center gap-2.5 text-lg font-bold text-fg"
        >
          <span
            aria-hidden="true"
            className="flex h-8 w-8 items-center justify-center rounded-lg bg-accent text-on-accent"
          >
            <Icon name="download" />
          </span>
          downVID
        </h1>
        <UrlBar onSubmit={submit} smart={smart} />
        <label className="flex shrink-0 items-center gap-2 text-sm text-fg-2">
          <input
            type="checkbox"
            role="switch"
            className="h-[18px] w-[18px] accent-accent"
            checked={smartMode.enabled}
            disabled={!smartMode.loaded || smartMode.pending}
            onChange={smartMode.toggle}
          />
          {t("downloads.smartMode")}
        </label>
        <div className="flex gap-1">
          <Button onClick={() => importList.mutate()} disabled={importList.isPending}>
            {t("downloads.importList")}
          </Button>
          <Button data-nav="subscriptions" onClick={onOpenSubscriptions}>
            {t("subscriptions.nav")}
          </Button>
          <Button
            data-nav="settings"
            className="w-10 px-0"
            aria-label={t("downloads.settings")}
            title={t("downloads.settings")}
            onClick={onOpenSettings}
          >
            <Icon name="settings" />
          </Button>
        </div>
      </header>

      <div className="mx-auto flex min-h-0 w-full max-w-[1180px] flex-1 flex-col gap-4 p-6">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div role="group" aria-label={t("downloads.filtersLabel")} className={PILL_GROUP}>
            {FILTERS.map((value) => (
              <button
                type="button"
                key={value}
                aria-pressed={filter === value}
                className={pillClass(filter === value)}
                onClick={() => setFilter(value)}
              >
                {t(`downloads.filters.${value}`)}
              </button>
            ))}
          </div>
          <div className="flex gap-2">
            <Button size="sm" onClick={actions.pauseAll}>
              {t("downloads.pauseAll")}
            </Button>
            <Button size="sm" onClick={actions.resumeAll}>
              {t("downloads.resumeAll")}
            </Button>
          </div>
        </div>

        {query.isError ? (
          <div className="flex items-center gap-3">
            <ErrorMessage message={t("downloads.readError")} className="flex-1" />
            <Button onClick={() => void (isFetchNextPageError ? fetchNextPage() : refetch())}>
              {t("common.retry")}
            </Button>
          </div>
        ) : null}

        {rows.length === 0 && query.isError ? null : rows.length === 0 && !query.isPending ? (
          <div
            className={cn(
              "flex flex-1 flex-col items-center justify-center gap-1 text-center text-muted",
            )}
          >
            <p className="text-lg font-medium">{t("downloads.emptyTitle")}</p>
            <p className="text-sm">{t("downloads.emptyHint")}</p>
          </div>
        ) : (
          <div
            className="contents"
            onFocus={() => {
              focusInList.current = true;
            }}
            onBlur={(e) => {
              // Unmounted, or lent to the removal dialog: the focus is still the list's.
              const target = e.target;
              queueMicrotask(() => {
                if (target.isConnected && !document.querySelector("dialog[open]")) {
                  focusInList.current = false;
                }
              });
            }}
          >
            <DownloadsList
              rows={rows}
              selectedId={selectedId}
              hasMore={Boolean(hasNextPage)}
              onLoadMore={loadMore}
              onSelect={setSelectedId}
              onAction={onAction}
              onLogin={(domain) => {
                requestLogin(domain);
                onOpenSettings();
              }}
            />
          </div>
        )}
      </div>

      {analyzeUrl !== null ? (
        <AnalyzeDialog url={analyzeUrl} onClose={() => setAnalyzeUrl(null)} />
      ) : null}
      {removeTarget ? (
        <RemoveDialog
          row={removeTarget}
          onClose={() => setRemoveTarget(null)}
          onConfirm={(deleteFile) => {
            actions.remove(removeTarget.id, deleteFile);
            setRemoveTarget(null);
          }}
        />
      ) : null}
    </main>
  );
}
