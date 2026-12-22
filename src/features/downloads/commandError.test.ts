import { describe, expect, it } from "vitest";
import { toUserError, unwrap } from "./commandError";

describe("unwrap", () => {
  it("keeps the message of a rejection that is a plain string", () => {
    const message = "invalid args `id` for command `pause`";
    let thrown: unknown;
    try {
      // What the IPC layer rejects with when it fails before reaching the command.
      unwrap({ status: "error", error: message as never });
    } catch (error) {
      thrown = error;
    }
    expect(toUserError(thrown)).toEqual({ code: "unknown", message, detail: null });
  });
});
