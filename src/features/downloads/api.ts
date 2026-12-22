import { useInfiniteQuery, useMutation, useQueryClient } from "@tanstack/react-query";
import { useCallback, useEffect, useRef } from "react";
import { commands, type DownloadFilter, type DownloadId, events } from "@/bindings";
import { i18n } from "@/i18n";
import { useSettings } from "../settings/api";
import { downloadsKey } from "./cache";
import { toUserError, unwrap } from "./commandError";
import { cancelScheduledInvalidate, DownloadEventBatcher, reread } from "./eventBatch";
import { useAnalyzeTarget, useNotice, useToast } from "./store";

const PAGE_SIZE = 50;

/** Downloads list for a filter, paginated. Events keep it up to date. */
export function useDownloads(filter: DownloadFilter) {
  return useInfiniteQuery({
    queryKey: downloadsKey(filter),
    initialPageParam: null as DownloadId | null,
    queryFn: async ({ pageParam }) =>
      unwrap(await commands.listDownloads(filter, pageParam, PAGE_SIZE)),
    getNextPageParam: (page) => page.nextCursor ?? undefined,
    staleTime: Number.POSITIVE_INFINITY,
    refetchOnWindowFocus: false,
  });
}

/**
 * Listens to `download://*` events and updates the TanStack Query cache without re-reading the list.
 * Events accumulate and are applied once per frame. Mount it only once, in `App`.
 */
export function useDownloadEvents() {
  const client = useQueryClient();

  useEffect(() => {
    let disposed = false;
    const batcher = new DownloadEventBatcher(client);
    const unlisteners: Array<() => void> = [];
    const ready: Promise<void>[] = [];
    const track = (pending: Promise<() => void>) => {
      const done = pending.then(
        (unlisten) => {
          if (disposed) unlisten();
          else unlisteners.push(unlisten);
        },
        () => {},
      );
      ready.push(done);
    };

    track(events.downloadAdded.listen((e) => batcher.added(e.payload.row)));
    track(events.downloadRemoved.listen((e) => batcher.removed(e.payload.id)));
    track(
      events.downloadStatus.listen((e) => {
        const { id, status, error, notice } = e.payload;
        batcher.patch(id, {
          status,
          error: error ?? null,
          notice: notice ?? null,
          ...(status !== "downloading" ? { speedBps: null, etaS: null } : {}),
        });
      }),
    );
    track(
      events.downloadProgress.listen((e) => {
        const { id, progress, bytesDone, bytesTotal, speedBps, etaS } = e.payload.progress;
        batcher.patch(id, { progress, bytesDone, bytesTotal, speedBps, etaS }, false);
      }),
    );

    // Changes made before the listeners were in place sent no event.
    void Promise.all(ready).then(() => {
      if (!disposed) reread(client);
    });

    return () => {
      disposed = true;
      batcher.dispose();
      cancelScheduledInvalidate(client);
      for (const unlisten of unlisteners) unlisten();
    };
  }, [client]);
}

export type RowCommand = "pause" | "resume" | "retry" | "cancel";

/** Download mutations. Errors end up in the page notice. */
export function useDownloadActions() {
  const setError = useNotice((s) => s.setError);
  const onError = (error: unknown) => setError(toUserError(error));
  const onMutate = () => setError(null);

  const row = useMutation({
    mutationFn: async ({ command, id }: { command: RowCommand; id: DownloadId }) =>
      unwrap(await commands[command](id)),
    onMutate,
    onError,
  });
  const remove = useMutation({
    mutationFn: async ({ id, deleteFile }: { id: DownloadId; deleteFile: boolean }) =>
      unwrap(await commands.remove(id, deleteFile)),
    onMutate,
    onError,
  });
  const open = useMutation({
    mutationFn: async (id: DownloadId) => unwrap(await commands.openFile(id)),
    onMutate,
    onError,
  });
  const reveal = useMutation({
    mutationFn: async (id: DownloadId) => unwrap(await commands.revealInFolder(id)),
    onMutate,
    onError,
  });
  const pauseAll = useMutation({
    mutationFn: async () => unwrap(await commands.pauseAll()),
    onMutate,
    onError,
  });
  const resumeAll = useMutation({
    mutationFn: async () => unwrap(await commands.resumeAll()),
    onMutate,
    onError,
  });

  return {
    run: (command: RowCommand, id: DownloadId) => row.mutate({ command, id }),
    remove: (id: DownloadId, deleteFile: boolean) => remove.mutate({ id, deleteFile }),
    open: (id: DownloadId) => open.mutate(id),
    reveal: (id: DownloadId) => reveal.mutate(id),
    pauseAll: () => pauseAll.mutate(),
    resumeAll: () => resumeAll.mutate(),
  };
}

/** Smart Mode: queues the link right away with the default quality. */
export function useSmartEnqueue() {
  const setError = useNotice((s) => s.setError);
  const show = useToast((s) => s.show);
  return useMutation({
    mutationFn: async (url: string) => unwrap(await commands.enqueueSmart(url)),
    onMutate: () => setError(null),
    onSuccess: (rows) =>
      show({ kind: "info", message: i18n.t("downloads.added", { count: rows.length }) }),
    onError: (error) => setError(toUserError(error)),
  });
}

/**
 * What happens when the user submits a link (bar, Ctrl+V): with Smart Mode the download starts,
 * otherwise the analysis dialog opens.
 */
export function useSubmitUrl() {
  const settings = useSettings();
  const smart = settings.data?.smartMode ?? false;
  // Until the settings are loaded (or have failed) the link waits.
  const settled = settings.data !== undefined || settings.isError;
  const smartEnqueue = useSmartEnqueue();
  const setAnalyzeUrl = useAnalyzeTarget((s) => s.setUrl);
  const { mutate } = smartEnqueue;
  const waiting = useRef<string | null>(null);
  const run = useCallback(
    (url: string) => {
      if (smart) mutate(url);
      else setAnalyzeUrl(url);
    },
    [smart, mutate, setAnalyzeUrl],
  );
  const submit = useCallback(
    (url: string) => {
      if (settled) run(url);
      else waiting.current = url;
    },
    [settled, run],
  );
  useEffect(() => {
    if (!settled || waiting.current === null) return;
    const url = waiting.current;
    waiting.current = null;
    run(url);
  }, [settled, run]);
  return { smart, submit };
}

/** "Import URL list…": opens the file picker and queues the links read. */
export function useImportUrlList() {
  const setError = useNotice((s) => s.setError);
  const show = useToast((s) => s.show);
  return useMutation({
    mutationFn: async () => unwrap(await commands.importUrlList()),
    onMutate: () => setError(null),
    onSuccess: (rows) => {
      // `null`: the user canceled the file selection.
      if (rows !== null) {
        show({ kind: "info", message: i18n.t("downloads.added", { count: rows.length }) });
      }
    },
    onError: (error) => setError(toUserError(error)),
  });
}

/** `clipboard://url`: a copied link becomes a notice at the bottom. Mount it only once, in `App`. */
export function useClipboardUrlEvents() {
  const show = useToast((s) => s.show);

  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | null = null;
    events.clipboardUrl
      .listen((e) => show({ kind: "clipboard", url: e.payload.url }))
      .then(
        (fn) => {
          if (disposed) fn();
          else unlisten = fn;
        },
        () => {},
      );
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [show]);
}
