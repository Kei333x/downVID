import { useEffect, useRef } from "react";
import type { Language, Theme } from "@/bindings";
import { setLanguage } from "@/i18n";
import { useSettings } from "./api";

const DARK_QUERY = "(prefers-color-scheme: dark)";

/** `true` if the page must be dark with this theme. */
export function isDark(theme: Theme, systemPrefersDark: boolean): boolean {
  return theme === "dark" || (theme === "system" && systemPrefersDark);
}

function paint(dark: boolean) {
  const root = document.documentElement;
  root.classList.toggle("dark", dark);
  root.style.colorScheme = dark ? "dark" : "light";
}

/** Paints the theme once, without listening to system preference changes. */
export function paintTheme(theme: Theme) {
  const media = typeof window.matchMedia === "function" ? window.matchMedia(DARK_QUERY) : null;
  paint(isDark(theme, media?.matches ?? false));
}

/**
 * Applies the theme: `dark` on the root element. With `system` it follows `prefers-color-scheme`
 * until it changes. Returns the function that stops listening.
 */
export function applyTheme(theme: Theme): () => void {
  const media = typeof window.matchMedia === "function" ? window.matchMedia(DARK_QUERY) : null;
  paint(isDark(theme, media?.matches ?? false));
  if (theme !== "system" || !media) return () => {};
  const onChange = (e: MediaQueryListEvent) => paint(isDark(theme, e.matches));
  media.addEventListener("change", onChange);
  return () => media.removeEventListener("change", onChange);
}

const THEME_KEY = "downvid.theme";

/** Keeps the saved theme for the next start, when the settings are not loaded yet. */
export function rememberTheme(theme: Theme) {
  try {
    localStorage.setItem(THEME_KEY, theme);
  } catch {
    /* Without storage the theme simply arrives with the settings. */
  }
}

/** Paints the last saved theme before the first render (`system` if there is none). */
export function restoreTheme() {
  let stored: string | null = null;
  try {
    stored = localStorage.getItem(THEME_KEY);
  } catch {
    /* As above. */
  }
  paintTheme(stored === "light" || stored === "dark" ? stored : "system");
}

/** Applies theme and language from the saved settings, at startup and on every change. Mount it in `App`. */
export function useApplyAppearance() {
  const { data } = useSettings();
  const theme = data?.theme;
  const language = data?.language;

  useEffect(() => {
    if (!theme) return;
    rememberTheme(theme);
    return applyTheme(theme);
  }, [theme]);
  useEffect(() => {
    if (language) void setLanguage(language);
  }, [language]);
}

interface Appearance {
  theme: Theme;
  language: Language;
}

/**
 * Preview of the theme and language chosen in the form but not yet saved. When the preview changes
 * or the component unmounts, theme and language return to the saved ones (`saved`).
 */
export function usePreviewAppearance(draft: Appearance, saved: Appearance) {
  const savedRef = useRef(saved);
  savedRef.current = saved;

  useEffect(() => {
    const stop = applyTheme(draft.theme);
    return () => {
      stop();
      paintTheme(savedRef.current.theme);
    };
  }, [draft.theme]);

  useEffect(() => {
    void setLanguage(draft.language);
    return () => {
      void setLanguage(savedRef.current.language);
    };
  }, [draft.language]);
}
