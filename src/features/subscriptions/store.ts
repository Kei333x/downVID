import { create } from "zustand";
import type { SubscriptionId } from "@/bindings";

/** A check that sent no `subs://checked` for this long is considered over. */
export const CHECK_TIMEOUT_MS = 3 * 60_000;

interface CheckingState {
  /**
   * Subscriptions whose requested check has not reported yet. The event does not say who asked for
   * the check, so a scheduled one that ends first also clears the mark.
   */
  ids: ReadonlySet<SubscriptionId>;
  start: (id: SubscriptionId) => void;
  finish: (id: SubscriptionId) => void;
  clear: () => void;
}

const timers = new Map<SubscriptionId, ReturnType<typeof setTimeout>>();

function stopTimer(id: SubscriptionId) {
  clearTimeout(timers.get(id));
  timers.delete(id);
}

/** Outside the page, so that the state survives leaving and re-entering Subscriptions. */
export const useChecking = create<CheckingState>((set, get) => ({
  ids: new Set(),
  start: (id) => {
    stopTimer(id);
    timers.set(
      id,
      setTimeout(() => get().finish(id), CHECK_TIMEOUT_MS),
    );
    set((state) => ({ ids: new Set(state.ids).add(id) }));
  },
  finish: (id) => {
    stopTimer(id);
    set((state) => {
      const ids = new Set(state.ids);
      return ids.delete(id) ? { ids } : state;
    });
  },
  clear: () => {
    for (const id of [...timers.keys()]) stopTimer(id);
    set({ ids: new Set() });
  },
}));
