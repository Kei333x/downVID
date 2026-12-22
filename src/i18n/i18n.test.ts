import { afterEach, describe, expect, it } from "vitest";
import { en } from "./en";
import { i18n, setLanguage } from "./index";
import { it as italian } from "./it";

function flatten(value: unknown, prefix = ""): string[] {
  if (typeof value === "string") return [prefix];
  if (value !== null && typeof value === "object") {
    return Object.entries(value).flatMap(([key, child]) =>
      flatten(child, prefix === "" ? key : `${prefix}.${key}`),
    );
  }
  return [];
}

afterEach(() => setLanguage("en"));

describe("i18n resources", () => {
  it("Italian and English have the same keys", () => {
    expect(flatten(en).sort()).toEqual(flatten(italian).sort());
  });

  it("no text is empty", () => {
    for (const resource of [en, italian]) {
      const values = JSON.stringify(resource).match(/:""/g);
      expect(values).toBeNull();
    }
  });

  it("placeholders are the same in both languages", () => {
    const placeholders = (text: string) => (text.match(/\{\{\w+\}\}/g) ?? []).sort();
    for (const key of flatten(italian)) {
      expect(placeholders(i18n.t(key, { lng: "en" }))).toEqual(
        placeholders(i18n.t(key, { lng: "it" })),
      );
    }
  });

  it("English is the default language", () => {
    expect(i18n.language).toBe("en");
    expect(i18n.t("common.close")).toBe("Close");
  });

  it("changing language changes the texts and the lang attribute", async () => {
    await setLanguage("it");
    expect(i18n.t("common.close")).toBe("Chiudi");
    expect(document.documentElement.lang).toBe("it");
    await setLanguage("en");
    expect(i18n.t("common.close")).toBe("Close");
    expect(document.documentElement.lang).toBe("en");
  });

  it("plurals follow the count", async () => {
    expect(i18n.t("downloads.added", { count: 1 })).toBe("1 download added");
    expect(i18n.t("downloads.added", { count: 3 })).toBe("3 downloads added");
    await setLanguage("it");
    expect(i18n.t("downloads.added", { count: 1 })).toBe("1 download aggiunto");
    expect(i18n.t("downloads.added", { count: 3 })).toBe("3 download aggiunti");
  });
});

describe("selected count", () => {
  it("has a singular form", async () => {
    await setLanguage("it");
    expect(i18n.t("playlist.selectedCount", { count: 1 })).toBe("1 selezionato");
    expect(i18n.t("playlist.selectedCount", { count: 2 })).toBe("2 selezionati");
  });
});
