import { useCallback, useEffect, useRef, useState } from "react";
import { theme as antdTheme, type ThemeConfig } from "antd";
import { emit, listen } from "@tauri-apps/api/event";
import { api, type Settings } from "./api";

export const ACCENTS = ["#0A84FF", "#5E5CE6", "#BF5AF2", "#30D158", "#FF9F0A"];

// Single source of truth for card surfaces: the 订阅池 layout defines the look,
// every Card and hand-rolled panel reuses these values so the app reads as one surface.
export const CARD_RADIUS = 10;
export const CARD_DARK_BG = "rgba(255, 255, 255, 0.045)";
export const CARD_DARK_BORDER = "rgba(255, 255, 255, 0.07)";
export const CARD_LIGHT_BORDER = "rgba(0, 0, 0, 0.06)";
export const SIDEBAR_DARK_BG = "rgba(255, 255, 255, 0.02)";

export function cardSurface(
  dark: boolean,
  highContrast: boolean,
  token: { colorBgElevated: string; colorBorderSecondary: string },
) {
  return {
    background: dark ? CARD_DARK_BG : token.colorBgElevated,
    border: `1px solid ${
      highContrast
        ? token.colorBorderSecondary
        : dark
        ? CARD_DARK_BORDER
        : CARD_LIGHT_BORDER
    }`,
    borderRadius: CARD_RADIUS,
  };
}

export function accentPalette() {
  return ACCENTS;
}

// "Enabled" chip palette (输入 text, image / 已同步): a tinted green rather than
// Ant Design's colorSuccessBg, which reads as a flat block next to the other pills.
export function successPill(dark: boolean) {
  return dark
    ? { background: "rgba(48, 209, 88, 0.14)", color: "#4ADE80" }
    : { background: "rgba(52, 199, 89, 0.12)", color: "#15803D" };
}

export const THEME_EVENT = "providerdock-theme";

export function notifyThemeChanged() {
  window.dispatchEvent(new Event(THEME_EVENT));
  emit(THEME_EVENT).catch(() => {});
}

export const WIDGET_MODE_EVENT = "providerdock-widget-mode";

export function notifyWidgetModeChanged() {
  window.dispatchEvent(new Event(WIDGET_MODE_EVENT));
  emit(WIDGET_MODE_EVENT).catch(() => {});
}

function systemPrefersDark() {
  return (
    typeof window !== "undefined" &&
    !!window.matchMedia &&
    window.matchMedia("(prefers-color-scheme: dark)").matches
  );
}

export function uiMotionEnabled(s: Partial<Settings> | null) {
  return s?.uiAnimations !== false;
}

/** Mirror the 界面动画 setting onto the document root; all motion CSS keys off it. */
export function applyUiMotion(enabled: boolean) {
  if (typeof document === "undefined") return;
  document.documentElement.dataset.uiMotion = enabled ? "on" : "off";
}

export function isDarkMode(s: Partial<Settings> | null) {
  const mode = s?.themeMode ?? "dark";
  if (mode === "dark") return true;
  if (mode === "light") return false;
  return systemPrefersDark();
}

export function resolveAccent(s: Partial<Settings> | null) {
  if (s?.customAccent && s.customAccent.length > 0) return s.customAccent;
  return isDarkMode(s) ? "#0A84FF" : "#007AFF";
}

