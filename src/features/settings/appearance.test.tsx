import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, renderHook, waitFor } from "@testing-library/react";
import type { ReactNode } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Theme } from "@/bindings";
import { i18n, setLanguage } from "@/i18n";
import { SETTINGS_KEY } from "./api";
import { applyTheme, isDark, rememberTheme, restoreTheme, useApplyAppearance } from "./appearance";
import { makeSettings } from "./fixtures";

vi.mock("@/bindings", () => ({ commands: {}, events: {} }));

const root = document.documentElement;

afterEach(async () => {
  cleanup();
  root.classList.remove("dark");
  vi.unstubAllGlobals();
  await setLanguage("en");
});

function stubMedia(matches: boolean) {
  const listeners = new Set<(e: { matches: boolean }) => void>();
  const media = {
    matches,
    addEventListener: (_: string, cb: (e: { matches: boolean }) => void) => listeners.add(cb),
    removeEventListener: (_: string, cb: (e: { matches: boolean }) => void) => listeners.delete(cb),
  };
  vi.stubGlobal("matchMedia", () => media);
  return {
    emit: (value: boolean) => {
      for (const cb of listeners) cb({ matches: value });
    },
    count: () => listeners.size,
  };
}

describe("isDark", () => {
  it("system follows the preference, the others are forced", () => {
    expect(isDark("system", true)).toBe(true);
    expect(isDark("system", false)).toBe(false);
    expect(isDark("dark", false)).toBe(true);
    expect(isDark("light", true)).toBe(false);
  });
});

describe("applyTheme", () => {
  it("dark adds the class, light removes it", () => {
    applyTheme("dark");
    expect(root.classList.contains("dark")).toBe(true);
    applyTheme("light");
    expect(root.classList.contains("dark")).toBe(false);
  });

  it("system follows prefers-color-scheme until it is disabled", () => {
    const media = stubMedia(true);
    const stop = applyTheme("system");
    expect(root.classList.contains("dark")).toBe(true);
    media.emit(false);
    expect(root.classList.contains("dark")).toBe(false);
    media.emit(true);
    expect(root.classList.contains("dark")).toBe(true);
    stop();
    expect(media.count()).toBe(0);
  });
});

describe("useApplyAppearance", () => {
  function setup(theme: Theme, language: "it" | "en") {
    const client = new QueryClient();
    client.setQueryData(SETTINGS_KEY, makeSettings({ theme, language }));
    const wrapper = ({ children }: { children: ReactNode }) => (
      <QueryClientProvider client={client}>{children}</QueryClientProvider>
    );
    return renderHook(() => useApplyAppearance(), { wrapper });
  }

  it("at startup it applies the theme and language from the settings", async () => {
    setup("dark", "it");
    await waitFor(() => expect(i18n.language).toBe("it"));
    expect(root.classList.contains("dark")).toBe(true);
    expect(root.lang).toBe("it");
  });
});

describe("theme before the first paint", () => {
  afterEach(() => {
    localStorage.clear();
    document.documentElement.classList.remove("dark");
  });

  it("restores the last applied theme", () => {
    rememberTheme("dark");
    document.documentElement.classList.remove("dark");
    restoreTheme();
    expect(document.documentElement.classList.contains("dark")).toBe(true);
  });

  it("ignores an unknown stored value", () => {
    localStorage.setItem("downvid.theme", "blue");
    restoreTheme();
    expect(document.documentElement.classList.contains("dark")).toBe(false);
  });
});
