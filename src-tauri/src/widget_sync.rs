use crate::state::AppInner;
#[cfg(target_os = "macos")]
use crate::snapshot::subscriptions_model;
#[cfg(target_os = "macos")]
use serde_json::{json, Value};
#[cfg(target_os = "macos")]
use std::sync::Arc;

pub type WidgetRefreshFuture = std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>;

#[cfg(target_os = "macos")]
mod macos_bridge {
    use std::ffi::CString;
    use std::os::raw::c_char;

    unsafe extern "C" {
        fn providerdock_sync_widget_state(json_ptr: *const c_char);
        fn providerdock_start_widget_refresh_listener(cb: extern "C" fn());
    }

    pub fn sync_json(json_str: &str) {
        if let Ok(c_str) = CString::new(json_str) {
            unsafe {
                providerdock_sync_widget_state(c_str.as_ptr());
            }
        }
    }

    pub fn start_listener(cb: extern "C" fn()) {
        unsafe {
            providerdock_start_widget_refresh_listener(cb);
        }
    }
}

pub fn sync_widget_state(app: &AppInner) {
    #[cfg(target_os = "macos")]
    {
        let subs = subscriptions_model(app);
        let quota_display_mode =
            crate::settings::get_setting(app, "quotaDisplayMode").unwrap_or_else(|| "used".to_string());
        let widget_bar_width_style = crate::settings::get_setting(app, "widgetBarWidthStyle")
            .unwrap_or_else(|| "fullWidth".to_string());
        let widget_sub_order: Vec<String> = crate::settings::get_setting(app, "widgetSubOrder")
            .and_then(|raw| serde_json::from_str::<Vec<String>>(&raw).ok())
            .unwrap_or_default();
        let widget_sub_selected: Option<Vec<String>> = crate::settings::get_setting(app, "widgetSubSelected")
            .and_then(|raw| serde_json::from_str::<Vec<String>>(&raw).ok());
        let mut items: Vec<Value> = Vec::new();
        for s in subs {
            let show = s
                .get("showInFloating")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            let qmode = s
                .get("quotaMode")
                .and_then(|v| v.as_str())
                .unwrap_or("balance");
            if !show || qmode == "none" {
                continue;
            }
            // widgetSubSelected 保存的是被取消勾选（排除）的订阅 id 列表；
            // 空数组表示全部选中，新增订阅默认勾选。
            if let Some(selected) = widget_sub_selected.as_ref() {
                let id = s.get("id").and_then(|v| v.as_str()).unwrap_or_default();
                if selected.iter().any(|x| x == id) {
                    continue;
                }
            }
            let windows = if qmode == "balance" {
                json!([])
            } else {
                s.get("windows").cloned().unwrap_or_else(|| json!([]))
            };
            items.push(json!({
                "id": s.get("id").and_then(|v| v.as_str()).unwrap_or_default(),
                "providerId": s.get("providerId").and_then(|v| v.as_str()).unwrap_or_default(),
                "name": s.get("name").and_then(|v| v.as_str()).unwrap_or_default(),
                "quotaMode": qmode,
                "refreshIntervalMinutes": s.get("refreshIntervalMinutes").and_then(|v| v.as_i64()).unwrap_or(15),
                "balanceText": s.get("balanceText").and_then(|v| v.as_str()).unwrap_or_default(),
                "windows": windows,
                "cardMetrics": s.get("cardMetrics").cloned().unwrap_or_else(|| json!([])),
            }));
        }
        if !widget_sub_order.is_empty() {
            items.sort_by_key(|item| {
                let id = item.get("id").and_then(|v| v.as_str()).unwrap_or_default();
                widget_sub_order
                    .iter()
                    .position(|x| x == id)
                    .unwrap_or(usize::MAX)
            });
        }
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        let float_visible = crate::settings::get_setting(app, "floatVisible")
            .map(|v| v == "true")
            .unwrap_or(true);
        let payload = json!({
            "updatedAtEpochMs": now_ms,
            "quotaDisplayMode": quota_display_mode,
            "widgetBarWidthStyle": widget_bar_width_style,
            "floatVisible": float_visible,  // New field: sync float widget visibility
            "items": items,
        });
        macos_bridge::sync_json(&payload.to_string());
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = app;
    }
}

#[cfg(target_os = "macos")]
type WidgetRefreshHandler = Arc<dyn Fn() -> WidgetRefreshFuture + Send + Sync>;

#[cfg(target_os = "macos")]
static REFRESH_HANDLER: std::sync::OnceLock<WidgetRefreshHandler> = std::sync::OnceLock::new();

#[cfg(target_os = "macos")]
static REFRESH_IN_FLIGHT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
#[cfg(target_os = "macos")]
static LAST_REFRESH_EPOCH_SECS: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);

#[cfg(target_os = "macos")]
extern "C" fn on_widget_refresh_requested() {
    use std::sync::atomic::Ordering;
    let now_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let last = LAST_REFRESH_EPOCH_SECS.load(Ordering::Relaxed);
    if now_secs.saturating_sub(last) < 10 {
        return;
    }
    if REFRESH_IN_FLIGHT
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return;
    }
    LAST_REFRESH_EPOCH_SECS.store(now_secs, Ordering::Relaxed);
    if let Some(handler) = REFRESH_HANDLER.get().cloned() {
        tauri::async_runtime::spawn(async move {
            struct Guard;
            impl Drop for Guard {
                fn drop(&mut self) {
                    REFRESH_IN_FLIGHT.store(false, std::sync::atomic::Ordering::SeqCst);
                }
            }
            let _guard = Guard;
            handler().await;
        });
    } else {
        REFRESH_IN_FLIGHT.store(false, Ordering::SeqCst);
    }
}

pub fn init_widget_refresh_listener(
    on_refresh: impl Fn() -> WidgetRefreshFuture + Send + Sync + 'static,
) {
    #[cfg(target_os = "macos")]
    {
        let _ = REFRESH_HANDLER.set(Arc::new(on_refresh));
        macos_bridge::start_listener(on_widget_refresh_requested);
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = on_refresh;
    }
}
