//! Native Windows taskbar token-speed indicator.
//!
//! Embeds a transparent, layered Win32 child window inside `Shell_TrayWnd`
//! immediately to the left of `TrayNotifyWnd` (the same approach used by
//! TrafficMonitor and ProxyDeck on Windows 11), automatically shifting left
//! past any other visible third-party taskbar child windows so multiple tools
//! do not overlap.

#[cfg(windows)]
mod platform {
    use std::cell::Cell;
    use std::collections::VecDeque;
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, AtomicU64, Ordering};
    use std::sync::{Mutex, OnceLock};
    use std::thread;
    use std::time::{Duration, Instant};

    use tauri::AppHandle;
    use windows::core::{w, BOOL, PCWSTR};
    use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
    use windows::Win32::Graphics::Gdi::{
        CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject, DrawTextW,
        GetDC, ReleaseDC, ScreenToClient, SelectObject, SetBkMode, SetTextColor, AC_SRC_ALPHA,
        AC_SRC_OVER, ANTIALIASED_QUALITY, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION,
        CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, DIB_RGB_COLORS, DT_NOPREFIX,
        DT_RIGHT, DT_SINGLELINE, DT_VCENTER, FONT_CHARSET, FONT_CLIP_PRECISION,
        FONT_OUTPUT_PRECISION, FONT_QUALITY, FW_NORMAL, FW_SEMIBOLD, HBITMAP, HFONT, HGDIOBJ,
        OUT_DEFAULT_PRECIS, TRANSPARENT,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE,
    };
    use windows::Win32::UI::HiDpi::GetDpiForWindow;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, EnumChildWindows,
        FindWindowExW, FindWindowW, GetClassNameW, GetMessageW, GetParent, GetWindowLongW,
        GetWindowRect, IsWindow, IsWindowVisible, KillTimer, LoadCursorW, PostMessageW,
        PostQuitMessage, RegisterClassExW, RegisterWindowMessageW, SetParent, SetTimer,
        SetWindowLongW, SetWindowPos, ShowWindow, TranslateMessage, UpdateLayeredWindow,
        GWL_STYLE, HWND_TOP, HWND_TOPMOST, IDC_HAND, MSG, SWP_NOACTIVATE, SWP_SHOWWINDOW,
        SW_HIDE, SW_SHOW, ULW_ALPHA, WM_CLOSE, WM_DESTROY, WM_DPICHANGED, WM_LBUTTONUP,
        WM_TIMER, WM_USER, WNDCLASSEXW, WS_CHILD, WS_CLIPSIBLINGS, WS_EX_LAYERED,
        WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE,
    };

    const WM_APP_UPDATE: u32 = WM_USER + 201;
    const WM_APP_SET_VIS: u32 = WM_USER + 202;
    const TIMER_ID_LAYOUT: usize = 1;

    const SYSTEM_TASKBAR_CLASSES: &[&str] = &[
        "ReBarWindow32",
        "TrayNotifyWnd",
        "Start",
        "MSTaskSwWClass",
        "MSTaskListWClass",
        "TrayShowDesktopButtonWClass",
        "TrayInputIndicatorWClass",
        "InputIndicatorButton",
        "ToolbarWindow32",
        "WorkerW",
        "DesktopWindowXamlSource",
        "Windows.UI.Core.CoreWindow",
        "Windows.UI.Composition.DesktopWindowContentBridge",
        "TrayClockWClass",
        "Button",
        "SysPager",
    ];

    const WINDOW_DURATION: Duration = Duration::from_secs(1);
    const MIN_SPAN_SECS: f64 = 1.0;

    struct LiveRateTracker {
        samples: VecDeque<(Instant, f64)>,
    }

    impl LiveRateTracker {
        fn new() -> Self {
            Self {
                samples: VecDeque::new(),
            }
        }

        fn push(&mut self, now: Instant, tokens: f64) {
            if tokens <= 0.0 || !tokens.is_finite() {
                return;
            }
            self.prune(now);
            self.samples.push_back((now, tokens));
        }

        fn sample_tps(&mut self, now: Instant) -> u64 {
            self.prune(now);
            let Some(&(oldest, _)) = self.samples.front() else {
                return 0;
            };
            let total: f64 = self.samples.iter().map(|(_, t)| *t).sum();
            let span = now
                .duration_since(oldest)
                .as_secs_f64()
                .clamp(MIN_SPAN_SECS, WINDOW_DURATION.as_secs_f64());
            (total / span).round().max(0.0) as u64
        }

        fn prune(&mut self, now: Instant) {
            while let Some(&(ts, _)) = self.samples.front() {
                if now.duration_since(ts) > WINDOW_DURATION {
                    self.samples.pop_front();
                } else {
                    break;
                }
            }
        }
    }

    struct WidgetShared {
        started: AtomicBool,
        visible: AtomicBool,
        hwnd: AtomicIsize,
        live_rate: Mutex<LiveRateTracker>,
        displayed_tps: AtomicU64,
        has_custom_accent: AtomicBool,
        accent_r: AtomicU32,
        accent_g: AtomicU32,
        accent_b: AtomicU32,
        app_handle: OnceLock<AppHandle>,
    }

    struct WidgetUiState {
        taskbar_hwnd: Cell<isize>,
        msg_taskbar_created: Cell<u32>,
        embedded: Cell<bool>,
        force_popup: Cell<bool>,
        cur_w: Cell<i32>,
        cur_h: Cell<i32>,
        cur_x: Cell<i32>,
        cur_y: Cell<i32>,
        cur_dpi: Cell<u32>,
        light_theme: Cell<bool>,
        font_value: Cell<HFONT>,
        font_unit: Cell<HFONT>,
    }

    impl WidgetUiState {
        fn new() -> Self {
            Self {
                taskbar_hwnd: Cell::new(0),
                msg_taskbar_created: Cell::new(0),
                embedded: Cell::new(false),
                force_popup: Cell::new(false),
                cur_w: Cell::new(0),
                cur_h: Cell::new(0),
                cur_x: Cell::new(-1),
                cur_y: Cell::new(-1),
                cur_dpi: Cell::new(0),
                light_theme: Cell::new(false),
                font_value: Cell::new(HFONT::default()),
                font_unit: Cell::new(HFONT::default()),
            }
        }

        fn release_fonts(&self) {
            for cell in [&self.font_value, &self.font_unit] {
                let font = cell.get();
                if !font.is_invalid() {
                    unsafe {
                        let _ = DeleteObject(HGDIOBJ(font.0));
                    }
                    cell.set(HFONT::default());
                }
            }
        }

        fn create_font(px_height: i32, weight: i32) -> HFONT {
            unsafe {
                CreateFontW(
                    -px_height.max(9),
                    0,
                    0,
                    0,
                    weight,
                    0,
                    0,
                    0,
                    FONT_CHARSET(DEFAULT_CHARSET.0),
                    FONT_OUTPUT_PRECISION(OUT_DEFAULT_PRECIS.0),
                    FONT_CLIP_PRECISION(CLIP_DEFAULT_PRECIS.0),
                    FONT_QUALITY(ANTIALIASED_QUALITY.0),
                    DEFAULT_PITCH.0 as u32,
                    w!("Segoe UI Variable Text"),
                )
            }
        }

        fn rebuild_fonts(&self, dpi: u32) {
            self.release_fonts();
            let val_h = ((14_i64 * dpi as i64) + 48) as i32 / 96;
            let unit_h = ((11_i64 * dpi as i64) + 48) as i32 / 96;
            self.font_value.set(Self::create_font(val_h, FW_SEMIBOLD.0 as i32));
            self.font_unit.set(Self::create_font(unit_h, FW_NORMAL.0 as i32));
        }
    }

    static SHARED: OnceLock<WidgetShared> = OnceLock::new();
    thread_local! {
        static UI_STATE: WidgetUiState = WidgetUiState::new();
    }

    fn shared() -> &'static WidgetShared {
        SHARED.get_or_init(|| WidgetShared {
            started: AtomicBool::new(false),
            visible: AtomicBool::new(true),
            hwnd: AtomicIsize::new(0),
            live_rate: Mutex::new(LiveRateTracker::new()),
            displayed_tps: AtomicU64::new(0),
            has_custom_accent: AtomicBool::new(false),
            accent_r: AtomicU32::new(0xf5),
            accent_g: AtomicU32::new(0xa6),
            accent_b: AtomicU32::new(0x23),
            app_handle: OnceLock::new(),
        })
    }

    fn post_msg(msg: u32, wparam: usize) {
        let raw = shared().hwnd.load(Ordering::Acquire);
        if raw != 0 {
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(raw as *mut c_void)),
                    msg,
                    WPARAM(wparam),
                    LPARAM(0),
                );
            }
        }
    }

    /// Fast, allocation-free token estimate for streamed text deltas.
    pub fn estimate_tokens(text: &str) -> f64 {
        let mut ascii = 0usize;
        let mut non_ascii = 0usize;
        for ch in text.chars() {
            if ch.is_ascii() {
                ascii += 1;
            } else {
                non_ascii += 1;
            }
        }
        (ascii as f64) * 0.25 + (non_ascii as f64) * 0.65
    }

    pub fn record_live_tokens(tokens: f64) {
        let now = Instant::now();
        if let Ok(mut t) = shared().live_rate.lock() {
            t.push(now, tokens);
        }
    }

    fn current_tps() -> u64 {
        let now = Instant::now();
        shared()
            .live_rate
            .lock()
            .map(|mut t| t.sample_tps(now))
            .unwrap_or(0)
    }

    fn parse_hex_color(s: &str) -> Option<(u32, u32, u32)> {
        let hex = s.trim().trim_start_matches('#');
        let expanded: String = if hex.len() == 3 {
            hex.chars().flat_map(|c| [c, c]).collect()
        } else if hex.len() == 6 || hex.len() == 8 {
            hex[..6].to_string()
        } else {
            return None;
        };
        let v = u32::from_str_radix(&expanded, 16).ok()?;
        Some(((v >> 16) & 0xFF, (v >> 8) & 0xFF, v & 0xFF))
    }

    pub fn start(app: AppHandle, initial_visible: bool, accent_hex: &str) {
        let s = shared();
        let _ = s.app_handle.set(app);
        s.visible.store(initial_visible, Ordering::Release);
        apply_accent(accent_hex);
        if s.started
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            post_msg(WM_APP_SET_VIS, usize::from(initial_visible));
            post_msg(WM_APP_UPDATE, 0);
            return;
        }

        let _ = thread::Builder::new()
            .name("providerdock-taskbar-speed".to_string())
            .spawn(run_loop);
    }

    pub fn stop() {
        let raw = shared().hwnd.load(Ordering::Acquire);
        if raw != 0 {
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(raw as *mut c_void)),
                    WM_CLOSE,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
    }

    pub fn set_visible(visible: bool) {
        shared().visible.store(visible, Ordering::Release);
        post_msg(WM_APP_SET_VIS, usize::from(visible));
    }

    fn apply_accent(hex: &str) {
        let s = shared();
        if let Some((r, g, b)) = parse_hex_color(hex) {
            s.has_custom_accent.store(true, Ordering::Release);
            s.accent_r.store(r, Ordering::Release);
            s.accent_g.store(g, Ordering::Release);
            s.accent_b.store(b, Ordering::Release);
        } else {
            s.has_custom_accent.store(false, Ordering::Release);
        }
    }

    pub fn set_accent_color(hex: &str) {
        apply_accent(hex);
        post_msg(WM_APP_UPDATE, 0);
    }

    fn run_loop() {
        unsafe {
            let tb_created = RegisterWindowMessageW(w!("TaskbarCreated"));
            let h_inst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
            let cursor = LoadCursorW(None, IDC_HAND).unwrap_or_default();

            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(taskbar_wnd_proc),
                hInstance: h_inst,
                hCursor: cursor,
                lpszClassName: w!("ProviderDockTaskbarSpeed"),
                ..Default::default()
            };
            RegisterClassExW(&wc);

            let hwnd = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST,
                w!("ProviderDockTaskbarSpeed"),
                w!("ProviderDock Token Speed"),
                WS_POPUP | WS_CLIPSIBLINGS,
                0,
                0,
                100,
                48,
                None,
                None,
                Some(h_inst),
                None,
            );
            let Ok(hwnd) = hwnd else {
                shared().started.store(false, Ordering::Release);
                return;
            };

            shared().hwnd.store(hwnd.0 as isize, Ordering::Release);

            UI_STATE.with(|ui| {
                ui.msg_taskbar_created.set(tb_created);
                ui.light_theme.set(is_taskbar_light_theme());
                attach_and_layout(hwnd, ui);
                render(hwnd, ui);
            });

            let _ = SetTimer(Some(hwnd), TIMER_ID_LAYOUT, 1000, None);

            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }

            UI_STATE.with(|ui| ui.release_fonts());
            shared().hwnd.store(0, Ordering::Release);
            shared().started.store(false, Ordering::Release);
        }
    }

    unsafe extern "system" fn taskbar_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let handled = UI_STATE.with(|ui| {
            let tb_created = ui.msg_taskbar_created.get();
            if tb_created != 0 && msg == tb_created {
                ui.taskbar_hwnd.set(0);
                ui.embedded.set(false);
                attach_and_layout(hwnd, ui);
                render(hwnd, ui);
                return true;
            }
            match msg {
                WM_TIMER => {
                    if wparam.0 == TIMER_ID_LAYOUT {
                        let light = is_taskbar_light_theme();
                        let theme_changed = light != ui.light_theme.get();
                        ui.light_theme.set(light);
                        let moved = attach_and_layout(hwnd, ui);
                        let tps = current_tps();
                        let tps_changed =
                            tps != shared().displayed_tps.load(Ordering::Acquire);
                        if theme_changed || moved || tps_changed {
                            render(hwnd, ui);
                        }
                    }
                    true
                }
                WM_APP_UPDATE => {
                    render(hwnd, ui);
                    true
                }
                WM_APP_SET_VIS => {
                    if wparam.0 != 0 {
                        attach_and_layout(hwnd, ui);
                        render(hwnd, ui);
                        let _ = ShowWindow(hwnd, SW_SHOW);
                    } else {
                        let _ = ShowWindow(hwnd, SW_HIDE);
                    }
                    true
                }
                WM_LBUTTONUP => {
                    if let Some(app) = shared().app_handle.get() {
                        crate::window::tray::show_main_window(app);
                    }
                    true
                }
                WM_DPICHANGED => {
                    attach_and_layout(hwnd, ui);
                    render(hwnd, ui);
                    true
                }
                WM_CLOSE => {
                    let _ = KillTimer(Some(hwnd), TIMER_ID_LAYOUT);
                    let _ = DestroyWindow(hwnd);
                    true
                }
                WM_DESTROY => {
                    PostQuitMessage(0);
                    true
                }
                _ => false,
            }
        });
        if handled {
            LRESULT(0)
        } else {
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
    }

    fn scale_i32(px: i32, dpi: u32) -> i32 {
        (((px as i64) * (dpi as i64)) + 48) as i32 / 96
    }

    fn attach_and_layout(hwnd: HWND, ui: &WidgetUiState) -> bool {
        unsafe {
            if !shared().visible.load(Ordering::Acquire) {
                let _ = ShowWindow(hwnd, SW_HIDE);
                return false;
            }
            let Ok(h_taskbar) = FindWindowW(w!("Shell_TrayWnd"), PCWSTR::null()) else {
                return false;
            };
            if h_taskbar.is_invalid() {
                return false;
            }
            let Ok(h_notify) =
                FindWindowExW(Some(h_taskbar), None, w!("TrayNotifyWnd"), PCWSTR::null())
            else {
                return false;
            };
            if h_notify.is_invalid() {
                return false;
            }

            let mut tb_rect = RECT::default();
            let mut tn_rect = RECT::default();
            let _ = GetWindowRect(h_taskbar, &mut tb_rect);
            let _ = GetWindowRect(h_notify, &mut tn_rect);

            let dpi_raw = GetDpiForWindow(h_taskbar);
            let dpi = if dpi_raw == 0 { 96 } else { dpi_raw };

            let tb_raw = h_taskbar.0 as isize;
            if !ui.force_popup.get() && (tb_raw != ui.taskbar_hwnd.get() || !ui.embedded.get()) {
                if IsWindow(Some(h_taskbar)).as_bool() {
                    let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
                    let next = (style & !WS_POPUP.0) | WS_CHILD.0 | WS_VISIBLE.0;
                    SetWindowLongW(hwnd, GWL_STYLE, next as i32);
                    let _ = SetParent(hwnd, Some(h_taskbar));
                    ui.taskbar_hwnd.set(tb_raw);
                    ui.embedded.set(true);
                }
            }

            let mut tb_h = tb_rect.bottom - tb_rect.top;
            if tb_h <= 0 {
                tb_h = scale_i32(48, dpi);
            }
            let width = scale_i32(64, dpi);
            let height = tb_h;
            let gap = scale_i32(6, dpi);

            let mut screen_x = tn_rect.left - width - gap;
            let screen_y = tb_rect.top;
            screen_x = avoid_sibling_windows(h_taskbar, hwnd, tb_rect, screen_x, width, gap);

            let (pos_x, pos_y) = if ui.embedded.get() {
                let mut pt = POINT {
                    x: screen_x,
                    y: screen_y,
                };
                let _ = ScreenToClient(h_taskbar, &mut pt);
                (pt.x, pt.y)
            } else {
                (screen_x, screen_y)
            };

            let size_changed =
                width != ui.cur_w.get() || height != ui.cur_h.get() || dpi != ui.cur_dpi.get();
            let pos_changed = pos_x != ui.cur_x.get() || pos_y != ui.cur_y.get();
            ui.cur_w.set(width);
            ui.cur_h.set(height);
            ui.cur_x.set(pos_x);
            ui.cur_y.set(pos_y);

            if dpi != ui.cur_dpi.get() {
                ui.cur_dpi.set(dpi);
                ui.rebuild_fonts(dpi);
            }

            if size_changed || pos_changed {
                let insert_after = if ui.embedded.get() {
                    HWND_TOP
                } else {
                    HWND_TOPMOST
                };
                let _ = SetWindowPos(
                    hwnd,
                    Some(insert_after),
                    pos_x,
                    pos_y,
                    width,
                    height,
                    SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
            }

            size_changed
        }
    }

    fn render_text_mask(
        mem_dc: windows::Win32::Graphics::Gdi::HDC,
        font: HFONT,
        text: &str,
        rc: &mut RECT,
        flags: windows::Win32::Graphics::Gdi::DRAW_TEXT_FORMAT,
    ) {
        unsafe {
            let old_font = SelectObject(mem_dc, HGDIOBJ(font.0));
            SetBkMode(mem_dc, TRANSPARENT);
            SetTextColor(mem_dc, COLORREF(0x00FF_FFFF));
            let mut utf16: Vec<u16> = text.encode_utf16().collect();
            DrawTextW(mem_dc, &mut utf16, rc, flags);
            SelectObject(mem_dc, old_font);
        }
    }

    fn blend_mask_into_argb(
        dst: &mut [u32],
        mask: &[u32],
        tr: u32,
        tg: u32,
        tb: u32,
        opacity: u32,
    ) {
        for (out, &px) in dst.iter_mut().zip(mask.iter()) {
            let r = (px >> 16) & 0xFF;
            let g = (px >> 8) & 0xFF;
            let b = px & 0xFF;
            let raw_a = r.max(g).max(b);
            if raw_a == 0 {
                continue;
            }
            let src_a = (raw_a * opacity) / 255;
            if src_a == 0 {
                continue;
            }
            let src_pr = (tr * src_a) / 255;
            let src_pg = (tg * src_a) / 255;
            let src_pb = (tb * src_a) / 255;
            let inv_a = 255 - src_a;

            let d = *out;
            let dst_a = (d >> 24) & 0xFF;
            let dst_r = (d >> 16) & 0xFF;
            let dst_g = (d >> 8) & 0xFF;
            let dst_b = d & 0xFF;

            let out_a = (src_a + (dst_a * inv_a) / 255).min(255);
            let out_r = (src_pr + (dst_r * inv_a) / 255).min(255);
            let out_g = (src_pg + (dst_g * inv_a) / 255).min(255);
            let out_b = (src_pb + (dst_b * inv_a) / 255).min(255);
            *out = (out_a << 24) | (out_r << 16) | (out_g << 8) | out_b;
        }
    }

    fn render(hwnd: HWND, ui: &WidgetUiState) {
        let cur_w = ui.cur_w.get();
        let cur_h = ui.cur_h.get();
        if !shared().visible.load(Ordering::Acquire) || cur_w <= 0 || cur_h <= 0 {
            return;
        }
        if ui.font_value.get().is_invalid() || ui.font_unit.get().is_invalid() {
            let dpi = if ui.cur_dpi.get() == 0 {
                96
            } else {
                ui.cur_dpi.get()
            };
            ui.rebuild_fonts(dpi);
        }

        let width = cur_w as usize;
        let height = cur_h as usize;

        unsafe {
            let screen_dc = GetDC(None);
            if screen_dc.is_invalid() {
                return;
            }
            let mem_dc = CreateCompatibleDC(Some(screen_dc));
            if mem_dc.is_invalid() {
                ReleaseDC(None, screen_dc);
                return;
            }

            let mut bi = BITMAPINFO::default();
            bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            bi.bmiHeader.biWidth = cur_w;
            bi.bmiHeader.biHeight = -cur_h; // top-down DIB
            bi.bmiHeader.biPlanes = 1;
            bi.bmiHeader.biBitCount = 32;
            bi.bmiHeader.biCompression = BI_RGB.0;

            let mut bits: *mut c_void = std::ptr::null_mut();
            let h_bmp: HBITMAP = match CreateDIBSection(
                Some(mem_dc),
                &bi,
                DIB_RGB_COLORS,
                &mut bits,
                None,
                0,
            ) {
                Ok(b) => b,
                Err(_) => {
                    let _ = DeleteDC(mem_dc);
                    ReleaseDC(None, screen_dc);
                    return;
                }
            };
            if h_bmp.is_invalid() || bits.is_null() {
                let _ = DeleteDC(mem_dc);
                ReleaseDC(None, screen_dc);
                return;
            }

            let old_bmp = SelectObject(mem_dc, HGDIOBJ(h_bmp.0));
            let dib_pixels = std::slice::from_raw_parts_mut(bits as *mut u32, width * height);
            let mut argb = vec![0u32; width * height];

            let dpi = if ui.cur_dpi.get() == 0 {
                96
            } else {
                ui.cur_dpi.get()
            } as f64;
            let scale_f = |px: f64| px * dpi / 96.0;
            let light = ui.light_theme.get();

            // Colors matching Windows 11 taskbar clock hierarchy:
            // primary value at 96% opacity, secondary unit ("t/s") at 62% opacity.
            let (tr, tg, tb): (u32, u32, u32) = if light {
                (22, 22, 22)
            } else {
                (250, 250, 250)
            };

            let pad_x = scale_f(6.0).round() as i32;
            let icon_size = scale_f(11.0);
            let icon_gap = scale_f(5.0).round() as i32;
            let text_right = cur_w - pad_x - (icon_size.ceil() as i32) - icon_gap;

            // Two-line vertical split balanced inside a 48px taskbar.
            let mid_y = (cur_h as f64 * 0.54).round() as i32;
            let top_pad = scale_f(5.0).round() as i32;
            let bot_pad = scale_f(6.0).round() as i32;

            let tps = current_tps();
            shared().displayed_tps.store(tps, Ordering::Release);
            let is_active = tps > 0;
            let speed_val = tps.to_string();
            let val_opacity = if is_active { 245 } else { 150 };
            let unit_opacity = if is_active { 158 } else { 110 };

            // Layer 1: primary live speed number (SemiBold).
            dib_pixels.fill(0);
            let mut rc_val = RECT {
                left: pad_x,
                top: top_pad,
                right: text_right.max(pad_x),
                bottom: mid_y,
            };
            render_text_mask(
                mem_dc,
                ui.font_value.get(),
                &speed_val,
                &mut rc_val,
                DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
            blend_mask_into_argb(&mut argb, dib_pixels, tr, tg, tb, val_opacity);

            // Layer 2: secondary unit label "tok/s" (Regular, muted).
            dib_pixels.fill(0);
            let mut rc_unit = RECT {
                left: pad_x,
                top: mid_y - scale_f(2.0).round() as i32,
                right: text_right.max(pad_x),
                bottom: cur_h - bot_pad,
            };
            render_text_mask(
                mem_dc,
                ui.font_unit.get(),
                "tok/s",
                &mut rc_unit,
                DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
            blend_mask_into_argb(&mut argb, dib_pixels, tr, tg, tb, unit_opacity);

            // Layer 3: crisp filled vector lightning bolt icon centered on the right.
            let s = shared();
            let (ar, ag, ab) = if s.has_custom_accent.load(Ordering::Acquire) {
                (
                    s.accent_r.load(Ordering::Acquire),
                    s.accent_g.load(Ordering::Acquire),
                    s.accent_b.load(Ordering::Acquire),
                )
            } else if light {
                (0xd9, 0x77, 0x06) // amber-600 on light taskbar
            } else {
                (0xfb, 0xbf, 0x24) // amber-400 on dark taskbar
            };
            let icon_alpha = if is_active { 255 } else { 115 };
            let icon_x = (cur_w - pad_x) as f64 - icon_size;
            let icon_y = ((cur_h as f64) - icon_size) / 2.0;
            draw_filled_zap_icon(
                &mut argb, width, height, icon_x, icon_y, icon_size, ar, ag, ab, icon_alpha,
            );

            dib_pixels.copy_from_slice(&argb);

            let sz = SIZE {
                cx: cur_w,
                cy: cur_h,
            };
            let src_pt = POINT { x: 0, y: 0 };
            let bf = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };

            let res = UpdateLayeredWindow(
                hwnd,
                Some(screen_dc),
                None,
                Some(&sz),
                Some(mem_dc),
                Some(&src_pt),
                COLORREF(0),
                Some(&bf),
                ULW_ALPHA,
            );
            if res.is_err() && ui.embedded.get() {
                // Fallback to topmost popup layered window if cross-process child ULW fails.
                let _ = SetParent(hwnd, None);
                let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
                let next = (style & !WS_CHILD.0) | WS_POPUP.0 | WS_VISIBLE.0;
                SetWindowLongW(hwnd, GWL_STYLE, next as i32);
                ui.embedded.set(false);
                ui.force_popup.set(true);
                ui.cur_x.set(-1);
                ui.cur_y.set(-1);
                attach_and_layout(hwnd, ui);
                let _ = UpdateLayeredWindow(
                    hwnd,
                    Some(screen_dc),
                    None,
                    Some(&sz),
                    Some(mem_dc),
                    Some(&src_pt),
                    COLORREF(0),
                    Some(&bf),
                    ULW_ALPHA,
                );
            }

            SelectObject(mem_dc, old_bmp);
            let _ = DeleteObject(HGDIOBJ(h_bmp.0));
            let _ = DeleteDC(mem_dc);
            ReleaseDC(None, screen_dc);
        }
    }

    struct EnumContext {
        taskbar: HWND,
        self_hwnd: HWND,
        max_w: i32,
        rects: Vec<RECT>,
    }

    unsafe extern "system" fn enum_sibling_proc(child: HWND, lparam: LPARAM) -> BOOL {
        let ctx = &mut *(lparam.0 as *mut EnumContext);
        if child.is_invalid() || child == ctx.self_hwnd {
            return BOOL(1);
        }
        let Ok(parent) = GetParent(child) else {
            return BOOL(1);
        };
        if parent != ctx.taskbar {
            return BOOL(1);
        }
        if !IsWindowVisible(child).as_bool() {
            return BOOL(1);
        }
        let mut class_buf = [0u16; 128];
        let n = GetClassNameW(child, &mut class_buf);
        if n > 0 {
            let cls = String::from_utf16_lossy(&class_buf[..n as usize]);
            if SYSTEM_TASKBAR_CLASSES.contains(&cls.as_str()) {
                return BOOL(1);
            }
        }
        let mut rc = RECT::default();
        if GetWindowRect(child, &mut rc).is_err() {
            return BOOL(1);
        }
        let cw = rc.right - rc.left;
        let ch = rc.bottom - rc.top;
        if cw <= 0 || ch <= 0 || cw > ctx.max_w {
            return BOOL(1);
        }
        ctx.rects.push(rc);
        BOOL(1)
    }

    fn avoid_sibling_windows(
        h_taskbar: HWND,
        self_hwnd: HWND,
        tb_rect: RECT,
        start_x: i32,
        width: i32,
        gap: i32,
    ) -> i32 {
        let tb_w = tb_rect.right - tb_rect.left;
        let max_w = if tb_w / 2 > 0 { tb_w / 2 } else { 400 };
        let mut ctx = EnumContext {
            taskbar: h_taskbar,
            self_hwnd,
            max_w,
            rects: Vec::new(),
        };
        unsafe {
            let _ = EnumChildWindows(
                Some(h_taskbar),
                Some(enum_sibling_proc),
                LPARAM(&mut ctx as *mut EnumContext as isize),
            );
        }

        let mut x = start_x;
        let min_x = tb_rect.left + gap;
        for _ in 0..16 {
            let mut shifted = false;
            for rc in &ctx.rects {
                if rc.bottom <= tb_rect.top || rc.top >= tb_rect.bottom {
                    continue;
                }
                if x < rc.right && x + width > rc.left {
                    let next_x = rc.left - width - gap;
                    if next_x < x {
                        x = next_x;
                        shifted = true;
                    }
                }
            }
            if !shifted {
                break;
            }
        }
        x.max(min_x)
    }

    fn is_taskbar_light_theme() -> bool {
        unsafe {
            let mut hkey = HKEY::default();
            if RegOpenKeyExW(
                HKEY_CURRENT_USER,
                w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
                Some(0),
                KEY_QUERY_VALUE,
                &mut hkey,
            )
            .is_err()
            {
                return false;
            }
            let mut value: u32 = 0;
            let mut data_size = std::mem::size_of::<u32>() as u32;
            let ok = RegQueryValueExW(
                hkey,
                w!("SystemUsesLightTheme"),
                None,
                None,
                Some(&mut value as *mut u32 as *mut u8),
                Some(&mut data_size),
            )
            .is_ok();
            let _ = RegCloseKey(hkey);
            ok && value != 0
        }
    }

    /// Filled smooth lightning bolt icon (viewBox 0 0 24 24), supersampled 4x4
    /// for crisp, jagged-free edges at any taskbar DPI.
    #[allow(clippy::too_many_arguments)]
    fn draw_filled_zap_icon(
        pixels: &mut [u32],
        w: usize,
        h: usize,
        ox: f64,
        oy: f64,
        size: f64,
        r: u32,
        g: u32,
        b: u32,
        opacity: u32,
    ) {
        let poly: &[(f64, f64)] = &[
            (13.5, 1.5),
            (4.0, 13.5),
            (11.0, 13.5),
            (10.0, 22.5),
            (20.0, 10.0),
            (13.0, 10.0),
        ];
        let scale = size / 24.0;
        let min_x = (ox - 1.0).floor().max(0.0) as usize;
        let max_x = ((ox + size + 1.0).ceil().min((w.saturating_sub(1)) as f64)).max(0.0) as usize;
        let min_y = (oy - 1.0).floor().max(0.0) as usize;
        let max_y = ((oy + size + 1.0).ceil().min((h.saturating_sub(1)) as f64)).max(0.0) as usize;

        for py in min_y..=max_y {
            for px in min_x..=max_x {
                let mut hits = 0u32;
                for sy in 0..4 {
                    let y = (py as f64 + (sy as f64 + 0.5) / 4.0 - oy) / scale;
                    for sx in 0..4 {
                        let x = (px as f64 + (sx as f64 + 0.5) / 4.0 - ox) / scale;
                        if point_in_polygon(x, y, poly) {
                            hits += 1;
                        }
                    }
                }
                if hits == 0 {
                    continue;
                }
                let src_a = (hits * opacity) / 16;
                let idx = py * w + px;
                let dst = pixels[idx];
                let dst_a = (dst >> 24) & 0xFF;
                let dst_r = (dst >> 16) & 0xFF;
                let dst_g = (dst >> 8) & 0xFF;
                let dst_b = dst & 0xFF;

                let src_pr = (r * src_a) / 255;
                let src_pg = (g * src_a) / 255;
                let src_pb = (b * src_a) / 255;
                let inv_a = 255 - src_a;

                let out_a = (src_a + (dst_a * inv_a) / 255).min(255);
                let out_r = (src_pr + (dst_r * inv_a) / 255).min(255);
                let out_g = (src_pg + (dst_g * inv_a) / 255).min(255);
                let out_b = (src_pb + (dst_b * inv_a) / 255).min(255);
                pixels[idx] = (out_a << 24) | (out_r << 16) | (out_g << 8) | out_b;
            }
        }
    }

    fn point_in_polygon(px: f64, py: f64, poly: &[(f64, f64)]) -> bool {
        let mut inside = false;
        let mut j = poly.len() - 1;
        for i in 0..poly.len() {
            let (xi, yi) = poly[i];
            let (xj, yj) = poly[j];
            let intersects = ((yi > py) != (yj > py))
                && (px < (xj - xi) * (py - yi) / (yj - yi) + xi);
            if intersects {
                inside = !inside;
            }
            j = i;
        }
        inside
    }

    #[cfg(test)]
    mod tests {
        use super::{estimate_tokens, LiveRateTracker};
        use std::time::{Duration, Instant};

        #[test]
        fn estimates_tokens_and_sliding_rate() {
            assert!((estimate_tokens("abcd") - 1.0).abs() < 0.01);
            assert!(estimate_tokens("你好") > 1.0);

            let t0 = Instant::now();
            let mut tracker = LiveRateTracker::new();
            assert_eq!(tracker.sample_tps(t0), 0);
            tracker.push(t0, 50.0);
            tracker.push(t0 + Duration::from_millis(500), 50.0);
            assert_eq!(tracker.sample_tps(t0 + Duration::from_millis(500)), 100);
            assert_eq!(tracker.sample_tps(t0 + Duration::from_secs(2)), 0);
        }
    }
}

#[cfg(not(windows))]
mod platform {
    use tauri::AppHandle;

    pub fn estimate_tokens(_text: &str) -> f64 { 0.0 }
    pub fn record_live_tokens(_tokens: f64) {}
    pub fn start(_app: AppHandle, _initial_visible: bool, _accent_hex: &str) {}
    pub fn stop() {}
    pub fn set_visible(_visible: bool) {}
    pub fn set_accent_color(_hex: &str) {}
}

pub use platform::{
    estimate_tokens, record_live_tokens, set_accent_color, set_visible, start, stop,
};
