import { Avatar, Card, theme, type CardProps } from "antd";
import { useIcon } from "./Icon";
import { useApp } from "./store";
import { cardSurface, isDarkMode } from "./theme";

/**
 * Card with the 订阅池 surface — the one card look used across every page.
 * Ant Design's Card has no component-level background token, so pages share this
 * wrapper instead of re-declaring the colour themselves.
 */
export function SurfaceCard({ style, ...rest }: CardProps) {
  const { settings } = useApp();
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
