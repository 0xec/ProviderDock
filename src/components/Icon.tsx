import { useEffect, useState } from "react";
import { api } from "../api";

const cache = new Map<string, string>();
const pending = new Map<string, Promise<string>>();

export function useIcon(name: string, color: string) {
  const key = `${name}|${color}`;
  const [src, setSrc] = useState(cache.get(key) ?? "");

  useEffect(() => {
    if (!name) {
      setSrc("");
      return;
    }
    const cached = cache.get(key);
    if (cached !== undefined) {
      setSrc(cached);
      return;
    }
    setSrc("");
    let alive = true;
    let p = pending.get(key);
    if (!p) {
      p = api
        .iconDataUri(name, color)
        .then((v) => {
          cache.set(key, v);
          return v;
        })
        .finally(() => {
          pending.delete(key);
        });
      pending.set(key, p);
    }
    p.then((v) => {
      if (alive) setSrc(v);
    }).catch(() => {});
    return () => {
      alive = false;
    };
  }, [key, name, color]);

  return src;
}

export function Icon({
  name,
  color,
  size = 18,
  glyph,
}: {
  name: string;
  color: string;
  size?: number;
  glyph?: string;
}) {
  const src = useIcon(name, color);
  if (src) {
    return (
      <img
        src={src}
        width={size}
        height={size}
        style={{ display: "block", objectFit: "contain" }}
        alt=""
      />
    );
  }
  if (glyph) {
    return (
      <span
        style={{
          fontSize: size,
          lineHeight: 1,
          color,
          fontWeight: 600,
          display: "inline-flex",
          alignItems: "center",
          justifyContent: "center",
        }}
      >
        {glyph}
      </span>
    );
  }
  return null;
}
