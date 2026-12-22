import { describe, expect, it } from "vitest";
import { toUserError } from "../downloads/commandError";
import { SettingsFormError } from "./api";
import { KNOWN_FIELDS, toInt } from "./formState";

describe("toInt", () => {
  it("reads valid numbers", () => {
    expect(toInt("4")).toBe(4);
    expect(toInt("4294967295")).toBe(4_294_967_295);
  });

  it("negative, beyond u32 and unreadable become 0 (the backend rejects it)", () => {
    expect(toInt("-3")).toBe(0);
    expect(toInt("4294967296")).toBe(0);
    expect(toInt("abc")).toBe(0);
  });
});

describe("known fields", () => {
  it("include the yt-dlp updates", () => {
    expect(KNOWN_FIELDS).toContain("autoUpdateYtdlp");
    expect(KNOWN_FIELDS).toContain("ytdlpChannel");
  });
});

describe("SettingsFormError", () => {
  it("keeps the list of errors per field", () => {
    const error = new SettingsFormError([{ field: "proxy", message: "Invalid proxy" }]);
    expect(error.errors).toEqual([{ field: "proxy", message: "Invalid proxy" }]);
    expect(error.message).toBe("Invalid proxy");
  });

  it("copes with an error that is not a list", () => {
    expect(new SettingsFormError("boom").errors).toEqual([{ field: "unknown", message: "boom" }]);
    expect(new SettingsFormError({ message: "x" }).errors[0]?.message).toBe("x");
    expect(new SettingsFormError(null).errors).toHaveLength(1);
  });
});

describe("toUserError", () => {
  it("accepts any strings and objects", () => {
    expect(toUserError("broken")).toEqual({ code: "unknown", message: "broken", detail: null });
    expect(toUserError({ message: "ko" }).message).toBe("ko");
    expect(toUserError(42).code).toBe("unknown");
    expect(toUserError(undefined).message).not.toBe("");
  });
});

describe("toInt", () => {
  it("reads the whole text as a number and requires an integer", () => {
    expect(toInt("1e3")).toBe(1000);
    expect(toInt(" 500 ")).toBe(500);
    for (const bad of ["1.5", "12abc", "", "-1", "4294967296"]) expect(toInt(bad)).toBe(0);
  });
});
