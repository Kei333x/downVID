import { type QueryClient, useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  commands,
  type Settings_Deserialize,
  type Settings_Serialize,
  type SettingsError,
} from "@/bindings";
import { toUserError, unwrap } from "../downloads/commandError";
import { useNotice } from "../downloads/store";

export const SETTINGS_KEY = ["settings"] as const;

function toSettingsErrors(raw: unknown): SettingsError[] {
  if (Array.isArray(raw)) {
    const valid = raw.filter(
      (e): e is SettingsError =>
        typeof e === "object" &&
        e !== null &&
        typeof (e as { field?: unknown }).field === "string" &&
        typeof (e as { message?: unknown }).message === "string",
    );
    if (valid.length > 0) return valid;
  }
  const { message } = toUserError(raw);
  return [{ field: "unknown", message }];
}

/** `setSettings` error: the list of invalid fields, each with its message. */
export class SettingsFormError extends Error {
  readonly errors: SettingsError[];

  /** `raw` is what comes from the channel: if it is not a list of errors it becomes a generic error. */
  constructor(raw: unknown) {
    const errors = toSettingsErrors(raw);
    super(errors.map((e) => e.message).join(" "));
    this.name = "SettingsFormError";
    this.errors = errors;
  }
}

/** Current settings. They stay cached until a save changes them. */
export function useSettings() {
  return useQuery({
    queryKey: SETTINGS_KEY,
    queryFn: async () => unwrap(await commands.getSettings()),
    staleTime: Number.POSITIVE_INFINITY,
    refetchOnWindowFocus: false,
  });
}

/**
 * Saves the settings. On success the cache takes the ones returned by the backend
 * (already normalized); if they are invalid the error is a `SettingsFormError` with a message per field.
 * Saves run one at a time and `build` reads the cache only when its turn comes, so none of them
 * writes back values that another one has just changed.
 */
function useSaveMutation<T>(build: (input: T, client: QueryClient) => Settings_Deserialize) {
  const client = useQueryClient();
  return useMutation({
    scope: { id: "settings" },
    mutationFn: async (input: T) => {
      const result = await commands.setSettings(build(input, client));
      if (result.status === "error") throw new SettingsFormError(result.error);
      return result.data;
    },
    onSuccess: (saved) => client.setQueryData(SETTINGS_KEY, saved),
  });
}

const cachedSettings = (client: QueryClient) =>
  client.getQueryData<Settings_Serialize>(SETTINGS_KEY);

/** Saves the Settings form. Smart Mode is not part of it: the current value is kept. */
export function useSaveSettings() {
  return useSaveMutation((settings: Settings_Deserialize, client) => ({
    ...settings,
    smartMode: cachedSettings(client)?.smartMode ?? settings.smartMode,
  }));
}

/** "Browse…": folder selection. `null` = canceled. */
export function usePickFolder() {
  return useMutation({
    mutationFn: async () => unwrap(await commands.pickFolder()),
  });
}

/** Smart Mode: current state and a toggle that saves `smartMode` immediately. */
export function useSmartMode() {
  const { data } = useSettings();
  const save = useSaveMutation((smartMode: boolean, client) => {
    const current = cachedSettings(client);
    if (!current) throw new Error("settings not loaded");
    return { ...current, smartMode };
  });
  const setNotice = useNotice((s) => s.setError);
  return {
    loaded: data !== undefined,
    enabled: data?.smartMode ?? false,
    pending: save.isPending,
    toggle: () => {
      if (!data) return;
      setNotice(null);
      save.mutate(!data.smartMode, {
        onError: (error) =>
          setNotice(
            error instanceof SettingsFormError
              ? { code: "unknown", message: error.message, detail: null }
              : toUserError(error),
          ),
      });
    },
  };
}
