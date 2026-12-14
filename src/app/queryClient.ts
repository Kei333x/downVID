import { QueryClient } from "@tanstack/react-query";

/**
 * The app's QueryClient. Commands are local IPC: `networkMode: "always"` keeps queries and
 * mutations from pausing when WebView2 reports `offline`; `retry: false` because a local
 * error does not go away by retrying.
 */
export function createQueryClient(): QueryClient {
  return new QueryClient({
    defaultOptions: {
      queries: { networkMode: "always", retry: false },
      mutations: { networkMode: "always" },
    },
  });
}
