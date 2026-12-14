import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { commands } from "@/bindings";
import { toUserError, unwrap } from "../downloads/commandError";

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

/** Opens the sign-in window for the site (URL already normalized). */
export function useOpenLogin() {
  return useMutation({
    mutationFn: async (url: string) => unwrap(await commands.openLoginWindow(url)),
  });
}

/** "I've signed in": saves the cookies. If it fails the window stays open. */
export function useSaveLogin() {
  const client = useQueryClient();
  return useMutation({
    mutationFn: async () => unwrap(await commands.saveLogin()),
    onSuccess: () => client.invalidateQueries({ queryKey: ACCOUNTS_KEY }),
  });
}

/** "Cancel": closes the sign-in window without saving. */
export function useCancelLogin() {
  return useMutation({
    mutationFn: async () => unwrap(await commands.cancelLogin()),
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
