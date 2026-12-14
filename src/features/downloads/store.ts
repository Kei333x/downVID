import { create } from "zustand";
import type { UserError } from "@/bindings";

interface NoticeState {
  /** Latest error of a download action, to show in the page. */
  error: UserError | null;
  setError: (error: UserError | null) => void;
}

export const useNotice = create<NoticeState>((set) => ({
  error: null,
  setError: (error) => set({ error }),
}));

interface AnalyzeTargetState {
  /** Link for which the analysis dialog is open. */
  url: string | null;
  setUrl: (url: string | null) => void;
}

export const useAnalyzeTarget = create<AnalyzeTargetState>((set) => ({
  url: null,
  setUrl: (url) => set({ url }),
}));

/** Non-modal notice at the bottom: either a copied link to offer, or an information message. */
export type ToastContent = { kind: "clipboard"; url: string } | { kind: "info"; message: string };
export type Toast = ToastContent & { id: number };

interface ToastState {
  /** Only one at a time: the new one replaces the old one. */
  toast: Toast | null;
  show: (content: ToastContent) => void;
  dismiss: (id?: number) => void;
}

let nextToastId = 1;

export const useToast = create<ToastState>((set) => ({
  toast: null,
  show: (content) => set({ toast: { ...content, id: nextToastId++ } }),
  dismiss: (id) =>
    set((state) => (id === undefined || state.toast?.id === id ? { toast: null } : state)),
}));
