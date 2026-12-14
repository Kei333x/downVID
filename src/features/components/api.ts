import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useEffect } from "react";
import { commands, events } from "@/bindings";
import { i18n } from "@/i18n";
import { unwrap } from "../downloads/commandError";
import { useToast } from "../downloads/store";

export const SIDECARS_KEY = ["sidecars"] as const;

/** Status of the components (yt-dlp, ffmpeg, ffprobe, deno). */
export function useSidecars() {
  return useQuery({
    queryKey: SIDECARS_KEY,
    queryFn: async () => unwrap(await commands.sidecarStatus()),
    refetchOnWindowFocus: false,
  });
}

/** "Update yt-dlp": when it finishes the components table is re-read. */
export function useUpdateYtdlp() {
  const client = useQueryClient();
  return useMutation({
    mutationFn: async () => unwrap(await commands.updateYtdlp()),
    onSettled: () => client.invalidateQueries({ queryKey: SIDECARS_KEY }),
  });
}

/** "Open logs folder". */
export function useOpenLogsFolder() {
  return useMutation({
    mutationFn: async () => unwrap(await commands.openLogsFolder()),
  });
}

/** `sidecar://update` event: notice and table refresh. */
export function useSidecarUpdateEvents() {
  const client = useQueryClient();
  const show = useToast((s) => s.show);

  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | null = null;
    events.sidecarUpdate
      .listen((e) => {
        if (disposed) return;
        const { name, to } = e.payload;
        void client.invalidateQueries({ queryKey: SIDECARS_KEY });
        if (name === "yt-dlp" && to) {
          show({ kind: "info", message: i18n.t("components.autoUpdated", { version: to }) });
        }
      })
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
  }, [client, show]);
}
