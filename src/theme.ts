import { useCallback, useEffect, useState } from "react";
import { theme as antdTheme, type ThemeConfig } from "antd";
import { api, type Settings } from "./api";

export const ACCENTS = ["#0A84FF", "#5E5CE6", "#BF5AF2", "#30D158", "#FF9F0A"];

export function accentPalette() {
  return ACCENTS;
}

export const THEME_EVENT = "providerdock-theme";

export function notifyThemeChanged() {
  window.dispatchEvent(new Event(THEME_EVENT));
}

export const WIDGET_MODE_EVENT = "providerdock-widget-mode";

export function notifyWidgetModeChanged() {
  window.dispatchEvent(new Event(WIDGET_MODE_EVENT));
}

function systemPrefersDark() {
  return (
    typeof window !== "undefined" &&
    !!window.matchMedia &&
    window.matchMedia("(prefers-color-scheme: dark)").matches
  );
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
      fontFamily:
        "-apple-system, BlinkMacSystemFont, 'Segoe UI', 'PingFang SC', 'Microsoft YaHei', 'Helvetica Neue', Arial, sans-serif",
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
      Card: { paddingLG: 16 },
      Table: { headerBg: dark ? "#1F1F1F" : "#FAFAFA" },
      Segmented: {
        trackBg: dark ? "#18181A" : "#E5E5EA",
        itemSelectedBg: dark ? "#3A3A3D" : "#FFFFFF",
        itemSelectedColor: dark ? "#F5F5F7" : "#1D1D1F",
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

  const refresh = useCallback(async () => {
    try {
      setSettings(await api.settings());
    } catch {
      /* ignore */
    }
  }, []);

  useEffect(() => {
    refresh();
    const onTheme = () => refresh();
    window.addEventListener(THEME_EVENT, onTheme);
    const mq = window.matchMedia("(prefers-color-scheme: dark)");
    const onMq = () => {
      setDarkPref(mq.matches);
      refresh();
    };
    mq.addEventListener?.("change", onMq);
    return () => {
      window.removeEventListener(THEME_EVENT, onTheme);
      mq.removeEventListener?.("change", onMq);
    };
  }, [refresh]);

  void darkPref;
  return { settings, refresh, config: buildThemeConfig(settings) };
}

