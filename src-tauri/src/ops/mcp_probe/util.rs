//! Shared text helpers for probe diagnostics.

pub(super) fn compact_snippet(s: &str) -> String {
    let single_line = s
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" | ");
    let mut out = String::new();
    for ch in single_line.chars().take(180) {
        out.push(ch);
    }
    if single_line.chars().count() > 180 {
        out.push_str("...");
    }
    out
}
