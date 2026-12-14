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
