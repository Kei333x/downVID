import { create } from "zustand";

interface LoginRequestState {
  /** Site for which the Downloads list asks to sign in; the Accounts section consumes it. */
  site: string | null;
  request: (site: string) => void;
  clear: () => void;
}

export const useLoginRequest = create<LoginRequestState>((set) => ({
  site: null,
  request: (site) => set({ site }),
  clear: () => set({ site: null }),
}));

interface LoginWindowState {
  /** Domain of the open sign-in window, `null` if none is waiting for "I've signed in". */
  pendingDomain: string | null;
  setPendingDomain: (domain: string | null) => void;
}

/** Shared by Settings and the analysis dialog: it outlives both. */
export const useLoginWindow = create<LoginWindowState>((set) => ({
  pendingDomain: null,
  setPendingDomain: (pendingDomain) => set({ pendingDomain }),
}));
