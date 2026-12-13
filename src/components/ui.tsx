import { Avatar, Card, theme, type CardProps } from "antd";
import type { CSSProperties, ReactNode } from "react";
import { useIcon } from "./Icon";
import { useSnapshot } from "../store";
import { cardSurface, isDarkMode, successPill } from "../theme";

/**
 * Card with the 订阅池 surface — the one card look used across every page.
 * Ant Design's Card has no component-level background token, so pages share this
 * wrapper instead of re-declaring the colour themselves.
 */
export function SurfaceCard({ style, ...rest }: CardProps) {
  const { settings } = useSnapshot();
  const { token } = theme.useToken();
  return (
    <Card
      {...rest}
      style={{
        ...cardSurface(isDarkMode(settings), !!settings.highContrast, token),
        ...style,
      }}
    />
  );
}

// Ant Design's semantic text tokens are rgba() strings, which cannot be
// embedded in an SVG data URI as a paint value — flatten to #rrggbb.
export function toHex(color: string, backdrop: string): string {
  const m = /^rgba?\(([^)]+)\)$/.exec(color.trim());
  if (!m) return color;
  const parts = m[1].split(",").map((p) => parseFloat(p.trim()));
  const alpha = parts.length > 3 ? parts[3] : 1;
  const bg = [1, 3, 5].map((i) => parseInt(backdrop.slice(i, i + 2), 16));
  const rgb = [0, 1, 2].map((i) => Math.round(parts[i] * alpha + bg[i] * (1 - alpha)));
  return "#" + rgb.map((v) => v.toString(16).padStart(2, "0")).join("");
}

// The app's one inline label chip (模型数量、已同步、版本号等). Kept as a plain
// <span> rather than Ant Design's Tag so every page shares the same pill shape.
export function Pill({
  children,
  tone = "neutral",
  style,
}: {
  children: ReactNode;
  tone?: "neutral" | "success" | "accent";
  style?: CSSProperties;
}) {
  const { token } = theme.useToken();
  const { settings } = useSnapshot();
  const palette = {
    neutral: { background: token.colorFillSecondary, color: token.colorTextSecondary },
    success: successPill(isDarkMode(settings)),
    accent: { background: token.colorPrimaryBg, color: token.colorPrimary },
  }[tone];
  return (
    <span
      style={{
        display: "inline-flex",
        alignItems: "center",
        gap: 4,
        padding: "1px 8px",
        borderRadius: 999,
        fontSize: 11,
        fontWeight: 500,
        lineHeight: "18px",
        flexShrink: 0,
        whiteSpace: "nowrap",
        ...palette,
        ...style,
      }}
    >
      {children}
    </span>
  );
}

/**
 * Brand icon avatar backed by the bundled provider/agent SVG, rendered through
 * Ant Design's Avatar so it inherits the design system's sizing and shape.
 */
export function BrandAvatar({
  name,
  glyph,
  color,
  size = 32,
  shape = "square",
}: {
  name: string;
  glyph?: string;
  color: string;
  size?: number;
  shape?: "square" | "circle";
}) {
  const { token } = theme.useToken();
  // An SVG data URI cannot inherit `currentColor`, so resolve it to the
  // design system's text colour before substituting it into the markup.
  const resolved =
    color === "currentColor" ? toHex(token.colorText, token.colorBgBase) : color;
  const src = useIcon(name, resolved);
  if (src) {
    return <Avatar shape={shape} size={size} src={src} alt={name} />;
  }
  return (
    <Avatar shape={shape} size={size} style={{ color: resolved, fontWeight: 600 }}>
      {glyph ?? "◆"}
    </Avatar>
  );
}
