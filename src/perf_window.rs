//! Standalone borderless layered Win32 performance monitor window (`AM Light · 性能监视`).
//!
//! Uses a dedicated Win32 thread with `WS_EX_LAYERED`, Direct2D 1.1 over a WIC `32bppPBGRA`
//! bitmap, and `UpdateLayeredWindow` (mirroring `src/desktop_lyrics.rs`):
//! - Zero extra D3D11/DXGI device and zero extra GPU VRAM.
//! - Zero main-thread per-frame work and zero interference with the main window's idle sleep or
//!   partial-redraw live tick.
//! - Parks in kernel `MsgWaitForMultipleObjectsEx(..., INFINITE, ...)` while hidden (0% CPU).
//! - While visible, wakes on a 50 ms high-res waitable timer and redraws only when `snap.seq`,
//!   hover state, pin state, DPI, or UI language changes.

use crate::i18n::AppLanguage;
#[cfg(all(feature = "full-app", target_os = "windows"))]
use crate::perf_monitor::PerfMonitorSnapshot;

/// Logical DIP dimensions of the standalone performance monitor window.
pub const PERF_WIN_W_DIP: f32 = 300.0;
pub const PERF_WIN_H_DIP: f32 = 280.0;
#[cfg(all(feature = "full-app", target_os = "windows"))]
const HEADER_H: f32 = 34.0;
#[cfg(all(feature = "full-app", target_os = "windows"))]
const PAD_X: f32 = 12.0;
#[cfg(all(feature = "full-app", target_os = "windows"))]
const CHART_H_FRAME: f32 = 38.0;
#[cfg(all(feature = "full-app", target_os = "windows"))]
const CHART_H_DUAL: f32 = 40.0;

/// Messages posted from the standalone perf window back to the main window (`WM_APP_PERF_MONITOR_CMD`).
#[repr(usize)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PerfWindowCmd {
    Close = 1,
    /// Dragged to another place; `LPARAM` holds it, see [`unpack_pos`].
    Moved = 2,
}

impl PerfWindowCmd {
    pub const fn from_wparam(w: usize) -> Option<Self> {
        match w {
            1 => Some(Self::Close),
            2 => Some(Self::Moved),
            _ => None,
        }
    }
}

/// Screen position in one number, for a message or an atomic.
pub const fn pack_pos((x, y): (i32, i32)) -> i64 {
    ((y as i64) << 32) | (x as u32 as i64)
}

pub const fn unpack_pos(v: i64) -> (i32, i32) {
    (v as i32, (v >> 32) as i32)
}

/// Interactive button in the standalone window header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeaderButton {
    Pin,
    Close,
}

/// Returns `(pin_rect, close_rect)` in logical DIPs relative to the window client origin.
pub const fn header_button_rects() -> ((f32, f32, f32, f32), (f32, f32, f32, f32)) {
    let btn = 28.0f32;
    let y = 4.0f32;
    let close_x = PERF_WIN_W_DIP - 5.0 - btn;
    let pin_x = close_x - btn;
    ((pin_x, y, btn, btn), (close_x, y, btn, btn))
}

#[inline]
fn rect_contains(r: (f32, f32, f32, f32), x: f32, y: f32) -> bool {
    x >= r.0 && x <= r.0 + r.2 && y >= r.1 && y <= r.1 + r.3
}

/// Hit-tests the two interactive header buttons in logical DIP coordinates.
pub fn hit_test_header_button(x_dip: f32, y_dip: f32) -> Option<HeaderButton> {
    let (pin, close) = header_button_rects();
    if rect_contains(close, x_dip, y_dip) {
        Some(HeaderButton::Close)
    } else if rect_contains(pin, x_dip, y_dip) {
        Some(HeaderButton::Pin)
    } else {
        None
    }
}

/// Clamps a physical top-left window position `(x, y)` inside `(vx, vy, vw, vh)`.
pub fn clamp_window_pos(
    x: i32,
    y: i32,
    w_px: i32,
    h_px: i32,
    bounds: (i32, i32, i32, i32),
) -> (i32, i32) {
    let (bx, by, br, bb) = bounds;
    let max_x = (br - w_px).max(bx);
    let max_y = (bb - h_px).max(by);
    (x.clamp(bx, max_x), y.clamp(by, max_y))
}

/// Computes the default top-right placement inside a monitor work area `(left, top, right, bottom)`.
pub fn default_window_pos(
    work: (i32, i32, i32, i32),
    w_px: i32,
    h_px: i32,
    dpi_scale: f32,
) -> (i32, i32) {
    let s = dpi_scale.max(0.5);
    let x = work.2 - w_px - (18.0 * s).round() as i32;
    let y = work.1 + (54.0 * s).round() as i32;
    clamp_window_pos(x, y, w_px, h_px, work)
}

