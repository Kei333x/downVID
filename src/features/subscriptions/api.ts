import { type QueryClient, useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useEffect } from "react";
import {
  commands,
  events,
  type NewSubscription_Deserialize,
  type Subscription_Serialize,
  type SubscriptionId,
} from "@/bindings";
import { i18n } from "@/i18n";
import { unwrap } from "../downloads/commandError";
import { useToast } from "../downloads/store";
import { useChecking } from "./store";

export const SUBSCRIPTIONS_KEY = ["subscriptions"] as const;

const fetchSubscriptions = async () => unwrap(await commands.listSubscriptions());

/** List of subscriptions (there are few: it is re-read in full on every change). */
export function useSubscriptions() {
  return useQuery({ queryKey: SUBSCRIPTIONS_KEY, queryFn: fetchSubscriptions });
}

function refresh(client: QueryClient) {
  return client.invalidateQueries({ queryKey: SUBSCRIPTIONS_KEY });
}

/** Add: also performs the first check, so it can take tens of seconds. */
export function useAddSubscription() {
  const client = useQueryClient();
  return useMutation({
    mutationFn: async (subscription: NewSubscription_Deserialize) =>
      unwrap(await commands.addSubscription(subscription)),
    onSuccess: () => refresh(client),
  });
}

export function useUpdateSubscription() {
  const client = useQueryClient();
  return useMutation({
    mutationFn: async (subscription: Subscription_Serialize) =>
      unwrap(await commands.updateSubscription(subscription)),
    onSuccess: () => refresh(client),
  });
}

export function useRemoveSubscription() {
  const client = useQueryClient();
  return useMutation({
    mutationFn: async (id: SubscriptionId) => unwrap(await commands.removeSubscription(id)),
    onSuccess: (_, id) => {
      useChecking.getState().finish(id);
      return refresh(client);
    },
  });
}

/** The command only wakes the checker: the check is over when `subs://checked` arrives. */
export function useCheckSubscriptionNow() {
  const client = useQueryClient();
  return useMutation({
    mutationFn: async (id: SubscriptionId) => unwrap(await commands.checkSubscriptionNow(id)),
    onMutate: (id) => useChecking.getState().start(id),
    onError: (_, id) => useChecking.getState().finish(id),
    onSettled: () => refresh(client),
  });
}

/**
 * Listens to `subs://checked`: re-reads the list and, if there is new content, shows a notice.
 * Mount it only once, at the top of the app.
 */
export function useSubscriptionEvents() {
  const client = useQueryClient();
  const show = useToast((s) => s.show);

  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | null = null;
    events.subsChecked
      .listen(async (e) => {
        const { id, newItems } = e.payload.checked;
        useChecking.getState().finish(id);
        // A read already running may predate this check: it must not be joined.
        await client.cancelQueries({ queryKey: SUBSCRIPTIONS_KEY });
        const list = await client
          .fetchQuery({ queryKey: SUBSCRIPTIONS_KEY, queryFn: fetchSubscriptions, staleTime: 0 })
          // Also reached when a later event cancels this read.
          .catch(() => client.getQueryData<Subscription_Serialize[]>(SUBSCRIPTIONS_KEY) ?? null);
        if (newItems <= 0 || disposed) return;
        const sub = list?.find((s) => s.id === id);
        show({
          kind: "info",
          message: i18n.t("subscriptions.newItems", {
            count: newItems,
            title: sub?.title ?? sub?.url ?? "",
          }),
        });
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
