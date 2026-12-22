import { useEffect, useState } from "react";
import i18n from "i18next";
import { initReactI18next } from "react-i18next";
import { emit, listen } from "@tauri-apps/api/event";
import type { Locale } from "antd/es/locale";
import zhCNAntd from "antd/locale/zh_CN";
import zhTWAntd from "antd/locale/zh_TW";
import enUSAntd from "antd/locale/en_US";
import jaJPAntd from "antd/locale/ja_JP";
import koKRAntd from "antd/locale/ko_KR";
import frFRAntd from "antd/locale/fr_FR";
import ptBRAntd from "antd/locale/pt_BR";
import esESAntd from "antd/locale/es_ES";
import deDEAntd from "antd/locale/de_DE";
import ruRUAntd from "antd/locale/ru_RU";
import { api } from "../api";
import zhCN from "./locales/zh-CN.json";
import zhTW from "./locales/zh-TW.json";
import enUS from "./locales/en-US.json";
import jaJP from "./locales/ja-JP.json";
import koKR from "./locales/ko-KR.json";
import frFR from "./locales/fr-FR.json";
import ptBR from "./locales/pt-BR.json";
import esES from "./locales/es-ES.json";
import deDE from "./locales/de-DE.json";
import ruRU from "./locales/ru-RU.json";

export const SUPPORTED_LOCALES = [
  "zh-CN",
  "zh-TW",
  "en-US",
  "ja-JP",
  "ko-KR",
  "fr-FR",
  "pt-BR",
  "es-ES",
  "de-DE",
  "ru-RU",
] as const;

export type AppLocale = (typeof SUPPORTED_LOCALES)[number];
export type LanguagePreference = "system" | AppLocale;

export const LANGUAGE_EVENT = "providerdock-language";
export const LANGUAGE_STORAGE_KEY = "providerdock.language";

export const NATIVE_LANGUAGE_LABELS: Record<AppLocale, string> = {
  "zh-CN": "简体中文",
  "zh-TW": "繁體中文",
  "en-US": "English",
  "ja-JP": "日本語",
  "ko-KR": "한국어",
  "fr-FR": "Français",
  "pt-BR": "Português",
  "es-ES": "Español",
  "de-DE": "Deutsch",
  "ru-RU": "Русский",
};

export const ANTD_LOCALES: Record<AppLocale, Locale> = {
  "zh-CN": zhCNAntd,
  "zh-TW": zhTWAntd,
  "en-US": enUSAntd,
  "ja-JP": jaJPAntd,
  "ko-KR": koKRAntd,
  "fr-FR": frFRAntd,
  "pt-BR": ptBRAntd,
  "es-ES": esESAntd,
  "de-DE": deDEAntd,
  "ru-RU": ruRUAntd,
};

export function normalizeLocaleTag(tag?: string | null): AppLocale | null {
  if (!tag) return null;
  const clean = tag.trim().toLowerCase().replace(/_/g, "-").split(/[.@]/)[0];
  if (!clean || clean === "system") return null;
  const parts = clean.split("-");
  const primary = parts[0];
  switch (primary) {
    case "zh":
      return parts
        .slice(1)
        .some((s) => s === "hant" || s === "tw" || s === "hk" || s === "mo")
        ? "zh-TW"
        : "zh-CN";
    case "en":
      return "en-US";
    case "ja":
      return "ja-JP";
    case "ko":
      return "ko-KR";
    case "fr":
      return "fr-FR";
    case "pt":
      return "pt-BR";
    case "es":
      return "es-ES";
    case "de":
      return "de-DE";
    case "ru":
      return "ru-RU";
    default:
      return null;
  }
}

export function detectSystemLocale(): AppLocale {
  if (typeof navigator === "undefined") return "en-US";
  const candidates = [...(navigator.languages ?? []), navigator.language];
  for (const tag of candidates) {
    const matched = normalizeLocaleTag(tag);
    if (matched) return matched;
  }
  return "en-US";
}

export function resolveLocale(pref?: string | null): AppLocale {
  return normalizeLocaleTag(pref) ?? detectSystemLocale();
}

