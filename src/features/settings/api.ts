import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { commands, type Settings_Deserialize, type SettingsError } from "@/bindings";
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
 */
export function useSaveSettings() {
  const client = useQueryClient();
  return useMutation({
    mutationFn: async (settings: Settings_Deserialize) => {
      const result = await commands.setSettings(settings);
      if (result.status === "error") throw new SettingsFormError(result.error);
      return result.data;
    },
    onSuccess: (saved) => client.setQueryData(SETTINGS_KEY, saved),
  });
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
  const save = useSaveSettings();
  const setNotice = useNotice((s) => s.setError);
  return {
    loaded: data !== undefined,
    enabled: data?.smartMode ?? false,
    pending: save.isPending,
    toggle: () => {
      if (!data) return;
      setNotice(null);
      save.mutate(
        { ...data, smartMode: !data.smartMode },
        {
          onError: (error) =>
            setNotice(
              error instanceof SettingsFormError
                ? { code: "unknown", message: error.message, detail: null }
                : toUserError(error),
            ),
        },
      );
    },
  };
}
