//! Real-time output token throughput tracking for the local routing gateway.
//!
//! Uses a sliding time window over recent streaming delta estimates, with a
//! fallback backfill path for buffered (non-streaming) responses or streams
//! that reported usage without emitting parseable delta text.

use serde_json::Value;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tokio::sync::Notify;

const WINDOW_SECS: f64 = 2.0;
const MIN_SPAN_SECS: f64 = 1.0;
const WINDOW: Duration = Duration::from_millis(2000);
const COALESCE_BUCKET: Duration = Duration::from_millis(20);
const BUFFERED_CHUNK_TOKEN_THRESHOLD: f64 = 50.0;
const BUFFERED_CHUNK_GAP_SECS: f64 = 0.5;
const SYNTHETIC_SLICES: usize = 4;

#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpeedSnapshot {
    pub tps: u64,
    pub has_samples: bool,
}

#[derive(Default)]
struct SpeedInner {
    samples: Vec<(Instant, f64)>,
    active_since: Option<Instant>,
}

impl SpeedInner {
    fn prune(&mut self, now: Instant) {
        self.samples
            .retain(|(ts, _)| now.saturating_duration_since(*ts) < WINDOW);
        if self.samples.is_empty() {
            self.active_since = None;
        }
    }
}

pub struct TokenSpeedTracker {
    inner: Mutex<SpeedInner>,
    activity: Notify,
    config: Notify,
}

impl Default for TokenSpeedTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl TokenSpeedTracker {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(SpeedInner::default()),
            activity: Notify::new(),
            config: Notify::new(),
        }
    }

    pub fn record_stream_tokens(&self, tokens: f64, gap: Duration) {
        self.record_stream_tokens_at(tokens, gap, Instant::now());
    }

    pub(crate) fn record_stream_tokens_at(&self, tokens: f64, gap: Duration, now: Instant) {
        if !tokens.is_finite() || tokens <= 0.0 {
            return;
        }
        let gap_secs = gap.as_secs_f64();
        if tokens > BUFFERED_CHUNK_TOKEN_THRESHOLD && gap_secs >= BUFFERED_CHUNK_GAP_SECS {
            let tps = (tokens / gap_secs).round() as i64;
            let dur_ms = gap.as_millis().min(i64::MAX as u128) as i64;
            self.record_completed_rate_at(tps, dur_ms, now);
            return;
        }
        if let Ok(mut inner) = self.inner.lock() {
            inner.prune(now);
            inner.active_since = inner.active_since.or(Some(now));
            if let Some(last) = inner.samples.last_mut() {
                if last.0 <= now && now.saturating_duration_since(last.0) <= COALESCE_BUCKET {
                    last.1 += tokens;
                    self.activity.notify_one();
                    return;
                }
            }
            inner.samples.push((now, tokens));
        }
        self.activity.notify_one();
    }

    pub fn record_completed_rate(&self, tps: i64, duration_ms: i64) {
        self.record_completed_rate_at(tps, duration_ms, Instant::now());
    }

    pub(crate) fn record_completed_rate_at(&self, tps: i64, duration_ms: i64, now: Instant) {
        if tps <= 0 {
            return;
        }
        let dur_secs = (duration_ms.max(1) as f64 / 1000.0).clamp(MIN_SPAN_SECS, WINDOW_SECS);
        let start = now
            .checked_sub(Duration::from_secs_f64(dur_secs))
            .unwrap_or(now);
        let slice_tokens = (tps as f64 * dur_secs) / SYNTHETIC_SLICES as f64;
        if let Ok(mut inner) = self.inner.lock() {
            inner.active_since = Some(match inner.active_since {
                Some(prev) => prev.min(start),
                None => start,
            });
            for i in 1..=SYNTHETIC_SLICES {
                let offset_secs = dur_secs * (i as f64 / SYNTHETIC_SLICES as f64);
                let ts = start + Duration::from_secs_f64(offset_secs);
                inner.samples.push((ts, slice_tokens));
            }
            inner.prune(now);
        }
        self.activity.notify_one();
    }

    #[cfg(any(target_os = "macos", test))]
    pub fn snapshot(&self) -> SpeedSnapshot {
        self.snapshot_at(Instant::now())
    }

    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn snapshot_at(&self, now: Instant) -> SpeedSnapshot {
        let Ok(mut inner) = self.inner.lock() else {
            return SpeedSnapshot {
                tps: 0,
                has_samples: false,
            };
        };
        inner.prune(now);
        if inner.samples.is_empty() {
            inner.active_since = None;
            return SpeedSnapshot {
                tps: 0,
                has_samples: false,
            };
        }
        let active_since = inner.active_since.unwrap_or(now);
        let span = now
            .saturating_duration_since(active_since)
            .as_secs_f64()
            .clamp(MIN_SPAN_SECS, WINDOW_SECS);
        let sum: f64 = inner.samples.iter().map(|(_, t)| *t).sum();
        let tps = (sum / span).round().max(0.0) as u64;
        SpeedSnapshot {
            tps,
            has_samples: true,
        }
    }

    pub fn notify_config_changed(&self) {
        self.config.notify_one();
    }

    #[cfg(any(target_os = "macos", test))]
    pub async fn notified_activity(&self) {
        self.activity.notified().await;
    }

    #[cfg(any(target_os = "macos", test))]
    pub async fn notified_config(&self) {
        self.config.notified().await;
    }
}