#[cfg(all(feature = "full-app", target_os = "windows"))]
mod win_impl {
    use super::*;
    use crate::app_ui::WM_APP_PERF_MONITOR_CMD;
    use crate::i18n::{self, ResolvedLang};
    use crate::perf_monitor::{self, format_mem_mb, format_rate_bps, HISTORY_LEN};
    use std::cell::RefCell;
    #[cfg(test)]
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, AtomicI64, AtomicIsize, AtomicU8, Ordering};
    use std::sync::Arc;
    use std::thread::{self, JoinHandle};
    use windows::core::{w, HSTRING};
    use windows::Win32::Foundation::{
        CloseHandle, COLORREF, HANDLE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM,
    };
    use windows::Win32::Graphics::Direct2D::Common::{
        D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT, D2D_RECT_F,
    };
    use windows::Win32::Graphics::Direct2D::{
        D2D1CreateFactory, ID2D1Factory, ID2D1RenderTarget, ID2D1SolidColorBrush,
        D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_ELLIPSE,
        D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_FEATURE_LEVEL_DEFAULT,
        D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT,
        D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
    };
    use windows::Win32::Graphics::DirectWrite::{
        DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
        DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT,
        DWRITE_LINE_SPACING_METHOD_UNIFORM,
        DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING,
        DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_WORD_WRAPPING_NO_WRAP,
    };
    use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
    use windows::Win32::Graphics::Gdi::{
        CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, GetMonitorInfoW,
        MonitorFromPoint, MonitorFromWindow, ReleaseDC, SelectObject,
        AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION,
        DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ, HMONITOR, MONITORINFO,
        MONITOR_DEFAULTTONEAREST,
    };
    use windows::Win32::Graphics::Imaging::{
        CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICBitmap, IWICImagingFactory,
        WICBitmapCacheOnLoad,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Threading::{
        CreateWaitableTimerExW, SetWaitableTimer, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, INFINITE,
        TIMER_ALL_ACCESS,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetCursorPos,
        GetSystemMetrics, LoadCursorW, MsgWaitForMultipleObjectsEx, PeekMessageW,
        PostMessageW, PostQuitMessage, RegisterClassExW, SetCursor, SetWindowPos, ShowWindow,
        TranslateMessage, UpdateLayeredWindow, HWND_NOTOPMOST, HWND_TOPMOST, IDC_ARROW, IDC_HAND,
        IDC_SIZEALL, MA_NOACTIVATE, MSG, MWMO_INPUTAVAILABLE, PM_REMOVE, QS_ALLINPUT,
        SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
        SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SW_HIDE, SW_SHOWNOACTIVATE, ULW_ALPHA, WM_APP,
        WM_CAPTURECHANGED, WM_DESTROY, WM_DISPLAYCHANGE, WM_DPICHANGED, WM_LBUTTONDOWN, WM_LBUTTONUP,
        WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_QUIT, WM_SETCURSOR, WM_SETTINGCHANGE, WNDCLASSEXW, WS_EX_LAYERED,
        WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
    };
    use windows_numerics::Vector2;

    const WM_PM_SYNC: u32 = WM_APP + 0x41;
    const WM_PM_QUIT: u32 = WM_APP + 0x42;
    const WM_MOUSELEAVE_MSG: u32 = 0x02A3;
    const SAMPLE_TICK_MS: i64 = 50;

    fn lang_to_u8(lang: AppLanguage) -> u8 {
        match lang {
            AppLanguage::Auto => 0,
            AppLanguage::ZhCn => 1,
            AppLanguage::ZhTw => 2,
            AppLanguage::En => 3,
            AppLanguage::Ja => 4,
            AppLanguage::Ko => 5,
        }
    }

    fn u8_to_lang(v: u8) -> AppLanguage {
        match v {
            1 => AppLanguage::ZhCn,
            2 => AppLanguage::ZhTw,
            3 => AppLanguage::En,
            4 => AppLanguage::Ja,
            5 => AppLanguage::Ko,
            _ => AppLanguage::Auto,
        }
    }

    fn resolved_from_app_lang(lang: AppLanguage) -> ResolvedLang {
        match lang {
            AppLanguage::Auto => i18n::active_resolved_language(),
            AppLanguage::ZhCn => ResolvedLang::ZhCn,
            AppLanguage::ZhTw => ResolvedLang::ZhTw,
            AppLanguage::En => ResolvedLang::En,
            AppLanguage::Ja => ResolvedLang::Ja,
            AppLanguage::Ko => ResolvedLang::Ko,
        }
    }

    #[inline]
    fn col_f(r: u8, g: u8, b: u8, a: f32) -> D2D1_COLOR_F {
        D2D1_COLOR_F {
            r: r as f32 / 255.0,
            g: g as f32 / 255.0,
            b: b as f32 / 255.0,
            a,
        }
    }

    /// Green while frames keep up with the screen, amber when it gets close, red for a late one.
    fn frame_color(s: &perf_monitor::PerfSample) -> D2D1_COLOR_F {
        let budget = if s.frame_budget_ms > 0.1 { s.frame_budget_ms } else { 16.67 };
        if s.frame_ms_peak > budget * 1.25 {
            col_f(248, 113, 113, 1.0)
        } else if s.frame_ms_peak > budget * 0.90 {
            col_f(251, 191, 36, 1.0)
        } else {
            col_f(52, 211, 153, 1.0)
        }
    }

    struct SharedState {
        visible: AtomicBool,
        quit: AtomicBool,
        main_hwnd: AtomicIsize,
        win_hwnd: AtomicIsize,
        lang: AtomicU8,
        /// Where the window was last time, packed; `NO_POS` when it never moved.
        saved_pos: AtomicI64,
    }

    const NO_POS: i64 = i64::MIN;

    impl SharedState {
        fn new() -> Self {
            Self {
                visible: AtomicBool::new(false),
                quit: AtomicBool::new(false),
                main_hwnd: AtomicIsize::new(0),
                win_hwnd: AtomicIsize::new(0),
                lang: AtomicU8::new(0),
                saved_pos: AtomicI64::new(NO_POS),
            }
        }
    }

    /// Lightweight bridge owned by `AppUi` that lazily spawns the standalone monitor thread
    /// only when the user enables the Performance Monitor window in a live HWND session.
    #[derive(Default)]
    pub struct PerfWindowBridge {
        shared: Option<Arc<SharedState>>,
        handle: Option<JoinHandle<()>>,
    }

    impl PerfWindowBridge {
        /// `pos` is the place saved in the settings; it counts only when the window is first made.
        pub fn set_visible(
            &mut self,
            main_hwnd: usize,
            visible: bool,
            lang: AppLanguage,
            pos: Option<(i32, i32)>,
        ) {
            if main_hwnd == 0 {
                return;
            }
            if !visible && self.shared.is_none() {
                return;
            }
            if self.shared.is_none() {
                let shared = Arc::new(SharedState::new());
                shared.main_hwnd.store(main_hwnd as isize, Ordering::Release);
                shared.visible.store(visible, Ordering::Release);
                shared.lang.store(lang_to_u8(lang), Ordering::Release);
                shared.saved_pos.store(pos.map_or(NO_POS, pack_pos), Ordering::Release);
                let worker_shared = Arc::clone(&shared);
                match thread::Builder::new()
                    .name("am-perf-window".to_string())
                    .spawn(move || run_window_thread(worker_shared))
                {
                    Ok(h) => {
                        self.shared = Some(shared);
                        self.handle = Some(h);
                    }
                    Err(e) => {
                        crate::logger::warn("perf_window", &format!("spawn failed: {e}"));
                    }
                }
                return;
            }
            if let Some(ref shared) = self.shared {
                shared.main_hwnd.store(main_hwnd as isize, Ordering::Release);
                shared.lang.store(lang_to_u8(lang), Ordering::Release);
                // Stored before the window is looked up, as the thread publishes its window before
                // it reads this: one of the two always sees the other.
                shared.visible.store(visible, Ordering::SeqCst);
                let wh = shared.win_hwnd.load(Ordering::SeqCst);
                if wh != 0 {
                    unsafe {
                        let _ = PostMessageW(
                            Some(HWND(wh as *mut _)),
                            WM_PM_SYNC,
                            WPARAM(usize::from(visible)),
                            LPARAM(0),
                        );
                    }
                }
            }
        }

        pub fn shutdown(&mut self) {
            if let Some(ref shared) = self.shared {
                shared.quit.store(true, Ordering::SeqCst);
                let wh = shared.win_hwnd.load(Ordering::SeqCst);
                if wh != 0 {
                    unsafe {
                        let _ = PostMessageW(
                            Some(HWND(wh as *mut _)),
                            WM_PM_QUIT,
                            WPARAM(0),
                            LPARAM(0),
                        );
                    }
                }
            }
            if let Some(h) = self.handle.take() {
                let _ = h.join();
            }
            self.shared = None;
        }
    }

    impl Drop for PerfWindowBridge {
        fn drop(&mut self) {
            self.shutdown();
        }
    }

    struct DibBuffer {
        mem_dc: HDC,
        bmp: HBITMAP,
        old_obj: HGDIOBJ,
        bits: *mut u8,
        w: u32,
        h: u32,
    }

    impl DibBuffer {
        fn new(w: u32, h: u32) -> Result<Self, String> {
            unsafe {
                let screen_dc = GetDC(None);
                let mem_dc = CreateCompatibleDC(Some(screen_dc));
                ReleaseDC(None, screen_dc);
                if mem_dc.is_invalid() {
                    return Err("CreateCompatibleDC failed".to_string());
                }
                let bmi = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: w as i32,
                        biHeight: -(h as i32), // top-down DIB matching WIC row order
                        biPlanes: 1,
                        biBitCount: 32,
                        biCompression: BI_RGB.0,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                let mut bits_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
                let bmp = CreateDIBSection(
                    Some(mem_dc),
                    &bmi,
                    DIB_RGB_COLORS,
                    &mut bits_ptr,
                    None,
                    0,
                )
                .map_err(|e| {
                    let _ = DeleteDC(mem_dc);
                    format!("CreateDIBSection: {e}")
                })?;
                if bits_ptr.is_null() {
                    let _ = DeleteObject(bmp.into());
                    let _ = DeleteDC(mem_dc);
                    return Err("DIB bits null".to_string());
                }
                let old_obj = SelectObject(mem_dc, bmp.into());
                Ok(Self {
                    mem_dc,
                    bmp,
                    old_obj,
                    bits: bits_ptr as *mut u8,
                    w,
                    h,
                })
            }
        }
    }

    impl Drop for DibBuffer {
        fn drop(&mut self) {
            unsafe {
                let _ = SelectObject(self.mem_dc, self.old_obj);
                let _ = DeleteObject(self.bmp.into());
                let _ = DeleteDC(self.mem_dc);
            }
        }
    }

    struct WicD2dSurface {
        d2d: ID2D1Factory,
        wic: IWICImagingFactory,
        dwrite: IDWriteFactory,
        fmt_title: IDWriteTextFormat,
        fmt_strong: IDWriteTextFormat,
        fmt_left: IDWriteTextFormat,
        fmt_right: IDWriteTextFormat,
        wic_bmp: Option<IWICBitmap>,
        rt: Option<ID2D1RenderTarget>,
        brush: Option<ID2D1SolidColorBrush>,
        dib: Option<DibBuffer>,
        w_px: u32,
        h_px: u32,
        dpi_scale: f32,
    }

    impl WicD2dSurface {
        fn new() -> Result<Self, String> {
            unsafe {
                let d2d: ID2D1Factory =
                    D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)
                        .map_err(|e| format!("D2D1CreateFactory: {e}"))?;
                let wic: IWICImagingFactory =
                    CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                        .map_err(|e| format!("CoCreateInstance(WIC): {e}"))?;
                let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)
                    .map_err(|e| format!("DWriteCreateFactory: {e}"))?;

                let make_fmt = |family: &windows::core::PCWSTR,
                                size: f32,
                                weight: i32,
                                align|
                 -> Result<IDWriteTextFormat, String> {
                    let f = dwrite
                        .CreateTextFormat(
                            *family,
                            None,
                            DWRITE_FONT_WEIGHT(weight),
                            DWRITE_FONT_STYLE_NORMAL,
                            DWRITE_FONT_STRETCH_NORMAL,
                            size,
                            w!("zh-CN"),
                        )
                        .map_err(|e| format!("CreateTextFormat: {e}"))?;
                    let _ = f.SetTextAlignment(align);
                    let _ = f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
                    let _ = f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
                    // One baseline for every row, whatever font its characters come from.
                    let _ = f.SetLineSpacing(DWRITE_LINE_SPACING_METHOD_UNIFORM, 16.0, 12.0);
                    Ok(f)
                };

                // Its digits all have one width, so the numbers do not jitter.
                let ui = w!("Segoe UI");
                let fmt_title = make_fmt(&ui, 12.5, 600, DWRITE_TEXT_ALIGNMENT_LEADING)?;
                let fmt_strong = make_fmt(&ui, 12.0, 600, DWRITE_TEXT_ALIGNMENT_LEADING)?;
                let fmt_left = make_fmt(&ui, 11.0, 400, DWRITE_TEXT_ALIGNMENT_LEADING)?;
                let fmt_right = make_fmt(&ui, 11.0, 400, DWRITE_TEXT_ALIGNMENT_TRAILING)?;

                Ok(Self {
                    d2d,
                    wic,
                    dwrite,
                    fmt_title,
                    fmt_strong,
                    fmt_left,
                    fmt_right,
                    wic_bmp: None,
                    rt: None,
                    brush: None,
                    dib: None,
                    w_px: 0,
                    h_px: 0,
                    dpi_scale: 1.0,
                })
            }
        }

        fn ensure_size(&mut self, dpi_scale: f32) -> Result<(), String> {
            let s = dpi_scale.clamp(0.75, 4.0);
            let w_px = (PERF_WIN_W_DIP * s).round().max(120.0) as u32;
            let h_px = (PERF_WIN_H_DIP * s).round().max(120.0) as u32;
            if self.rt.is_some()
                && self.w_px == w_px
                && self.h_px == h_px
                && (self.dpi_scale - s).abs() < 0.005
            {
                return Ok(());
            }
            unsafe {
                let bmp = self
                    .wic
                    .CreateBitmap(w_px, h_px, &GUID_WICPixelFormat32bppPBGRA, WICBitmapCacheOnLoad)
                    .map_err(|e| format!("WIC CreateBitmap: {e}"))?;
                let dpi = 96.0 * s;
                let props = D2D1_RENDER_TARGET_PROPERTIES {
                    r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
                    pixelFormat: D2D1_PIXEL_FORMAT {
                        format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                    },
                    dpiX: dpi,
                    dpiY: dpi,
                    usage: D2D1_RENDER_TARGET_USAGE_NONE,
                    minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
                };
                let rt = self
                    .d2d
                    .CreateWicBitmapRenderTarget(&bmp, &props)
                    .map_err(|e| format!("CreateWicBitmapRenderTarget: {e}"))?;
                rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
                let brush = rt
                    .CreateSolidColorBrush(&col_f(255, 255, 255, 1.0), None)
                    .map_err(|e| format!("CreateSolidColorBrush: {e}"))?;
                let dib = DibBuffer::new(w_px, h_px)?;
                self.wic_bmp = Some(bmp);
                self.rt = Some(rt);
                self.brush = Some(brush);
                self.dib = Some(dib);
                self.w_px = w_px;
                self.h_px = h_px;
                self.dpi_scale = s;
                Ok(())
            }
        }

        /// Gives the bitmaps back while the window is closed. `ensure_size` makes new ones.
        fn release_pixels(&mut self) {
            self.brush = None;
            self.rt = None;
            self.wic_bmp = None;
            self.dib = None;
        }

        fn draw_text(
            rt: &ID2D1RenderTarget,
            brush: &ID2D1SolidColorBrush,
            fmt: &IDWriteTextFormat,
            text: &str,
            rect: D2D_RECT_F,
            col: D2D1_COLOR_F,
        ) {
            let wide: Vec<u16> = text.encode_utf16().collect();
            unsafe {
                brush.SetColor(&col);
                rt.DrawText(
                    &wide,
                    fmt,
                    &rect,
                    brush,
                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                    windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
                );
            }
        }

        fn fill_rr(
            rt: &ID2D1RenderTarget,
            brush: &ID2D1SolidColorBrush,
            rect: D2D_RECT_F,
            rad: f32,
            col: D2D1_COLOR_F,
        ) {
            let rr = D2D1_ROUNDED_RECT {
                rect,
                radiusX: rad,
                radiusY: rad,
            };
            unsafe {
                brush.SetColor(&col);
                rt.FillRoundedRectangle(&rr, brush);
            }
        }

        fn stroke_rr(
            rt: &ID2D1RenderTarget,
            brush: &ID2D1SolidColorBrush,
            rect: D2D_RECT_F,
            rad: f32,
            col: D2D1_COLOR_F,
            stroke: f32,
        ) {
            let rr = D2D1_ROUNDED_RECT {
                rect,
                radiusX: rad,
                radiusY: rad,
            };
            unsafe {
                brush.SetColor(&col);
                rt.DrawRoundedRectangle(&rr, brush, stroke, None);
            }
        }

        fn draw_line(
            rt: &ID2D1RenderTarget,
            brush: &ID2D1SolidColorBrush,
            x0: f32,
            y0: f32,
            x1: f32,
            y1: f32,
            col: D2D1_COLOR_F,
            stroke: f32,
        ) {
            unsafe {
                brush.SetColor(&col);
                rt.DrawLine(
                    Vector2 { X: x0, Y: y0 },
                    Vector2 { X: x1, Y: y1 },
                    brush,
                    stroke,
                    None,
                );
            }
        }

        fn draw_plot_box(
            rt: &ID2D1RenderTarget,
            brush: &ID2D1SolidColorBrush,
            rect: D2D_RECT_F,
            bg: D2D1_COLOR_F,
            grid: D2D1_COLOR_F,
        ) {
            Self::fill_rr(rt, brush, rect, 5.0, bg);
            let inset = D2D_RECT_F {
                left: rect.left + 0.5,
                top: rect.top + 0.5,
                right: rect.right - 0.5,
                bottom: rect.bottom - 0.5,
            };
            Self::stroke_rr(rt, brush, inset, 4.5, grid, 1.0);
            let mid_y = (rect.top + rect.bottom) * 0.5;
            Self::draw_line(rt, brush, rect.left + 1.0, mid_y, rect.right - 1.0, mid_y, grid, 1.0);
        }

        fn draw_dashed_hline(
            rt: &ID2D1RenderTarget,
            brush: &ID2D1SolidColorBrush,
            x0: f32,
            x1: f32,
            y: f32,
            col: D2D1_COLOR_F,
        ) {
            let mut x = x0;
            while x < x1 {
                let xe = (x + 5.0).min(x1);
                Self::draw_line(rt, brush, x, y, xe, y, col, 1.0);
                x += 9.0;
            }
        }

        fn draw_trace<F>(
            rt: &ID2D1RenderTarget,
            brush: &ID2D1SolidColorBrush,
            plot: D2D_RECT_F,
            snap: &PerfMonitorSnapshot,
            y_max: f32,
            color_of: impl Fn(&perf_monitor::PerfSample) -> D2D1_COLOR_F,
            stroke: f32,
            value_of: F,
        ) where
            F: Fn(&perf_monitor::PerfSample) -> f32,
        {
            let n = snap.len;
            if n < 2 || y_max <= 0.0 {
                return;
            }
            let w = plot.right - plot.left;
            let h = plot.bottom - plot.top;
            let step_x = (w - 2.0) / (HISTORY_LEN.saturating_sub(1) as f32);
            let start_offset = (HISTORY_LEN - n) as f32;
            let inv_max = 1.0 / y_max;
            let y_bot = plot.bottom - 1.5;
            let usable_h = (h - 3.0).max(1.0);

            let mut prev = &snap.samples[snap.head % HISTORY_LEN];
            let mut prev_x = 0.0f32;
            let mut prev_y = 0.0f32;
            for i in 0..n {
                let s = &snap.samples[(snap.head + i) % HISTORY_LEN];
                let v = value_of(s);
                let t = if v.is_finite() {
                    (v * inv_max).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let px = plot.left + 1.0 + (start_offset + i as f32) * step_x;
                let py = y_bot - t * usable_h;
                if i > 0 {
                    // Both sides of a peak belong to its sample.
                    let col = color_of(if py < prev_y { s } else { prev });
                    Self::draw_line(rt, brush, prev_x, prev_y, px, py, col, stroke);
                }
                prev = s;
                prev_x = px;
                prev_y = py;
            }
        }

        fn draw_pin_icon(
            rt: &ID2D1RenderTarget,
            brush: &ID2D1SolidColorBrush,
            cx: f32,
            cy: f32,
            pinned: bool,
            col: D2D1_COLOR_F,
        ) {
            if pinned {
                // Angled filled thumbtack head + pin shaft
                let head = D2D_RECT_F {
                    left: cx - 3.6,
                    top: cy - 4.6,
                    right: cx + 3.6,
                    bottom: cy - 2.4,
                };
                Self::fill_rr(rt, brush, head, 1.0, col);
                let body = D2D_RECT_F {
                    left: cx - 2.2,
                    top: cy - 2.6,
                    right: cx + 2.2,
                    bottom: cy + 0.8,
                };
                Self::fill_rr(rt, brush, body, 0.8, col);
                Self::draw_line(rt, brush, cx - 4.2, cy + 0.8, cx + 4.2, cy + 0.8, col, 1.25);
                Self::draw_line(rt, brush, cx, cy + 0.8, cx, cy + 4.8, col, 1.3);
            } else {
                // Outlined unpinned thumbtack
                Self::draw_line(rt, brush, cx - 3.4, cy - 4.2, cx + 3.4, cy - 4.2, col, 1.2);
                Self::draw_line(rt, brush, cx - 2.1, cy - 4.2, cx - 2.1, cy + 0.8, col, 1.1);
                Self::draw_line(rt, brush, cx + 2.1, cy - 4.2, cx + 2.1, cy + 0.8, col, 1.1);
                Self::draw_line(rt, brush, cx - 4.0, cy + 0.8, cx + 4.0, cy + 0.8, col, 1.2);
                Self::draw_line(rt, brush, cx, cy + 0.8, cx, cy + 4.8, col, 1.2);
            }
        }

        fn draw_close_icon(
            rt: &ID2D1RenderTarget,
            brush: &ID2D1SolidColorBrush,
            cx: f32,
            cy: f32,
            col: D2D1_COLOR_F,
        ) {
            let d = 3.8;
            Self::draw_line(rt, brush, cx - d, cy - d, cx + d, cy + d, col, 1.35);
            Self::draw_line(rt, brush, cx + d, cy - d, cx - d, cy + d, col, 1.35);
        }

        fn render(
            &mut self,
            snap: &PerfMonitorSnapshot,
            pinned: bool,
            hover: Option<HeaderButton>,
            pressed: bool,
            lang: ResolvedLang,
            dpi_scale: f32,
        ) -> Result<(), String> {
            self.ensure_size(dpi_scale)?;
            let _ = &self.dwrite;
            let rt = self.rt.as_ref().ok_or("no rt")?;
            let brush = self.brush.as_ref().ok_or("no brush")?;
            let wic_bmp = self.wic_bmp.as_ref().ok_or("no wic_bmp")?;
            let dib = self.dib.as_ref().ok_or("no dib")?;

            let w = PERF_WIN_W_DIP;
            let h = PERF_WIN_H_DIP;
            let chart_w = w - PAD_X * 2.0;

            let cur = snap.latest;
            let budget = if cur.frame_budget_ms > 0.1 {
                cur.frame_budget_ms
            } else {
                16.67
            };
            let frame_col = frame_color(&cur);
            let col_cpu = col_f(56, 189, 248, 1.0);
            let col_gpu = col_f(251, 146, 60, 1.0);
            let col_disk = col_f(52, 211, 153, 1.0);
            let col_net = col_f(167, 139, 250, 1.0);
            let txt_hi = col_f(244, 246, 250, 0.96);
            let txt_mid = col_f(192, 200, 216, 0.84);
            let grid_col = col_f(255, 255, 255, 0.085);
            let bg_plot = col_f(255, 255, 255, 0.04);

            let (pin_r, close_r) = header_button_rects();
            let t = |text: &'static str| i18n::ui_label_for(text, lang);
            let line = |fmt: &IDWriteTextFormat, text: &str, x0: f32, x1: f32, y: f32, col| {
                let rect = D2D_RECT_F { left: x0, top: y, right: x1, bottom: y + 16.0 };
                Self::draw_text(rt, brush, fmt, text, rect, col);
            };
            let (left, right) = (PAD_X, PAD_X + chart_w);
            // The largest value of a chart, in its corner, on a plate that keeps the curves off it.
            let scale_mark = |plot: D2D_RECT_F, text: &str| {
                let plate = D2D_RECT_F {
                    left: plot.right - 9.0 - text.len() as f32 * 6.2,
                    top: plot.top + 2.0,
                    right: plot.right - 2.0,
                    bottom: plot.top + 16.0,
                };
                Self::fill_rr(rt, brush, plate, 3.0, col_f(24, 26, 32, 0.80));
                line(&self.fmt_right, text, plot.left, plot.right - 5.0, plot.top + 1.0, txt_mid);
            };

            unsafe {
                rt.BeginDraw();
                rt.Clear(Some(&col_f(0, 0, 0, 0.0)));

                // Matte dark rounded card (no glass shader overhead)
                Self::fill_rr(
                    rt,
                    brush,
                    D2D_RECT_F {
                        left: 0.0,
                        top: 0.0,
                        right: w,
                        bottom: h,
                    },
                    12.0,
                    col_f(14, 16, 22, 0.90),
                );
                Self::stroke_rr(
                    rt,
                    brush,
                    D2D_RECT_F {
                        left: 0.5,
                        top: 0.5,
                        right: w - 0.5,
                        bottom: h - 0.5,
                    },
                    11.5,
                    col_f(255, 255, 255, 0.14),
                    1.0,
                );

                // Header bar: status dot + AM-Light + Pin + Close
                brush.SetColor(&frame_col);
                rt.FillEllipse(
                    &D2D1_ELLIPSE {
                        point: Vector2 {
                            X: PAD_X + 3.0,
                            Y: 18.0,
                        },
                        radiusX: 3.0,
                        radiusY: 3.0,
                    },
                    brush,
                );
                // The bar names the button under the pointer, in place of a tooltip.
                let title = match hover {
                    Some(HeaderButton::Pin) if pinned => t("取消置顶"),
                    Some(HeaderButton::Pin) => t("窗口置顶"),
                    Some(HeaderButton::Close) => t("关闭性能监视"),
                    None => "AM Light".into(),
                };
                line(&self.fmt_title, &title, left + 12.0, pin_r.0 - 4.0, 10.0, txt_hi);

                // Pin button
                if hover == Some(HeaderButton::Pin) {
                    Self::fill_rr(
                        rt,
                        brush,
                        D2D_RECT_F {
                            left: pin_r.0,
                            top: pin_r.1,
                            right: pin_r.0 + pin_r.2,
                            bottom: pin_r.1 + pin_r.3,
                        },
                        6.0,
                        col_f(255, 255, 255, if pressed { 0.22 } else { 0.12 }),
                    );
                } else if pinned {
                    Self::fill_rr(
                        rt,
                        brush,
                        D2D_RECT_F {
                            left: pin_r.0,
                            top: pin_r.1,
                            right: pin_r.0 + pin_r.2,
                            bottom: pin_r.1 + pin_r.3,
                        },
                        6.0,
                        col_f(56, 189, 248, 0.16),
                    );
                }
                Self::draw_pin_icon(
                    rt,
                    brush,
                    pin_r.0 + pin_r.2 * 0.5,
                    pin_r.1 + pin_r.3 * 0.5,
                    pinned,
                    if pinned {
                        col_cpu
                    } else if hover == Some(HeaderButton::Pin) {
                        txt_hi
                    } else {
                        txt_mid
                    },
                );

                // Close button
                if hover == Some(HeaderButton::Close) {
                    Self::fill_rr(
                        rt,
                        brush,
                        D2D_RECT_F {
                            left: close_r.0,
                            top: close_r.1,
                            right: close_r.0 + close_r.2,
                            bottom: close_r.1 + close_r.3,
                        },
                        6.0,
                        col_f(248, 113, 113, if pressed { 0.50 } else { 0.28 }),
                    );
                }
                Self::draw_close_icon(
                    rt,
                    brush,
                    close_r.0 + close_r.2 * 0.5,
                    close_r.1 + close_r.3 * 0.5,
                    if hover == Some(HeaderButton::Close) {
                        col_f(255, 255, 255, 0.98)
                    } else {
                        txt_mid
                    },
                );

                // Subtle header divider
                Self::draw_line(
                    rt,
                    brush,
                    PAD_X,
                    HEADER_H + 1.0,
                    w - PAD_X,
                    HEADER_H + 1.0,
                    col_f(255, 255, 255, 0.08),
                    1.0,
                );

                let mut cy = HEADER_H + 7.0;

                // 1. Frame Time Peak Sparkline
                line(&self.fmt_strong, &format!("{:.0} FPS", cur.fps), left, left + 90.0, cy, frame_col);
                let times = format!(
                    "{} {:.1} ms · {} {:.1} ms",
                    t("平均"),
                    cur.frame_ms_avg,
                    t("最长"),
                    cur.frame_ms_peak
                );
                line(&self.fmt_right, &times, left + 80.0, right, cy, txt_mid);
                cy += 19.0;

                let f_plot = D2D_RECT_F {
                    left: PAD_X,
                    top: cy,
                    right: PAD_X + chart_w,
                    bottom: cy + CHART_H_FRAME,
                };
                let f_max = (snap.peak_frame_ms * 1.15).max(budget * 1.4).max(16.7);
                Self::draw_plot_box(rt, brush, f_plot, bg_plot, grid_col);
                let by = (f_plot.bottom - (budget / f_max).clamp(0.0, 1.0) * CHART_H_FRAME)
                    .clamp(f_plot.top + 1.0, f_plot.bottom - 1.0);
                Self::draw_dashed_hline(
                    rt,
                    brush,
                    f_plot.left + 2.0,
                    f_plot.right - 2.0,
                    by,
                    col_f(255, 255, 255, 0.25),
                );
                Self::draw_trace(rt, brush, f_plot, snap, f_max, frame_color, 1.35, |s| {
                    s.frame_ms_peak
                });
                scale_mark(f_plot, &format!("{f_max:.0} ms"));
                cy += CHART_H_FRAME + 9.0;

                // 2. CPU / GPU / RAM / VRAM + Dual Trace
                let cpu = format!("CPU {:.1}%", cur.cpu_pct);
                line(&self.fmt_strong, &cpu, left, left + 84.0, cy, col_cpu);
                // "≈": an estimate, Windows gives no reading.
                let about = if cur.gpu_from_pdh { "" } else { "≈" };
                let gpu = format!("GPU {about}{:.1}%", cur.gpu_pct);
                line(&self.fmt_strong, &gpu, left + 84.0, left + 180.0, cy, col_gpu);
                let ram = format!("{} {}", t("内存"), format_mem_mb(cur.ram_mb));
                line(&self.fmt_right, &ram, left + 170.0, right, cy, txt_mid);
                cy += 16.0;
                let private = format!("{} {}", t("私有内存"), format_mem_mb(cur.ram_private_mb));
                line(&self.fmt_left, &private, left, left + 140.0, cy, txt_mid);
                let mut vram = format!("{} {}", t("显存"), format_mem_mb(cur.vram_mb));
                if snap.vram_budget_mb > 1.0 {
                    vram = format!("{vram} / {}", format_mem_mb(snap.vram_budget_mb));
                }
                line(&self.fmt_right, &vram, left + 110.0, right, cy, txt_mid);
                cy += 19.0;

                let cg_plot = D2D_RECT_F {
                    left: PAD_X,
                    top: cy,
                    right: PAD_X + chart_w,
                    bottom: cy + CHART_H_DUAL,
                };
                let cg_max = (snap.peak_cpu_gpu_pct * 1.25).clamp(25.0, 100.0);
                Self::draw_plot_box(rt, brush, cg_plot, bg_plot, grid_col);
                Self::draw_trace(rt, brush, cg_plot, snap, cg_max, |_| col_gpu, 1.25, |s| {
                    s.gpu_pct
                });
                Self::draw_trace(rt, brush, cg_plot, snap, cg_max, |_| col_cpu, 1.35, |s| {
                    s.cpu_pct
                });
                scale_mark(cg_plot, &format!("{cg_max:.0}%"));
                cy += CHART_H_DUAL + 9.0;

                // 3. Disk & Network (AM-Light Only) + Dual Trace
                let disk = format!(
                    "{} {} · {} {}",
                    t("读取"),
                    format_rate_bps(cur.disk_read_bps),
                    t("写入"),
                    format_rate_bps(cur.disk_write_bps)
                );
                line(&self.fmt_strong, &t("磁盘"), left, left + 70.0, cy, col_disk);
                line(&self.fmt_right, &disk, left + 60.0, right, cy, txt_mid);
                cy += 16.0;
                let net = format!(
                    "↓ {} · ↑ {}",
                    format_rate_bps(cur.net_rx_bps),
                    format_rate_bps(cur.net_tx_bps)
                );
                line(&self.fmt_strong, &t("网络"), left, left + 70.0, cy, col_net);
                line(&self.fmt_right, &net, left + 60.0, right, cy, txt_mid);
                cy += 19.0;

                let io_plot = D2D_RECT_F {
                    left: PAD_X,
                    top: cy,
                    right: PAD_X + chart_w,
                    bottom: cy + CHART_H_DUAL,
                };
                let io_max = (snap.peak_io_bps * 1.15).max(64.0 * 1024.0);
                Self::draw_plot_box(rt, brush, io_plot, bg_plot, grid_col);
                Self::draw_trace(rt, brush, io_plot, snap, io_max, |_| col_disk, 1.25, |s| {
                    s.disk_read_bps + s.disk_write_bps
                });
                Self::draw_trace(rt, brush, io_plot, snap, io_max, |_| col_net, 1.35, |s| {
                    s.net_rx_bps + s.net_tx_bps
                });
                scale_mark(io_plot, &format_rate_bps(io_max));

                rt.EndDraw(None, None)
                    .map_err(|e| format!("perf_window EndDraw: {e}"))?;
                let slice =
                    std::slice::from_raw_parts_mut(dib.bits, (dib.w * dib.h * 4) as usize);
                wic_bmp
                    .CopyPixels(std::ptr::null(), dib.w * 4, slice)
                    .map_err(|e| format!("WIC CopyPixels: {e}"))?;
            }
            Ok(())
        }

        fn present_layered(&self, hwnd: HWND, pos: (i32, i32)) {
            let Some(ref dib) = self.dib else {
                return;
            };
            unsafe {
                let pt_dst = POINT { x: pos.0, y: pos.1 };
                let size = SIZE {
                    cx: dib.w as i32,
                    cy: dib.h as i32,
                };
                let pt_src = POINT { x: 0, y: 0 };
                let blend = BLENDFUNCTION {
                    BlendOp: AC_SRC_OVER as u8,
                    BlendFlags: 0,
                    SourceConstantAlpha: 255,
                    AlphaFormat: AC_SRC_ALPHA as u8,
                };
                let _ = UpdateLayeredWindow(
                    hwnd,
                    None,
                    Some(&pt_dst),
                    Some(&size),
                    Some(dib.mem_dc),
                    Some(&pt_src),
                    COLORREF(0),
                    Some(&blend),
                    ULW_ALPHA,
                );
            }
        }
    }

    struct WinState {
        shared: Arc<SharedState>,
        hwnd: HWND,
        surface: WicD2dSurface,
        pinned: bool,
        hover: Option<HeaderButton>,
        /// Button the mouse went down on; it acts when released there.
        pressed: Option<HeaderButton>,
        leave_tracked: bool,
        dragging: bool,
        drag_offset: (i32, i32),
        pos: Option<(i32, i32)>,
        dpi_scale: f32,
        last_seq: u64,
        last_lang: u8,
        last_pinned: bool,
        last_dpi_bits: u32,
        dirty: bool,
        cursor_arrow: windows::Win32::UI::WindowsAndMessaging::HCURSOR,
        cursor_hand: windows::Win32::UI::WindowsAndMessaging::HCURSOR,
        cursor_move: windows::Win32::UI::WindowsAndMessaging::HCURSOR,
    }

    thread_local! {
        static TL_WIN: RefCell<Option<WinState>> = const { RefCell::new(None) };
    }

    unsafe fn window_dpi_scale(hwnd: HWND) -> f32 {
        (crate::win_compat::get_dpi_for_window(hwnd) as f32 / 96.0).clamp(1.0, 3.0)
    }

    fn size_px(dpi_scale: f32) -> (i32, i32) {
        let px = |dip: f32| (dip * dpi_scale).round() as i32;
        (px(PERF_WIN_W_DIP), px(PERF_WIN_H_DIP))
    }

    unsafe fn work_area(monitor: HMONITOR) -> (i32, i32, i32, i32) {
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(monitor, &mut mi).as_bool() {
            (mi.rcWork.left, mi.rcWork.top, mi.rcWork.right, mi.rcWork.bottom)
        } else {
            virtual_screen_bounds()
        }
    }

    unsafe fn virtual_screen_bounds() -> (i32, i32, i32, i32) {
        let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(320);
        let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(240);
        (vx, vy, vx + vw, vy + vh)
    }

    /// Current place; the first time, the upper right of the screen with the main window.
    unsafe fn window_pos(st: &mut WinState) -> (i32, i32) {
        if let Some(p) = st.pos {
            return p;
        }
        let (w_px, h_px) = size_px(st.dpi_scale);
        let main = st.shared.main_hwnd.load(Ordering::Acquire);
        let monitor = MonitorFromWindow(HWND(main as *mut _), MONITOR_DEFAULTTONEAREST);
        let p = default_window_pos(work_area(monitor), w_px, h_px, st.dpi_scale);
        st.pos = Some(p);
        p
    }

    /// Puts the whole window on the nearest screen: that screen may have been unplugged or resized,
    /// and between two screens of different height there are places nobody sees.
    unsafe fn keep_on_screen(st: &mut WinState) {
        if st.dragging {
            return;
        }
        let (x, y) = window_pos(st);
        let (w_px, h_px) = size_px(st.dpi_scale);
        let center = POINT { x: x + w_px / 2, y: y + h_px / 2 };
        let monitor = MonitorFromPoint(center, MONITOR_DEFAULTTONEAREST);
        st.pos = Some(clamp_window_pos(x, y, w_px, h_px, work_area(monitor)));
    }

    unsafe fn apply_topmost(hwnd: HWND, pinned: bool) {
        let _ = SetWindowPos(
            hwnd,
            Some(if pinned { HWND_TOPMOST } else { HWND_NOTOPMOST }),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }

    unsafe fn render_if_needed(st: &mut WinState, force: bool) {
        let snap = perf_monitor::snapshot();
        let lang_u8 = st.shared.lang.load(Ordering::Acquire);
        let dpi_bits = st.dpi_scale.to_bits();
        let changed = force
            || st.dirty
            || snap.seq != st.last_seq
            || lang_u8 != st.last_lang
            || st.pinned != st.last_pinned
            || dpi_bits != st.last_dpi_bits;
        if !changed {
            return;
        }
        let lang = resolved_from_app_lang(u8_to_lang(lang_u8));
        if st
            .surface
            .render(&snap, st.pinned, st.hover, st.pressed.is_some(), lang, st.dpi_scale)
            .is_ok()
        {
            let pos = window_pos(st);
            st.surface.present_layered(st.hwnd, pos);
            st.last_seq = snap.seq;
            st.last_lang = lang_u8;
            st.last_pinned = st.pinned;
            st.last_dpi_bits = dpi_bits;
            st.dirty = false;
        }
    }

    /// Redraws the window for a screen of another scale, at `to` unless it is being dragged.
    unsafe fn change_scale(st: &mut WinState, scale: f32, to: Option<(i32, i32)>) {
        let mut pt = POINT::default();
        if st.dragging && GetCursorPos(&mut pt).is_ok() {
            // The same spot of the window stays under the pointer.
            let k = scale / st.dpi_scale;
            let at = |v: i32| (v as f32 * k).round() as i32;
            st.drag_offset = (at(st.drag_offset.0), at(st.drag_offset.1));
            st.pos = Some((pt.x - st.drag_offset.0, pt.y - st.drag_offset.1));
        } else if to.is_some() {
            st.pos = to;
        }
        st.dpi_scale = scale;
        keep_on_screen(st);
        render_if_needed(st, true);
    }

    /// A move of our own to another screen sends `WM_DPICHANGED` while `st` is in use, and the
    /// handler cannot get at it. So look after such a move.
    unsafe fn follow_scale(st: &mut WinState) {
        let scale = window_dpi_scale(st.hwnd);
        if (scale - st.dpi_scale).abs() > 0.01 {
            change_scale(st, scale, None);
        }
    }

    unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        match msg {
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
            WM_SETCURSOR => {
                let mut set = false;
                TL_WIN.with(|cell| {
                    if let Ok(b) = cell.try_borrow() {
                        if let Some(st) = b.as_ref() {
                            let cur = if st.dragging {
                                st.cursor_move
                            } else if st.hover.is_some() {
                                st.cursor_hand
                            } else {
                                st.cursor_arrow
                            };
                            let _ = SetCursor(Some(cur));
                            set = true;
                        }
                    }
                });
                if set {
                    LRESULT(1)
                } else {
                    DefWindowProcW(hwnd, msg, wp, lp)
                }
            }
            WM_MOUSEMOVE => {
                let px = (lp.0 as i16) as f32;
                let py = ((lp.0 >> 16) as i16) as f32;
                let mut arm_leave = false;
                TL_WIN.with(|cell| {
                    if let Ok(mut b) = cell.try_borrow_mut() {
                        if let Some(st) = b.as_mut() {
                            if !st.leave_tracked {
                                st.leave_tracked = true;
                                arm_leave = true;
                            }
                            if st.dragging {
                                let mut pt = POINT::default();
                                if GetCursorPos(&mut pt).is_ok() {
                                    let (w_px, h_px) = size_px(st.dpi_scale);
                                    let next = clamp_window_pos(
                                        pt.x - st.drag_offset.0,
                                        pt.y - st.drag_offset.1,
                                        w_px,
                                        h_px,
                                        virtual_screen_bounds(),
                                    );
                                    st.pos = Some(next);
                                    st.surface.present_layered(hwnd, next);
                                    follow_scale(st);
                                }
                            } else {
                                let hit = hit_test_header_button(px / st.dpi_scale, py / st.dpi_scale)
                                    .filter(|&b| st.pressed.is_none_or(|p| p == b));
                                if hit != st.hover {
                                    st.hover = hit;
                                    st.dirty = true;
                                    render_if_needed(st, false);
                                }
                            }
                        }
                    }
                });
                if arm_leave {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = TrackMouseEvent(&mut tme);
                }
                LRESULT(0)
            }
            WM_MOUSELEAVE_MSG => {
                TL_WIN.with(|cell| {
                    if let Ok(mut b) = cell.try_borrow_mut() {
                        if let Some(st) = b.as_mut() {
                            st.leave_tracked = false;
                            if st.hover.take().is_some() {
                                st.dirty = true;
                                render_if_needed(st, false);
                            }
                        }
                    }
                });
                LRESULT(0)
            }
            WM_LBUTTONDOWN => {
                let px = (lp.0 as i16) as f32;
                let py = ((lp.0 >> 16) as i16) as f32;
                TL_WIN.with(|cell| {
                    if let Ok(mut b) = cell.try_borrow_mut() {
                        if let Some(st) = b.as_mut() {
                            st.pressed = hit_test_header_button(px / st.dpi_scale, py / st.dpi_scale);
                            let mut pt = POINT::default();
                            if st.pressed.is_some() {
                                st.hover = st.pressed;
                                st.dirty = true;
                                render_if_needed(st, false);
                            } else if GetCursorPos(&mut pt).is_ok() {
                                let pos = window_pos(st);
                                st.dragging = true;
                                st.drag_offset = (pt.x - pos.0, pt.y - pos.1);
                            }
                        }
                    }
                });
                let _ = SetCapture(hwnd);
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                let px = (lp.0 as i16) as f32;
                let py = ((lp.0 >> 16) as i16) as f32;
                let mut to_main: Option<(isize, PerfWindowCmd, i64)> = None;
                let mut toggle_topmost: Option<bool> = None;
                TL_WIN.with(|cell| {
                    if let Ok(mut b) = cell.try_borrow_mut() {
                        if let Some(st) = b.as_mut() {
                            let main = st.shared.main_hwnd.load(Ordering::Acquire);
                            let hit = hit_test_header_button(px / st.dpi_scale, py / st.dpi_scale);
                            let clicked = st.pressed.take().filter(|&b| hit == Some(b));
                            st.dirty = true;
                            if std::mem::take(&mut st.dragging) {
                                keep_on_screen(st);
                                let packed = pack_pos(window_pos(st));
                                if st.shared.saved_pos.swap(packed, Ordering::AcqRel) != packed {
                                    to_main = Some((main, PerfWindowCmd::Moved, packed));
                                }
                            }
                            match clicked {
                                Some(HeaderButton::Close) => {
                                    st.hover = None;
                                    st.shared.visible.store(false, Ordering::Release);
                                    let _ = ShowWindow(hwnd, SW_HIDE);
                                    to_main = Some((main, PerfWindowCmd::Close, 0));
                                }
                                Some(HeaderButton::Pin) => {
                                    st.pinned = !st.pinned;
                                    toggle_topmost = Some(st.pinned);
                                }
                                None => {}
                            }
                            render_if_needed(st, false);
                        }
                    }
                });
                let _ = ReleaseCapture();
                if let Some(pinned) = toggle_topmost {
                    apply_topmost(hwnd, pinned);
                }
                if let Some((main, cmd, value)) = to_main.filter(|m| m.0 != 0) {
                    let _ = PostMessageW(
                        Some(HWND(main as *mut _)),
                        WM_APP_PERF_MONITOR_CMD,
                        WPARAM(cmd as usize),
                        LPARAM(value as isize),
                    );
                }
                LRESULT(0)
            }
            WM_CAPTURECHANGED => {
                TL_WIN.with(|cell| {
                    if let Ok(mut b) = cell.try_borrow_mut() {
                        if let Some(st) = b.as_mut() {
                            st.dragging = false;
                            st.pressed = None;
                        }
                    }
                });
                LRESULT(0)
            }
            WM_DISPLAYCHANGE | WM_SETTINGCHANGE => {
                TL_WIN.with(|cell| {
                    if let Ok(mut b) = cell.try_borrow_mut() {
                        if let Some(st) = b.as_mut() {
                            if st.shared.visible.load(Ordering::Acquire) {
                                keep_on_screen(st);
                                st.dirty = true;
                                render_if_needed(st, false);
                                follow_scale(st);
                            }
                        }
                    }
                });
                LRESULT(0)
            }
            WM_DPICHANGED => {
                let new_dpi = (wp.0 & 0xFFFF) as f32;
                if new_dpi >= 72.0 {
                    TL_WIN.with(|cell| {
                        if let Ok(mut b) = cell.try_borrow_mut() {
                            if let Some(st) = b.as_mut() {
                                let wanted = lp.0 as *const RECT;
                                let to = (!wanted.is_null()).then(|| ((*wanted).left, (*wanted).top));
                                change_scale(st, (new_dpi / 96.0).clamp(1.0, 3.0), to);
                            }
                        }
                    });
                }
                LRESULT(0)
            }
            WM_PM_SYNC => {
                let vis = wp.0 != 0;
                TL_WIN.with(|cell| {
                    if let Ok(mut b) = cell.try_borrow_mut() {
                        if let Some(st) = b.as_mut() {
                            if vis {
                                keep_on_screen(st);
                                st.dirty = true;
                                render_if_needed(st, true);
                                follow_scale(st);
                                apply_topmost(hwnd, st.pinned);
                                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                            } else {
                                st.dragging = false;
                                st.hover = None;
                                let _ = ShowWindow(hwnd, SW_HIDE);
                                st.surface.release_pixels();
                            }
                        }
                    }
                });
                LRESULT(0)
            }
            WM_PM_QUIT => {
                let _ = DestroyWindow(hwnd);
                LRESULT(0)
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }

    fn run_window_thread(shared: Arc<SharedState>) {
        unsafe {
            let com_ok = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
            let surface = match WicD2dSurface::new() {
                Ok(s) => s,
                Err(e) => {
                    crate::logger::warn("perf_window", &format!("D2D/WIC init failed: {e}"));
                    if com_ok {
                        CoUninitialize();
                    }
                    return;
                }
            };
            let inst = GetModuleHandleW(None).unwrap_or_default();
            let class = w!("AMLightPerfMonitorWindow");
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(wnd_proc),
                hInstance: inst.into(),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                lpszClassName: class,
                ..Default::default()
            };
            RegisterClassExW(&wc);

            let title = HSTRING::from("AM Light · 性能监视");
            let hwnd = match CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
                class,
                &title,
                WS_POPUP,
                -32000,
                -32000,
                PERF_WIN_W_DIP as i32,
                PERF_WIN_H_DIP as i32,
                None,
                None,
                Some(inst.into()),
                None,
            ) {
                Ok(h) => h,
                Err(e) => {
                    crate::logger::warn("perf_window", &format!("CreateWindowExW failed: {e}"));
                    if com_ok {
                        CoUninitialize();
                    }
                    return;
                }
            };

            let saved = shared.saved_pos.load(Ordering::Acquire);
            let pos = (saved != NO_POS).then(|| unpack_pos(saved));
            let dpi_scale = match pos {
                // The middle, as in `keep_on_screen`; the exact size does not matter for that.
                Some((x, y)) => {
                    let near = (x + PERF_WIN_W_DIP as i32 / 2, y + PERF_WIN_H_DIP as i32 / 2);
                    (crate::win_compat::get_dpi_near(near) as f32 / 96.0).clamp(1.0, 3.0)
                }
                None => window_dpi_scale(HWND(shared.main_hwnd.load(Ordering::Acquire) as *mut _)),
            };
            let mut st = WinState {
                shared: Arc::clone(&shared),
                hwnd,
                surface,
                pinned: true,
                hover: None,
                pressed: None,
                leave_tracked: false,
                dragging: false,
                drag_offset: (0, 0),
                pos,
                dpi_scale,
                last_seq: u64::MAX,
                last_lang: shared.lang.load(Ordering::Acquire),
                last_pinned: true,
                last_dpi_bits: dpi_scale.to_bits(),
                dirty: true,
                cursor_arrow: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                cursor_hand: LoadCursorW(None, IDC_HAND).unwrap_or_default(),
                cursor_move: LoadCursorW(None, IDC_SIZEALL).unwrap_or_default(),
            };
            shared.win_hwnd.store(hwnd.0 as isize, Ordering::SeqCst);
            if shared.visible.load(Ordering::SeqCst) {
                keep_on_screen(&mut st);
                render_if_needed(&mut st, true);
                apply_topmost(hwnd, st.pinned);
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            }
            TL_WIN.with(|cell| *cell.borrow_mut() = Some(st));

            let timer: Option<HANDLE> =
                CreateWaitableTimerExW(None, None, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS.0)
                    .ok();

            let mut msg = MSG::default();
            // Asked to end before there was a window to tell.
            let mut running = !shared.quit.load(Ordering::SeqCst);
            while running {
                let visible = shared.visible.load(Ordering::Acquire);
                if visible {
                    if let Some(th) = timer {
                        let due = -(SAMPLE_TICK_MS * 10_000);
                        let _ = SetWaitableTimer(th, &due, 0, None, None, false);
                        let _ = MsgWaitForMultipleObjectsEx(
                            Some(&[th]),
                            120,
                            QS_ALLINPUT,
                            MWMO_INPUTAVAILABLE,
                        );
                    } else {
                        let _ = MsgWaitForMultipleObjectsEx(
                            None,
                            SAMPLE_TICK_MS as u32,
                            QS_ALLINPUT,
                            MWMO_INPUTAVAILABLE,
                        );
                    }
                } else {
                    let _ = MsgWaitForMultipleObjectsEx(
                        None,
                        INFINITE,
                        QS_ALLINPUT,
                        MWMO_INPUTAVAILABLE,
                    );
                }

                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    if msg.message == WM_QUIT {
                        running = false;
                        break;
                    }
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                if !running {
                    break;
                }
                if shared.visible.load(Ordering::Acquire) {
                    TL_WIN.with(|cell| {
                        if let Ok(mut b) = cell.try_borrow_mut() {
                            if let Some(st) = b.as_mut() {
                                render_if_needed(st, false);
                            }
                        }
                    });
                }
            }

            if let Some(th) = timer {
                let _ = CloseHandle(th);
            }
            shared.win_hwnd.store(0, Ordering::Release);
            TL_WIN.with(|cell| *cell.borrow_mut() = None);
            if com_ok {
                CoUninitialize();
            }
        }
    }

    /// Test-only helper that renders the standalone perf window offscreen via WIC Direct2D
    /// and returns un-premultiplied BGRA pixels `(w, h, bgra)`.
    #[cfg(test)]
    pub fn render_perf_window_to_bgra(
        snap: &PerfMonitorSnapshot,
        pinned: bool,
        hover: Option<HeaderButton>,
        dpi_scale: f32,
    ) -> Result<(u32, u32, Vec<u8>), String> {
        unsafe {
            let com_ok = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
            let res = (|| -> Result<(u32, u32, Vec<u8>), String> {
                let mut surf = WicD2dSurface::new()?;
                surf.render(snap, pinned, hover, false, i18n::active_resolved_language(), dpi_scale)?;
                let dib = surf.dib.as_ref().ok_or("no dib")?;
                let pixels =
                    std::slice::from_raw_parts(dib.bits, (dib.w * dib.h * 4) as usize).to_vec();
                Ok((dib.w, dib.h, pixels))
            })();
            if com_ok {
                CoUninitialize();
            }
            res
        }
    }

    /// Test-only helper saving a rendered standalone perf window PNG proof via WIC.
    #[cfg(test)]
    pub fn render_perf_window_proof_png(
        snap: &PerfMonitorSnapshot,
        pinned: bool,
        hover: Option<HeaderButton>,
        dpi_scale: f32,
        out_path: &Path,
    ) -> Result<(), String> {
        let (w, h, bgra) = render_perf_window_to_bgra(snap, pinned, hover, dpi_scale)?;
        if let Some(parent) = out_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        unsafe {
            use windows::Win32::Graphics::Imaging::{
                GUID_ContainerFormatPng, WICBitmapEncoderNoCache,
            };
            let com_ok = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
            let res = (|| -> Result<(), String> {
                let wic: IWICImagingFactory =
                    CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                        .map_err(|e| format!("WIC factory: {e}"))?;
                let stream = wic.CreateStream().map_err(|e| format!("CreateStream: {e}"))?;
                let wide_path = HSTRING::from(out_path.as_os_str());
                stream
                    .InitializeFromFilename(&wide_path, 0x4000_0000 /* GENERIC_WRITE */)
                    .map_err(|e| format!("InitializeFromFilename: {e}"))?;
                let encoder = wic
                    .CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())
                    .map_err(|e| format!("CreateEncoder: {e}"))?;
                encoder
                    .Initialize(&stream, WICBitmapEncoderNoCache)
                    .map_err(|e| format!("encoder.Initialize: {e}"))?;
                let mut frame = None;
                let mut props = None;
                encoder
                    .CreateNewFrame(&mut frame, &mut props)
                    .map_err(|e| format!("CreateNewFrame: {e}"))?;
                let frame = frame.ok_or("frame null")?;
                frame
                    .Initialize(props.as_ref())
                    .map_err(|e| format!("frame.Initialize: {e}"))?;
                frame.SetSize(w, h).map_err(|e| format!("SetSize: {e}"))?;
                let mut fmt = GUID_WICPixelFormat32bppPBGRA;
                frame
                    .SetPixelFormat(&mut fmt)
                    .map_err(|e| format!("SetPixelFormat: {e}"))?;
                frame
                    .WritePixels(h, w * 4, &bgra)
                    .map_err(|e| format!("WritePixels: {e}"))?;
                frame.Commit().map_err(|e| format!("frame.Commit: {e}"))?;
                encoder
                    .Commit()
                    .map_err(|e| format!("encoder.Commit: {e}"))?;
                Ok(())
            })();
            if com_ok {
                CoUninitialize();
            }
            res
        }
    }
}

