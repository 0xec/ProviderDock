import type { ReactNode } from "react";
import { Flex, Typography, theme as antdTheme } from "antd";
import { useSnapshot } from "../../store";
import { CARD_DARK_BORDER, CARD_LIGHT_BORDER, SIDEBAR_DARK_BG, cardSurface, isDarkMode } from "../../theme";

const { Text } = Typography;

export function useMacSurface() {
  const { settings } = useSnapshot();
  const { token } = antdTheme.useToken();
  const dark = isDarkMode(settings);
  const borderColor = settings.highContrast
    ? token.colorBorderSecondary
    : dark
    ? CARD_DARK_BORDER
    : CARD_LIGHT_BORDER;

  return {
    dark,
    token,
    borderColor,
    groupStyle: {
      ...cardSurface(dark, !!settings.highContrast, token),
      boxShadow: "none",
    },
    pillBg: dark ? "rgba(255, 255, 255, 0.08)" : "rgba(0, 0, 0, 0.05)",
    sidebarBg: dark ? SIDEBAR_DARK_BG : token.colorBgElevated,
  };
}

export function MacSection({
  title,
  extra,
  children,
}: {
  title?: string;
  extra?: ReactNode;
  children: ReactNode;
}) {
  return (
    <Flex vertical gap={6}>
      {(title || extra) && (
        <Flex align="center" justify="space-between" style={{ padding: "0 4px", minHeight: 24 }}>
          {title ? (
            <Text type="secondary" style={{ fontSize: 12, fontWeight: 500 }}>
              {title}
            </Text>
          ) : (
            <span />
          )}
          {extra}
        </Flex>
      )}
      {children}
    </Flex>
  );
}

export function MacFormRow({
  label,
  last = false,
  children,
}: {
  label: string;
  last?: boolean;
  children: ReactNode;
}) {
  const { borderColor } = useMacSurface();
  return (
    <Flex
      align="center"
      justify="space-between"
      gap={16}
      style={{
        padding: "7px 14px",
        minHeight: 38,
        borderBottom: last ? "none" : `1px solid ${borderColor}`,
      }}
    >
      <Text style={{ fontSize: 13, flexShrink: 0 }}>{label}</Text>
      <div style={{ flex: 1, display: "flex", justifyContent: "flex-end", minWidth: 0 }}>
        {children}
      </div>
    </Flex>
  );
}