export function buildThemeConfig(s: Partial<Settings> | null): ThemeConfig {
  const dark = isDarkMode(s);
  const accent = resolveAccent(s);
  const darkPreset = s?.darkPreset ?? "default";
  const lightPreset = s?.lightPreset ?? "default";
  const hc = s?.highContrast ?? false;

  // Background presets map onto Ant Design's neutral surface tokens.
  const bgBase = dark
    ? darkPreset === "oled"
      ? "#000000"
      : darkPreset === "midnight"
      ? "#0F1420"
      : "#141414"
    : lightPreset === "warm"
    ? "#FAF8F5"
    : lightPreset === "pure"
    ? "#FFFFFF"
    : "#F5F5F7";

  return {
    algorithm: dark ? antdTheme.darkAlgorithm : antdTheme.defaultAlgorithm,
    token: {
      colorPrimary: accent,
      colorBgBase: bgBase,
      colorInfo: accent,
      colorSuccess: dark ? "#49AA19" : "#52C41A",
      colorWarning: "#FAAD14",
      colorError: dark ? "#DC4446" : "#FF4D4F",
      borderRadius: 8,
      fontSize: 13,
      motion: uiMotionEnabled(s),
      fontFamily:
        "-apple-system, BlinkMacSystemFont, 'Segoe UI', 'PingFang SC', 'PingFang TC', 'Hiragino Sans', 'Yu Gothic', 'Apple SD Gothic Neo', 'Malgun Gothic', 'Microsoft YaHei', 'Microsoft JhengHei', 'Helvetica Neue', Arial, sans-serif",
      wireframe: false,
      // High contrast tightens text contrast and strengthens borders.
      ...(hc
        ? dark
          ? { colorText: "#FFFFFF", colorTextSecondary: "#C7C7CC", colorTextTertiary: "#AEAEB2", colorBorder: "#545458", colorBorderSecondary: "#48484A" }
          : { colorText: "#000000", colorTextSecondary: "#3A3A3C", colorTextTertiary: "#48484A", colorBorder: "#8E8E93", colorBorderSecondary: "#AEAEB2" }
        : {}),
    },
    components: {
      Layout: {
        headerHeight: 46,
        headerPadding: "0 12px",
        headerBg: dark
          ? darkPreset === "oled"
            ? "#0E0E10"
            : darkPreset === "midnight"
            ? "#161C2C"
            : "#252528"
          : "#FFFFFF",
        siderBg: dark
          ? darkPreset === "oled"
            ? "#0B0B0D"
            : darkPreset === "midnight"
            ? "#141928"
            : "#212124"
          : lightPreset === "warm"
          ? "#F3F0EA"
          : lightPreset === "pure"
          ? "#F7F7F8"
          : "#EBEBF0",
        bodyBg: bgBase,
      },
      Menu: {
        itemBorderRadius: 8,
        itemSelectedBg: accent,
        itemSelectedColor: "#FFFFFF",
        itemHeight: 38,
        iconSize: 16,
        collapsedIconSize: 16,
      },
      // Card surface lives in <SurfaceCard>; Card has no background component token.
      Card: { paddingLG: 16 },
      Table: {
        // Tables sit on the shared card surface: no opaque container/header fill.
        headerBg: "transparent",
        borderColor: dark ? CARD_DARK_BORDER : CARD_LIGHT_BORDER,
        headerSplitColor: dark ? CARD_DARK_BORDER : CARD_LIGHT_BORDER,
      },
      Segmented: {
        trackBg: dark ? "#18181A" : "#E5E5EA",
        itemSelectedBg: dark ? "#3A3A3D" : "#FFFFFF",
        itemSelectedColor: dark ? "#F5F5F7" : "#1D1D1F",
      },
      // Ant Design derives the Slider track/handle from colorPrimaryBorder by default,
      // which visibly darkens the accent compared with Switch and Checkbox.
      Slider: {
        trackBg: accent,
        trackHoverBg: accent,
        handleColor: accent,
        handleActiveColor: accent,
      },
      Button: { primaryShadow: "none", defaultShadow: "none" },
      Statistic: { contentFontSize: 24 },
      Descriptions: { itemPaddingBottom: 12 },
    },
  };
}

export function useThemeSettings() {
  const [settings, setSettings] = useState<Partial<Settings> | null>(null);
  const [darkPref, setDarkPref] = useState(systemPrefersDark());
  const seqRef = useRef(0);
  const disposedRef = useRef(false);

  const refresh = useCallback(async () => {
    const seq = ++seqRef.current;
    try {
      const next = await api.settings();
      if (!disposedRef.current && seq === seqRef.current) {
        setSettings(next);
      }
    } catch {
      /* ignore */
    }
  }, []);

  useEffect(() => {
    disposedRef.current = false;
    refresh();
    let disposed = false;
    let timer: number | undefined;
    const onTheme = () => {
      if (disposed) return;
      if (timer !== undefined) window.clearTimeout(timer);
      timer = window.setTimeout(() => {
        timer = undefined;
        if (!disposed) refresh();
      }, 40);
    };
    window.addEventListener(THEME_EVENT, onTheme);
    let unlisten: (() => void) | undefined;
    listen(THEME_EVENT, onTheme)
      .then((fn) => {
        if (disposed) fn();
        else unlisten = fn;
      })
      .catch(() => {});
    let unlistenBackend: (() => void) | undefined;
    listen("theme-changed", onTheme)
      .then((fn) => {
        if (disposed) fn();
        else unlistenBackend = fn;
      })
      .catch(() => {});
    const mq = window.matchMedia("(prefers-color-scheme: dark)");
    const onMq = () => {
      if (disposed) return;
      setDarkPref(mq.matches);
      onTheme();
    };
    mq.addEventListener?.("change", onMq);
    return () => {
      disposed = true;
      disposedRef.current = true;
      if (timer !== undefined) window.clearTimeout(timer);
      window.removeEventListener(THEME_EVENT, onTheme);
      unlisten?.();
      unlistenBackend?.();
      mq.removeEventListener?.("change", onMq);
    };
  }, [refresh]);

  void darkPref;
  return { settings, refresh, config: buildThemeConfig(settings) };
}