#[cfg(all(feature = "full-app", target_os = "windows"))]
pub use win_impl::PerfWindowBridge;

#[cfg(all(test, feature = "full-app", target_os = "windows"))]
pub use win_impl::{render_perf_window_proof_png, render_perf_window_to_bgra};

#[cfg(not(all(feature = "full-app", target_os = "windows")))]
#[derive(Default)]
pub struct PerfWindowBridge;

#[cfg(not(all(feature = "full-app", target_os = "windows")))]
impl PerfWindowBridge {
    pub fn set_visible(
        &mut self,
        _main_hwnd: usize,
        _visible: bool,
        _lang: AppLanguage,
        _pos: Option<(i32, i32)>,
    ) {
    }
    pub fn shutdown(&mut self) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Leaving the app right after it started must not wait for a window that never hears of it.
    #[test]
    fn the_window_thread_ends_even_while_it_is_still_starting() {
        for open_ms in [0, 0, 0, 2, 10, 80] {
            let mut bridge = PerfWindowBridge::default();
            bridge.set_visible(1, true, crate::i18n::AppLanguage::ZhCn, None);
            std::thread::sleep(std::time::Duration::from_millis(open_ms));
            let (done, ended) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                bridge.shutdown();
                let _ = done.send(());
            });
            let limit = std::time::Duration::from_secs(20);
            assert!(ended.recv_timeout(limit).is_ok(), "stuck after {open_ms} ms");
        }
    }

    #[test]
    fn header_hit_test_and_pos_clamping() {
        let (pin, close) = header_button_rects();
        assert_eq!(
            hit_test_header_button(pin.0 + 4.0, pin.1 + 4.0),
            Some(HeaderButton::Pin)
        );
        assert_eq!(
            hit_test_header_button(close.0 + 4.0, close.1 + 4.0),
            Some(HeaderButton::Close)
        );
        assert_eq!(hit_test_header_button(40.0, 12.0), None);
        assert_eq!(hit_test_header_button(120.0, 120.0), None);

        assert_eq!(
            clamp_window_pos(-50, 9999, 276, 244, (0, 0, 1920, 1040)),
            (0, 796)
        );
        assert_eq!(
            default_window_pos((0, 0, 1920, 1040), 276, 244, 1.0),
            (1920 - 276 - 18, 54)
        );
    }

    #[test]
    fn a_saved_position_survives_packing() {
        for pos in [(0, 0), (1626, 54), (-1920, -300), (-1, 2160)] {
            assert_eq!(unpack_pos(pack_pos(pos)), pos);
        }
        assert_eq!(PerfWindowCmd::from_wparam(PerfWindowCmd::Moved as usize), Some(PerfWindowCmd::Moved));
    }

    #[cfg(all(feature = "full-app", target_os = "windows"))]
    #[test]
    fn renders_standalone_perf_window_non_empty_at_100_and_150_dpi() {
        let mut snap = PerfMonitorSnapshot::default();
        snap.len = 40;
        for i in 0..40 {
            snap.samples[i] = crate::perf_monitor::PerfSample {
                fps: 144.0,
                frame_ms_peak: if i == 22 { 11.4 } else { 3.8 },
                frame_ms_avg: 3.4,
                frame_budget_ms: 6.94,
                cpu_pct: 9.2,
                gpu_pct: 18.5,
                gpu_from_pdh: true,
                ram_mb: 264.0,
                ram_private_mb: 198.0,
                vram_mb: 320.0,
                disk_read_bps: 1.8 * 1024.0 * 1024.0,
                disk_write_bps: 96.0 * 1024.0,
                net_rx_bps: 512.0 * 1024.0,
                net_tx_bps: 12.0 * 1024.0,
            };
        }
        snap.latest = snap.samples[39];
        snap.peak_frame_ms = 11.4;
        snap.peak_cpu_gpu_pct = 18.5;
        snap.peak_io_bps = 2.0 * 1024.0 * 1024.0;
        snap.vram_budget_mb = 7168.0;
        snap.gpu_from_pdh = true;

        for scale in [1.0f32, 1.5f32] {
            let (w, h, px) = render_perf_window_to_bgra(&snap, true, None, scale).expect("render");
            assert_eq!(w, (PERF_WIN_W_DIP * scale).round() as u32);
            assert_eq!(h, (PERF_WIN_H_DIP * scale).round() as u32);
            let opaque = px.chunks_exact(4).filter(|c| c[3] > 200).count();
            assert!(opaque > (w * h / 2) as usize, "expected rounded matte card pixels at {scale}x");
        }
    }
}
