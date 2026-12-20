import { Avatar, Card, theme, type CardProps } from "antd";
import { type CSSProperties, type ReactNode } from "react";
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
  const trimmed = color.trim();
  const hexShort = /^#([0-9a-fA-F]{3})$/.exec(trimmed);
  if (hexShort) {
    const [r, g, b] = hexShort[1].split("");
    return `#${r}${r}${g}${g}${b}${b}`;
  }
  if (/^#[0-9a-fA-F]{6}$/.test(trimmed)) {
    return trimmed;
  }
  const m = /^rgba?\(([^)]+)\)$/i.exec(trimmed);
  if (!m) return color;
  const parts = m[1].split(",").map((p) => parseFloat(p.trim()));
  if (parts.length < 3 || parts.slice(0, 3).some((n) => !Number.isFinite(n))) {
    return color;
  }
  const rawAlpha = parts.length > 3 ? parts[3] : 1;
  const alpha = Number.isFinite(rawAlpha) ? Math.max(0, Math.min(1, rawAlpha)) : 1;
  const bgHex = /^#([0-9a-fA-F]{3})$/.test(backdrop.trim())
    ? "#" + backdrop.trim().slice(1).split("").map((c) => c + c).join("")
    : /^#[0-9a-fA-F]{6}$/.test(backdrop.trim())
    ? backdrop.trim()
    : "#141414";
  const bg = [1, 3, 5].map((i) => parseInt(bgHex.slice(i, i + 2), 16));
  const rgb = [0, 1, 2].map((i) => {
    const mixed = Math.round(parts[i] * alpha + bg[i] * (1 - alpha));
    return Math.max(0, Math.min(255, mixed));
  });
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
 * Sidebar that stays mounted while closed and animates its width between
 * expanded and collapsed. Closing sets `inert` so hidden controls are not
 * focusable; the transition duration collapses to 0 when 界面动画 is off.
 */
export function CollapsibleSidebar({
  open,
  width,
  children,
}: {
  open: boolean;
  width: number;
  children: ReactNode;
}) {
  return (
    <div
      className="ui-sidebar"
      style={{ width: open ? width : 0 }}
      aria-hidden={!open}
      inert={!open}
    >
      <div style={{ width, height: "100%" }}>{children}</div>
    </div>
  );
}

/**
 * Vertical collapse/expand driven by CSS grid rows (0fr → 1fr), keeping the
 * children mounted so both directions animate.
 */
export function Collapsible({
  open,
  children,
  style,
}: {
  open: boolean;
  children: ReactNode;
  style?: CSSProperties;
}) {
  return (
    <div
      className="ui-collapse"
      data-open={open}
      aria-hidden={!open}
      inert={!open}
      style={style}
    >
      <div>{children}</div>
    </div>
  );
}

/** Inline custom property consumed by `.ui-list-item` for its stagger delay. */
export function staggerDelay(index: number): CSSProperties {
  return { "--ui-index": Math.min(index, 10) } as CSSProperties;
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
    color === "currentColor" || /^rgba?\(/i.test(color.trim())
      ? toHex(color === "currentColor" ? token.colorText : color, token.colorBgBase)
      : color;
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