function readCachedPreference(): string | null {
  try {
    return typeof localStorage !== "undefined"
      ? localStorage.getItem(LANGUAGE_STORAGE_KEY)
      : null;
  } catch {
    return null;
  }
}

function writeCachedPreference(pref: string) {
  try {
    if (typeof localStorage !== "undefined") {
      localStorage.setItem(LANGUAGE_STORAGE_KEY, pref);
    }
  } catch {
    /* ignore storage errors */
  }
}

const initialLocale = resolveLocale(readCachedPreference());

void i18n.use(initReactI18next).init({
  resources: {
    "zh-CN": { translation: zhCN },
    "zh-TW": { translation: zhTW },
    "en-US": { translation: enUS },
    "ja-JP": { translation: jaJP },
    "ko-KR": { translation: koKR },
    "fr-FR": { translation: frFR },
    "pt-BR": { translation: ptBR },
    "es-ES": { translation: esES },
    "de-DE": { translation: deDE },
    "ru-RU": { translation: ruRU },
  },
  lng: initialLocale,
  fallbackLng: "en-US",
  interpolation: { escapeValue: false },
  returnNull: false,
});

function syncDocumentLang(lang: string) {
  if (typeof document !== "undefined") {
    document.documentElement.lang = lang;
  }
}

syncDocumentLang(i18n.language || initialLocale);
i18n.on("languageChanged", (lng) => {
  syncDocumentLang(lng);
});

export function applyLanguagePreference(pref?: string | null): AppLocale {
  const normalizedPref: LanguagePreference =
    !pref || pref === "system" ? "system" : normalizeLocaleTag(pref) ?? "system";
  writeCachedPreference(normalizedPref);
  const resolved = resolveLocale(normalizedPref);
  if (i18n.language !== resolved) {
    void i18n.changeLanguage(resolved);
  }
  syncDocumentLang(resolved);
  return resolved;
}

export function notifyLanguageChanged() {
  window.dispatchEvent(new Event(LANGUAGE_EVENT));
  emit(LANGUAGE_EVENT).catch(() => {});
}

export function useAppLanguage(settingsLanguage?: string): {
  locale: AppLocale;
  antdLocale: Locale;
} {
  const [locale, setLocale] = useState<AppLocale>(() =>
    resolveLocale(settingsLanguage ?? readCachedPreference())
  );

  useEffect(() => {
    const onChanged = (lng: string) => {
      const next = normalizeLocaleTag(lng) ?? detectSystemLocale();
      setLocale(next);
    };
    i18n.on("languageChanged", onChanged);
    return () => {
      i18n.off("languageChanged", onChanged);
    };
  }, []);

  useEffect(() => {
    if (settingsLanguage === undefined) return;
    const resolved = applyLanguagePreference(settingsLanguage);
    setLocale(resolved);
    if (!settingsLanguage || settingsLanguage === "system") {
      void api.setRuntimeLocale(detectSystemLocale()).catch(() => {});
    }
  }, [settingsLanguage]);

  useEffect(() => {
    let disposed = false;
    const refreshFromBackend = () => {
      void api
        .settings()
        .then((s) => {
          if (disposed) return;
          const resolved = applyLanguagePreference(s.language);
          setLocale(resolved);
        })
        .catch(() => {});
    };
    window.addEventListener(LANGUAGE_EVENT, refreshFromBackend);
    let unlistenLocal: (() => void) | undefined;
    listen(LANGUAGE_EVENT, () => {
      if (!disposed) refreshFromBackend();
    })
      .then((fn) => {
        if (disposed) fn();
        else unlistenLocal = fn;
      })
      .catch(() => {});
    let unlistenBackend: (() => void) | undefined;
    listen("language-changed", () => {
      if (!disposed) refreshFromBackend();
    })
      .then((fn) => {
        if (disposed) fn();
        else unlistenBackend = fn;
      })
      .catch(() => {});
    return () => {
      disposed = true;
      window.removeEventListener(LANGUAGE_EVENT, refreshFromBackend);
      unlistenLocal?.();
      unlistenBackend?.();
    };
  }, []);

  return { locale, antdLocale: ANTD_LOCALES[locale] };
}

export default i18n;
