import type React from "react";

export function renderHighlightedText(
  text: string,
  query: string,
  highlightStyle: React.CSSProperties
) {
  const q = query.trim();
  if (!q) return text;
  const lowerText = text.toLowerCase();
  const lowerQuery = q.toLowerCase();
  const firstIdx = lowerText.indexOf(lowerQuery);
  if (firstIdx === -1) return text;

  const parts: React.ReactNode[] = [];
  let cursor = 0;
  let matchIdx = firstIdx;
  while (matchIdx !== -1) {
    if (matchIdx > cursor) {
      parts.push(text.slice(cursor, matchIdx));
    }
    parts.push(
      <mark key={matchIdx} style={highlightStyle}>
        {text.slice(matchIdx, matchIdx + q.length)}
      </mark>
    );
    cursor = matchIdx + q.length;
    matchIdx = lowerText.indexOf(lowerQuery, cursor);
  }
  if (cursor < text.length) {
    parts.push(text.slice(cursor));
  }
  return <>{parts}</>;
}
