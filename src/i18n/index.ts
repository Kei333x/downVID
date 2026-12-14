import i18n from "i18next";
import { initReactI18next, useTranslation } from "react-i18next";
import type { Language } from "@/bindings";
import { en } from "./en";
import { it } from "./it";

export const LANGUAGES: Language[] = ["en", "it"];

// Resources are bundled: initialization is synchronous, so `t()` works immediately
// (also in tests, without setup). English is the starting and fallback language.
void i18n.use(initReactI18next).init({
  resources: { it: { translation: it }, en: { translation: en } },
  lng: "en",
  fallbackLng: "en",
  interpolation: { escapeValue: false },
  react: { useSuspense: false },
});

/** Changes the UI language and updates the page's `lang` attribute. */
export function setLanguage(language: Language): Promise<unknown> {
  document.documentElement.lang = language;
  return i18n.changeLanguage(language);
}

export { i18n, useTranslation };
