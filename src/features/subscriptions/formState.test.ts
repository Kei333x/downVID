import { describe, expect, it } from "vitest";
import { makeSubscription } from "./fixtures";
import {
  emptyForm,
  parseDownloadLatest,
  toNewSubscription,
  toUpdatedSubscription,
} from "./formState";

describe("parseDownloadLatest", () => {
  it("accepts 0 to 15", () => {
    expect(parseDownloadLatest("0")).toBe(0);
    expect(parseDownloadLatest(" 15 ")).toBe(15);
  });
  it("rejects the rest", () => {
    for (const text of ["", "16", "-1", "2.5", "abc"]) expect(parseDownloadLatest(text)).toBeNull();
  });
});

describe("toNewSubscription", () => {
  it("without a URL it produces nothing", () => {
    expect(toNewSubscription(emptyForm())).toBeNull();
  });

  it("builds the data the backend expects", () => {
    const result = toNewSubscription({
      ...emptyForm(),
      url: " https://youtube.com/@x ",
      subtitleLanguages: "it, en",
      outputDir: " ",
      downloadLatest: "5",
      skipShorts: true,
    });
    expect(result).toEqual({
      url: "https://youtube.com/@x",
      request: emptyForm().request,
      subtitles: { languages: ["it", "en"], automatic: false, mode: "file" },
      outputDir: null,
      checkEveryM: 360,
      downloadLatest: 5,
      skipShorts: true,
      skipLive: false,
    });
  });
});

describe("toUpdatedSubscription", () => {
  it("keeps identity and history", () => {
    const sub = makeSubscription();
    const updated = toUpdatedSubscription(sub, {
      ...emptyForm(),
      checkEveryM: 60,
      outputDir: "D:\\V",
    });
    expect(updated).toMatchObject({
      id: sub.id,
      url: sub.url,
      title: sub.title,
      queuedTotal: 3,
      checkEveryM: 60,
      outputDir: "D:\\V",
    });
  });
});