#[cfg(any(target_os = "macos", test))]
pub fn format_tray_speed(tps: u64) -> String {
    if tps >= 1000 {
        format!("{:.1}k tok/s", tps as f64 / 1000.0)
    } else {
        format!("{tps} tok/s")
    }
}

pub fn estimate_text_tokens(text: &str) -> f64 {
    let mut total = 0.0;
    for ch in text.chars() {
        if ch.is_ascii() {
            total += 0.25;
        } else {
            total += 0.65;
        }
    }
    total
}

/// Extract estimated output token deltas from a parsed SSE JSON event across
/// Anthropic, OpenAI Responses, and OpenAI Chat Completions formats.
pub fn estimate_sse_json_tokens(obj: &Value) -> f64 {
    let mut total = 0.0;
    if let Some(ev_type) = obj.get("type").and_then(|v| v.as_str()) {
        match ev_type {
            "content_block_delta" => {
                if let Some(delta) = obj.get("delta") {
                    for key in ["thinking", "text", "partial_json"] {
                        if let Some(s) = delta.get(key).and_then(|v| v.as_str()) {
                            total += estimate_text_tokens(s);
                        }
                    }
                }
                return total;
            }
            "response.output_text.delta"
            | "response.reasoning_text.delta"
            | "response.reasoning_summary_text.delta"
            | "response.function_call_arguments.delta" => {
                if let Some(s) = obj.get("delta").and_then(|v| v.as_str()) {
                    total += estimate_text_tokens(s);
                }
                return total;
            }
            _ => {}
        }
    }
    if let Some(choices) = obj.get("choices").and_then(|v| v.as_array()) {
        for ch in choices {
            let Some(delta) = ch.get("delta") else {
                continue;
            };
            let reasoning = delta
                .get("reasoning_content")
                .and_then(|v| v.as_str())
                .or_else(|| delta.get("reasoning").and_then(|v| v.as_str()));
            if let Some(s) = reasoning {
                total += estimate_text_tokens(s);
            }
            if let Some(s) = delta.get("content").and_then(|v| v.as_str()) {
                total += estimate_text_tokens(s);
            }
            if let Some(tcs) = delta.get("tool_calls").and_then(|v| v.as_array()) {
                for tc in tcs {
                    if let Some(args) = tc
                        .get("function")
                        .and_then(|f| f.get("arguments"))
                        .and_then(|v| v.as_str())
                    {
                        total += estimate_text_tokens(args);
                    }
                }
            }
        }
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn idle_snapshot_is_zero_without_samples() {
        let tracker = TokenSpeedTracker::new();
        let now = Instant::now();
        assert_eq!(
            tracker.snapshot_at(now),
            SpeedSnapshot {
                tps: 0,
                has_samples: false
            }
        );
    }

    #[test]
    fn ignores_non_finite_and_non_positive_samples() {
        let tracker = TokenSpeedTracker::new();
        let now = Instant::now();
        tracker.record_stream_tokens_at(0.0, Duration::from_millis(100), now);
        tracker.record_stream_tokens_at(-5.0, Duration::from_millis(100), now);
        tracker.record_stream_tokens_at(f64::NAN, Duration::from_millis(100), now);
        tracker.record_stream_tokens_at(f64::INFINITY, Duration::from_millis(100), now);
        tracker.record_completed_rate_at(0, 1000, now);
        tracker.record_completed_rate_at(-10, 1000, now);
        assert_eq!(
            tracker.snapshot_at(now),
            SpeedSnapshot {
                tps: 0,
                has_samples: false
            }
        );
    }

    #[test]
    fn steady_stream_ramps_and_decays_to_zero() {
        let tracker = TokenSpeedTracker::new();
        let t0 = Instant::now();
        // 40 tokens/sec over 2.0 seconds (10 tokens every 250ms, starting at t0).
        for i in 0..=8 {
            tracker.record_stream_tokens_at(
                10.0,
                Duration::from_millis(250),
                t0 + Duration::from_millis(i * 250),
            );
        }
        // At t0 + 2.0s, window [t0 + 0ms, t0 + 2000ms) keeps samples 1..=8 (80 tokens / 2.0s = 40).
        let snap = tracker.snapshot_at(t0 + Duration::from_millis(2000));
        assert!(snap.has_samples);
        assert_eq!(snap.tps, 40);

        // After 2 seconds of silence from last sample (t0 + 4.0s), decays to 0.
        let decayed = tracker.snapshot_at(t0 + Duration::from_millis(4000));
        assert_eq!(
            decayed,
            SpeedSnapshot {
                tps: 0,
                has_samples: false
            }
        );
    }

    #[test]
    fn coalesces_samples_within_20ms_bucket() {
        let tracker = TokenSpeedTracker::new();
        let t0 = Instant::now();
        tracker.record_stream_tokens_at(10.0, Duration::from_millis(5), t0);
        tracker.record_stream_tokens_at(
            15.0,
            Duration::from_millis(10),
            t0 + Duration::from_millis(10),
        );
        {
            let inner = tracker.inner.lock().unwrap();
            assert_eq!(inner.samples.len(), 1);
            assert!((inner.samples[0].1 - 25.0).abs() < f64::EPSILON);
        }
        let snap = tracker.snapshot_at(t0 + Duration::from_millis(10));
        assert!(snap.has_samples);
        assert_eq!(snap.tps, 25);
    }

    #[test]
    fn buffered_chunk_protection_spreads_tokens_over_gap() {
        let tracker = TokenSpeedTracker::new();
        let t0 = Instant::now();
        // 100 tokens arriving after a 2.0s gap => smoothed rate of 50 tok/s, not 100 tok/s.
        tracker.record_stream_tokens_at(100.0, Duration::from_secs(2), t0 + Duration::from_secs(2));
        let snap = tracker.snapshot_at(t0 + Duration::from_secs(2));
        assert!(snap.has_samples);
        assert_eq!(snap.tps, 50);
    }

    #[test]
    fn completed_rate_backfills_and_decays() {
        let tracker = TokenSpeedTracker::new();
        let t0 = Instant::now();
        let now = t0 + Duration::from_secs(5);
        tracker.record_completed_rate_at(80, 1500, now);
        let snap = tracker.snapshot_at(now);
        assert!(snap.has_samples);
        assert_eq!(snap.tps, 80);

        // Once 2s pass, all synthetic slices expire.
        let later = tracker.snapshot_at(now + Duration::from_secs(2));
        assert_eq!(
            later,
            SpeedSnapshot {
                tps: 0,
                has_samples: false
            }
        );
    }

    #[test]
    fn concurrent_streams_sum_throughput() {
        let tracker = TokenSpeedTracker::new();
        let t0 = Instant::now();
        for i in 0..=8 {
            let ts = t0 + Duration::from_millis(i * 250);
            // Stream A: 10 tok / 250ms = 40 tok/s
            tracker.record_stream_tokens_at(10.0, Duration::from_millis(250), ts);
            // Stream B: 15 tok / 250ms = 60 tok/s
            tracker.record_stream_tokens_at(15.0, Duration::from_millis(250), ts);
        }
        let snap = tracker.snapshot_at(t0 + Duration::from_millis(2000));
        assert!(snap.has_samples);
        assert_eq!(snap.tps, 100);
    }

    #[test]
    fn format_tray_speed_handles_unit_thresholds() {
        assert_eq!(format_tray_speed(0), "0 tok/s");
        assert_eq!(format_tray_speed(42), "42 tok/s");
        assert_eq!(format_tray_speed(999), "999 tok/s");
        assert_eq!(format_tray_speed(1000), "1.0k tok/s");
        assert_eq!(format_tray_speed(1250), "1.2k tok/s");
        assert_eq!(format_tray_speed(1260), "1.3k tok/s");
    }

    #[test]
    fn estimates_tokens_for_ascii_and_unicode() {
        assert!((estimate_text_tokens("abcd") - 1.0).abs() < 1e-6);
        assert!((estimate_text_tokens("你好") - 1.3).abs() < 1e-6);
        assert!((estimate_text_tokens("") - 0.0).abs() < 1e-6);
    }

    #[test]
    fn estimates_sse_json_tokens_for_all_protocols() {
        // Anthropic
        let anth_text = json!({
            "type": "content_block_delta",
            "delta": { "type": "text_delta", "text": "hello world!" }
        });
        assert!((estimate_sse_json_tokens(&anth_text) - 3.0).abs() < 1e-6);

        let anth_think = json!({
            "type": "content_block_delta",
            "delta": { "type": "thinking_delta", "thinking": "abcd" }
        });
        assert!((estimate_sse_json_tokens(&anth_think) - 1.0).abs() < 1e-6);

        let anth_tool = json!({
            "type": "content_block_delta",
            "delta": { "type": "input_json_delta", "partial_json": "{\"a\":123}" }
        });
        assert!((estimate_sse_json_tokens(&anth_tool) - 2.25).abs() < 1e-6);

        // OpenAI Responses
        let resp_text = json!({
            "type": "response.output_text.delta",
            "delta": "12345678"
        });
        assert!((estimate_sse_json_tokens(&resp_text) - 2.0).abs() < 1e-6);

        let resp_think = json!({
            "type": "response.reasoning_summary_text.delta",
            "delta": "中文"
        });
        assert!((estimate_sse_json_tokens(&resp_think) - 1.3).abs() < 1e-6);

        let resp_tool = json!({
            "type": "response.function_call_arguments.delta",
            "delta": "abcd"
        });
        assert!((estimate_sse_json_tokens(&resp_tool) - 1.0).abs() < 1e-6);

        // OpenAI Chat
        let chat_ev = json!({
            "choices": [{
                "delta": {
                    "reasoning_content": "abcd",
                    "content": "efgh",
                    "tool_calls": [{ "function": { "arguments": "ijkl" } }]
                }
            }]
        });
        assert!((estimate_sse_json_tokens(&chat_ev) - 3.0).abs() < 1e-6);

        // OpenAI Chat fallback `reasoning` field
        let chat_reasoning_fallback = json!({
            "choices": [{
                "delta": { "reasoning": "abcd" }
            }]
        });
        assert!((estimate_sse_json_tokens(&chat_reasoning_fallback) - 1.0).abs() < 1e-6);

        // Usage-only event yields 0
        let usage_only = json!({
            "type": "message_delta",
            "usage": { "output_tokens": 50 }
        });
        assert_eq!(estimate_sse_json_tokens(&usage_only), 0.0);
    }
}
