import type { UserError } from "@/bindings";
import { i18n } from "@/i18n";

/** Error of a backend command, carrying the `UserError` to show to the user. */
export class CommandError extends Error {
  readonly userError: UserError;

  constructor(userError: UserError) {
    super(userError.message);
    this.name = "CommandError";
    this.userError = userError;
  }
}

type CommandResult<T> = { status: "ok"; data: T } | { status: "error"; error: UserError };

/** Extracts the value from a command result or throws `CommandError`. */
export function unwrap<T>(result: CommandResult<T>): T {
  if (result.status === "error") {
    // The IPC layer can fail before reaching the command and reject with a plain string.
    const error: unknown = result.error;
    throw new CommandError(typeof error === "string" ? toUserError(error) : result.error);
  }
  return result.data;
}

function describeObject(value: unknown): string {
  if (typeof value === "object" && value !== null && "message" in value) {
    const { message } = value;
    if (typeof message === "string") return message;
  }
  return "";
}

/** Converts any caught error into a displayable `UserError`. */
export function toUserError(error: unknown): UserError {
  if (error instanceof CommandError) return error.userError;
  if (error instanceof Error) return { code: "unknown", message: error.message, detail: null };
  // An error that is not an `Error` (string, IPC channel object): show whatever is there.
  const text = typeof error === "string" ? error : describeObject(error);
  return { code: "unknown", message: text || i18n.t("common.unexpectedError"), detail: null };
}
