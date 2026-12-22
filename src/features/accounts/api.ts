import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { commands } from "@/bindings";
import { toUserError, unwrap } from "../downloads/commandError";
import { useLoginWindow } from "./store";

/** The backend answers this way to "I've signed in" when the window is gone. */
export function isNoLoginWindow(error: unknown): boolean {
  return toUserError(error).message.includes("No login window is open");
}

export const ACCOUNTS_KEY = ["accounts"] as const;

/** Saved accounts. */
export function useAccounts() {
  return useQuery({
    queryKey: ACCOUNTS_KEY,
    queryFn: async () => unwrap(await commands.listAccounts()),
    refetchOnWindowFocus: false,
  });
}

interface OpenLogin {
  /** Site URL, already normalized. */
  url: string;
  /** Shown while waiting for "I've signed in". */
  domain: string;
  /** `true` if whoever asked has gone without leaving a place to confirm the sign-in. */
  abandoned?: () => boolean;
}

/**
 * Opens the sign-in window. The waiting state is updated here and not by the caller, so that it
 * is right even when the caller has unmounted in the meantime.
 */
export function useOpenLogin() {
  return useMutation({
    mutationFn: async ({ url, abandoned }: OpenLogin) => {
      unwrap(await commands.openLoginWindow(url));
      if (!abandoned?.()) return { opened: true };
      try {
        unwrap(await commands.cancelLogin());
        return { opened: false };
      } catch {
        // The window is still there: Settings must offer to confirm or cancel it.
        return { opened: true };
      }
    },
    onSuccess: ({ opened }, { domain }) =>
      useLoginWindow.getState().setPendingDomain(opened ? domain : null),
  });
}

/** "I've signed in": saves the cookies. If it fails the window stays open. */
export function useSaveLogin() {
  const client = useQueryClient();
  return useMutation({
    mutationFn: async () => unwrap(await commands.saveLogin()),
    onSuccess: () => {
      useLoginWindow.getState().setPendingDomain(null);
      return client.invalidateQueries({ queryKey: ACCOUNTS_KEY });
    },
    onError: (error) => {
      if (isNoLoginWindow(error)) useLoginWindow.getState().setPendingDomain(null);
    },
  });
}

/** "Cancel": closes the sign-in window without saving. */
export function useCancelLogin() {
  return useMutation({
    mutationFn: async () => unwrap(await commands.cancelLogin()),
    onSuccess: () => useLoginWindow.getState().setPendingDomain(null),
  });
}

/** Deletes the saved sign-in of a domain. */
export function useRemoveAccount() {
  const client = useQueryClient();
  return useMutation({
    mutationFn: async (domain: string) => unwrap(await commands.removeAccount(domain)),
    onSuccess: () => client.invalidateQueries({ queryKey: ACCOUNTS_KEY }),
  });
}
