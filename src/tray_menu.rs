#![cfg(all(feature = "full-app", target_os = "windows"))]

//! Modern borderless rounded frosted/acrylic system tray popup menu rendered with Direct2D 1.1
//! and DirectComposition (with Windows 11 native Acrylic flyout blur when available, falling back
//! cleanly to a rich opaque-frosted rounded card on Windows 10 or older).

use crate::app_ui::{WM_APP_TRAY_POPUP_ACTION, WM_APP_TRAY_POPUP_CLOSED};
use crate::d2d_renderer::to_d2d_color;
use crate::theme::Color;
use crate::win_compat;
use std::cell::RefCell;
use std::collections::HashMap;
use std::mem::ManuallyDrop;
use windows::core::{w, Interface};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_BEZIER_SEGMENT, D2D1_FIGURE_BEGIN_FILLED,
    D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN, D2D1_PIXEL_FORMAT,
    D2D_RECT_F, D2D_SIZE_F,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap1, ID2D1Device, ID2D1DeviceContext, ID2D1Factory, ID2D1PathGeometry,
    ID2D1SolidColorBrush, ID2D1StrokeStyle, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_ARC_SEGMENT,
    D2D1_ARC_SIZE_SMALL, D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_TARGET,
    D2D1_BITMAP_PROPERTIES1, D2D1_CAP_STYLE_ROUND, D2D1_DEVICE_CONTEXT_OPTIONS_NONE,
    D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_ELLIPSE, D2D1_INTERPOLATION_MODE_LINEAR,
    D2D1_LAYER_OPTIONS1_NONE, D2D1_LAYER_PARAMETERS1, D2D1_LINE_JOIN_ROUND,
    D2D1_STROKE_STYLE_PROPERTIES, D2D1_SWEEP_DIRECTION_CLOCKWISE,
};
use windows::Win32::Graphics::DirectComposition::{
    IDCompositionDevice, IDCompositionTarget, IDCompositionVisual,
};
use windows::Win32::Graphics::DirectWrite::{
    IDWriteFactory, IDWriteInlineObject, IDWriteTextFormat, DWRITE_FONT_STRETCH_NORMAL,
    DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_WORD_WRAPPING_NO_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGIDevice, IDXGIFactory2, IDXGISurface, IDXGISwapChain1, DXGI_PRESENT,
    DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_CHAIN_FLAG,
    DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL, DXGI_USAGE_RENDER_TARGET_OUTPUT,
};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_DOWN, VK_ESCAPE, VK_LEFT,
    VK_RETURN, VK_RIGHT, VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, IsWindowVisible, LoadCursorW, PostMessageW,
    RegisterClassExW, SetCursor, SetForegroundWindow, SetWindowPos, ShowWindow, HCURSOR,
    HWND_TOPMOST, IDC_ARROW, IDC_HAND, SWP_NOACTIVATE, SW_HIDE, SW_SHOW, WA_INACTIVE, WM_ACTIVATE,
    WM_DISPLAYCHANGE, WM_DPICHANGED, WM_KEYDOWN, WM_KILLFOCUS, WM_LBUTTONUP, WM_MOUSEMOVE,
    WM_NCHITTEST, WM_SYSKEYDOWN, WNDCLASSEXW, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};
use windows_numerics::Vector2;

const WM_MOUSELEAVE_MSG: u32 = 0x02A3;

pub const TRAY_POPUP_WIDTH_DIP: f32 = 268.0;
const PAD_X: f32 = 12.0;
const CARD_RADIUS_FALLBACK: f32 = 12.0;
const ROW_H: f32 = 34.0;
const HEADER_H: f32 = 38.0;
const NOW_PLAYING_TOP_H: f32 = 54.0;
const TRANSPORT_ROW_H: f32 = 46.0;
const DIVIDER_GAP: f32 = 10.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(usize)]
pub enum TrayMenuItemId {
    OpenApp = 1,
    LikeTrack = 2,
    PrevTrack = 3,
    PlayPause = 4,
    NextTrack = 5,
    ToggleDesktopLyrics = 6,
    ToggleDesktopLyricsLock = 7,
    ToggleMinimalMode = 8,
    OpenSettings = 9,
    CheckUpdates = 10,
    ExitApp = 11,
}

impl TrayMenuItemId {
    #[inline]
    pub const fn to_cmd_id(self) -> usize {
        self as usize
    }

    #[inline]
    pub const fn from_cmd_id(id: usize) -> Option<Self> {
        match id {
            1 => Some(Self::OpenApp),
            2 => Some(Self::LikeTrack),
            3 => Some(Self::PrevTrack),
            4 => Some(Self::PlayPause),
            5 => Some(Self::NextTrack),
            6 => Some(Self::ToggleDesktopLyrics),
            7 => Some(Self::ToggleDesktopLyricsLock),
            8 => Some(Self::ToggleMinimalMode),
            9 => Some(Self::OpenSettings),
            10 => Some(Self::CheckUpdates),
            11 => Some(Self::ExitApp),
            _ => None,
        }
    }

    /// Returns `true` if clicking this control should keep the popup open and refresh in place.
    #[inline]
    pub const fn keeps_popup_open(self) -> bool {
        matches!(
            self,
            Self::LikeTrack
                | Self::PrevTrack
                | Self::PlayPause
                | Self::NextTrack
                | Self::ToggleDesktopLyrics
                | Self::ToggleDesktopLyricsLock
        )
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct TrayMenuState {
    pub title: String,
    pub artist: String,
    pub artwork_key: Option<String>,
    pub is_playing: bool,
    pub is_liked: bool,
    pub can_like: bool,
    pub desktop_lyrics_enabled: bool,
    pub desktop_lyrics_locked: bool,
    pub minimal_mode: bool,
    pub is_light: bool,
    pub accent: Color,
}

impl Default for TrayMenuState {
    fn default() -> Self {
        Self {
            title: String::new(),
            artist: String::new(),
            artwork_key: None,
            is_playing: false,
            is_liked: false,
            can_like: false,
            desktop_lyrics_enabled: false,
            desktop_lyrics_locked: false,
            minimal_mode: false,
            is_light: false,
            accent: Color::rgb(250, 45, 72),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    #[inline]
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    #[inline]
    pub fn contains(self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }

    #[inline]
    pub fn right(self) -> f32 {
        self.x + self.w
    }

    #[inline]
    pub fn cx(self) -> f32 {
        self.x + self.w * 0.5
    }

    #[inline]
    pub fn cy(self) -> f32 {
        self.y + self.h * 0.5
    }

    #[inline]
    fn d2d(self) -> D2D_RECT_F {
        D2D_RECT_F {
            left: self.x,
            top: self.y,
            right: self.x + self.w,
            bottom: self.y + self.h,
        }
    }
}

#[derive(Clone, Debug)]
pub struct TrayMenuHit {
    pub id: TrayMenuItemId,
    pub rect: Rect,
    pub enabled: bool,
}

#[derive(Clone, Debug)]
pub struct TrayMenuLayout {
    pub width: f32,
    pub height: f32,
    pub open_row: Rect,
    pub dividers: [f32; 3],
    pub cover_rect: Rect,
    pub title_rect: Rect,
    pub artist_rect: Rect,
    pub like_rect: Rect,
    pub prev_rect: Rect,
    pub play_rect: Rect,
    pub next_rect: Rect,
    pub toggle_lyrics_row: Rect,
    pub toggle_lock_row: Rect,
    pub toggle_mini_row: Rect,
    pub settings_row: Rect,
    pub updates_row: Rect,
    pub exit_row: Rect,
    pub hits: Vec<TrayMenuHit>,
}

impl TrayMenuLayout {
    pub fn hit_test(&self, x_dip: f32, y_dip: f32) -> Option<TrayMenuItemId> {
        self.hits
            .iter()
            .rev()
            .find(|h| h.enabled && h.rect.contains(x_dip, y_dip))
            .map(|h| h.id)
    }

    /// Item the arrow keys lead to from `from`: `down` a row, or across the row it is in. Up and
    /// down go round the ends. With nothing chosen yet the way starts at the top or the bottom.
    pub fn step(&self, from: Option<TrayMenuItemId>, dx: i32, dy: i32) -> Option<TrayMenuItemId> {
        let usable = || self.hits.iter().filter(|h| h.enabled);
        let same_row = |a: f32, b: f32| (a - b).abs() < 2.0;
        let current = usable().find(|h| Some(h.id) == from).map(|h| h.rect);
        if dy == 0 {
            let at = current?;
            let ahead = |r: Rect| (r.cx() - at.cx()) * dx as f32;
            return usable()
                .filter(|h| same_row(h.rect.cy(), at.cy()) && ahead(h.rect) > 0.0)
                .min_by(|a, b| ahead(a.rect).total_cmp(&ahead(b.rect)))
                .map(|h| h.id)
                .or(from);
        }
        let (at_x, at_y) = match current {
            Some(r) => (r.cx(), r.cy()),
            None => (self.width * 0.5, if dy > 0 { f32::MIN } else { f32::MAX }),
        };
        let down = |y: f32| y * dy as f32;
        let next_row = |after: f32| {
            usable()
                .map(|h| h.rect.cy())
                .filter(|&y| down(y) > down(after) && !same_row(y, after))
                .min_by(|a, b| down(*a).total_cmp(&down(*b)))
        };
        let row = next_row(at_y).or_else(|| next_row(if dy > 0 { f32::MIN } else { f32::MAX }))?;
        usable()
            .filter(|h| same_row(h.rect.cy(), row))
            .min_by(|a, b| (a.rect.cx() - at_x).abs().total_cmp(&(b.rect.cx() - at_x).abs()))
            .map(|h| h.id)
    }
}

pub fn compute_tray_menu_layout(state: &TrayMenuState) -> TrayMenuLayout {
    let w = TRAY_POPUP_WIDTH_DIP;
    let inner_w = w - PAD_X * 2.0;
    let mut y = 8.0f32;

    let open_row = Rect::new(6.0, y, w - 12.0, HEADER_H);
    y += HEADER_H;

    let div0 = y + DIVIDER_GAP * 0.5;
    y += DIVIDER_GAP;

    let cover_sz = 42.0f32;
    let cover_rect = Rect::new(PAD_X + 2.0, y + (NOW_PLAYING_TOP_H - cover_sz) * 0.5, cover_sz, cover_sz);
    let like_sz = 30.0f32;
    let like_rect = Rect::new(
        w - PAD_X - like_sz,
        y + (NOW_PLAYING_TOP_H - like_sz) * 0.5,
        like_sz,
        like_sz,
    );
    let text_x = cover_rect.right() + 10.0;
    let text_w = (like_rect.x - text_x - 6.0).max(40.0);
    let title_rect = Rect::new(text_x, y + 9.0, text_w, 19.0);
    let artist_rect = Rect::new(text_x, y + 29.0, text_w, 16.0);
    y += NOW_PLAYING_TOP_H;

    let play_sz = 40.0f32;
    let skip_sz = 34.0f32;
    let gap = 16.0f32;
    let cy = y + TRANSPORT_ROW_H * 0.5;
    let play_rect = Rect::new((w - play_sz) * 0.5, cy - play_sz * 0.5, play_sz, play_sz);
    let prev_rect = Rect::new(play_rect.x - gap - skip_sz, cy - skip_sz * 0.5, skip_sz, skip_sz);
    let next_rect = Rect::new(play_rect.right() + gap, cy - skip_sz * 0.5, skip_sz, skip_sz);
    y += TRANSPORT_ROW_H;

    let div1 = y + DIVIDER_GAP * 0.5;
    y += DIVIDER_GAP;

    let toggle_lyrics_row = Rect::new(6.0, y, w - 12.0, ROW_H);
    y += ROW_H;
    let toggle_lock_row = Rect::new(6.0, y, w - 12.0, ROW_H);
    y += ROW_H;
    let toggle_mini_row = Rect::new(6.0, y, w - 12.0, ROW_H);
    y += ROW_H;

    let div2 = y + DIVIDER_GAP * 0.5;
    y += DIVIDER_GAP;

    let settings_row = Rect::new(6.0, y, w - 12.0, ROW_H);
    y += ROW_H;
    let updates_row = Rect::new(6.0, y, w - 12.0, ROW_H);
    y += ROW_H;
    let exit_row = Rect::new(6.0, y, w - 12.0, ROW_H);
    y += ROW_H + 8.0;

    let _ = inner_w;
    let hits = vec![
        TrayMenuHit { id: TrayMenuItemId::OpenApp, rect: open_row, enabled: true },
        TrayMenuHit { id: TrayMenuItemId::LikeTrack, rect: like_rect, enabled: state.can_like },
        TrayMenuHit { id: TrayMenuItemId::PrevTrack, rect: prev_rect, enabled: true },
        TrayMenuHit { id: TrayMenuItemId::PlayPause, rect: play_rect, enabled: true },
        TrayMenuHit { id: TrayMenuItemId::NextTrack, rect: next_rect, enabled: true },
        TrayMenuHit { id: TrayMenuItemId::ToggleDesktopLyrics, rect: toggle_lyrics_row, enabled: true },
        TrayMenuHit {
            id: TrayMenuItemId::ToggleDesktopLyricsLock,
            rect: toggle_lock_row,
            enabled: state.desktop_lyrics_enabled,
        },
        TrayMenuHit { id: TrayMenuItemId::ToggleMinimalMode, rect: toggle_mini_row, enabled: true },
        TrayMenuHit { id: TrayMenuItemId::OpenSettings, rect: settings_row, enabled: true },
        TrayMenuHit { id: TrayMenuItemId::CheckUpdates, rect: updates_row, enabled: true },
        TrayMenuHit { id: TrayMenuItemId::ExitApp, rect: exit_row, enabled: true },
    ];

    TrayMenuLayout {
        width: w,
        height: y,
        open_row,
        dividers: [div0, div1, div2],
        cover_rect,
        title_rect,
        artist_rect,
        like_rect,
        prev_rect,
        play_rect,
        next_rect,
        toggle_lyrics_row,
        toggle_lock_row,
        toggle_mini_row,
        settings_row,
        updates_row,
        exit_row,
        hits,
    }
}

/// Anchors the popup above/beside the cursor and clamps strictly inside the active monitor work area.
/// `work` is `(left, top, right, bottom)` in physical screen pixels (supports negative multi-monitor coords).
pub fn place_tray_popup_in_work_area(
    cursor_px: (i32, i32),
    popup_px: (i32, i32),
    work: (i32, i32, i32, i32),
    margin_px: i32,
) -> (i32, i32) {
    let (wl, wt, wr, wb) = work;
    let (pw, ph) = (popup_px.0.max(1), popup_px.1.max(1));
    let m = margin_px.max(0);

    let min_x = wl + m;
    let max_x = (wr - m - pw).max(min_x);
    let min_y = wt + m;
    let max_y = (wb - m - ph).max(min_y);

    // Center horizontally on cursor when possible, then clamp to work area.
    let ideal_x = cursor_px.0 - pw / 2;
    let x = ideal_x.clamp(min_x, max_x);

    // Prefer opening above cursor (typical bottom taskbar), otherwise below cursor if near top edge.
    let above_y = cursor_px.1 - ph - m;
    let below_y = cursor_px.1 + m;
    let ideal_y = if above_y >= min_y {
        above_y
    } else if below_y + ph <= wb - m {
        below_y
    } else {
        above_y
    };
    let y = ideal_y.clamp(min_y, max_y);
    (x, y)
}

// ============================================================================
// Pure Direct2D Rendering (shared by live popup window & offscreen PNG proofs!)
// ============================================================================

struct TrayRenderResources {
    stroke_round: ID2D1StrokeStyle,
    fmt_header: IDWriteTextFormat,
    fmt_title: IDWriteTextFormat,
    fmt_artist: IDWriteTextFormat,
    fmt_row: IDWriteTextFormat,
    fmt_status: IDWriteTextFormat,
    ellipsis_title: Option<IDWriteInlineObject>,
    ellipsis_artist: Option<IDWriteInlineObject>,
}

impl TrayRenderResources {
    unsafe fn new(dc: &ID2D1DeviceContext, dwrite: &IDWriteFactory) -> Result<Self, String> {
        let factory: ID2D1Factory = dc
            .GetFactory()
            .map_err(|e| format!("GetFactory: {e}"))?;
        let sprops = D2D1_STROKE_STYLE_PROPERTIES {
            startCap: D2D1_CAP_STYLE_ROUND,
            endCap: D2D1_CAP_STYLE_ROUND,
            dashCap: D2D1_CAP_STYLE_ROUND,
            lineJoin: D2D1_LINE_JOIN_ROUND,
            miterLimit: 4.0,
            ..Default::default()
        };
        let stroke_round = factory
            .CreateStrokeStyle(&sprops, None)
            .map_err(|e| format!("CreateStrokeStyle: {e}"))?;

        let make_fmt = |size: f32, weight: u32, align: windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_ALIGNMENT| -> Result<IDWriteTextFormat, String> {
            let fmt = dwrite
                .CreateTextFormat(
                    w!("Microsoft YaHei UI"),
                    None,
                    DWRITE_FONT_WEIGHT(weight as i32),
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size,
                    w!("zh-CN"),
                )
                .map_err(|e| format!("CreateTextFormat: {e}"))?;
            let _ = fmt.SetTextAlignment(align);
            let _ = fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            let _ = fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
            Ok(fmt)
        };

        let fmt_header = make_fmt(13.5, 600, DWRITE_TEXT_ALIGNMENT_LEADING)?;
        let fmt_title = make_fmt(13.2, 600, DWRITE_TEXT_ALIGNMENT_LEADING)?;
        let fmt_artist = make_fmt(11.4, 400, DWRITE_TEXT_ALIGNMENT_LEADING)?;
        let fmt_row = make_fmt(13.0, 500, DWRITE_TEXT_ALIGNMENT_LEADING)?;
        let fmt_status = make_fmt(11.5, 400, DWRITE_TEXT_ALIGNMENT_TRAILING)?;
        let ellipsis_title = dwrite.CreateEllipsisTrimmingSign(&fmt_title).ok();
        let ellipsis_artist = dwrite.CreateEllipsisTrimmingSign(&fmt_artist).ok();

        Ok(Self {
            stroke_round,
            fmt_header,
            fmt_title,
            fmt_artist,
            fmt_row,
            fmt_status,
            ellipsis_title,
            ellipsis_artist,
        })
    }
}

unsafe fn build_squircle_geom(dc: &ID2D1DeviceContext, rect: Rect, radius: f32) -> Option<ID2D1PathGeometry> {
    let factory: ID2D1Factory = dc.GetFactory().ok()?;
    let path = crate::d2d_renderer::build_continuous_rounded_rect_path(
        crate::theme::RectF::new(rect.x, rect.y, rect.w, rect.h),
        radius,
    );
    let geo = factory.CreatePathGeometry().ok()?;
    let sink = geo.Open().ok()?;
    let v2 = |x: f32, y: f32| Vector2 { X: x, Y: y };
    match path {
        crate::d2d_renderer::ContinuousRectPath::Rect(rr) => {
            sink.BeginFigure(v2(rr.x, rr.y), D2D1_FIGURE_BEGIN_FILLED);
            sink.AddLine(v2(rr.right(), rr.y));
            sink.AddLine(v2(rr.right(), rr.bottom()));
            sink.AddLine(v2(rr.x, rr.bottom()));
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        }
        crate::d2d_renderer::ContinuousRectPath::Circle { start, cubics } => {
            sink.BeginFigure(v2(start.0, start.1), D2D1_FIGURE_BEGIN_FILLED);
            for c in cubics {
                sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                    point1: v2(c.c1.0, c.c1.1),
                    point2: v2(c.c2.0, c.c2.1),
                    point3: v2(c.end.0, c.end.1),
                });
            }
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        }
        crate::d2d_renderer::ContinuousRectPath::Path { start, commands, .. } => {
            sink.BeginFigure(v2(start.0, start.1), D2D1_FIGURE_BEGIN_FILLED);
            for cmd in commands {
                match cmd {
                    crate::d2d_renderer::PathCmd2D::Line(pt) => sink.AddLine(v2(pt.0, pt.1)),
                    crate::d2d_renderer::PathCmd2D::Cubic(c) => {
                        sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                            point1: v2(c.c1.0, c.c1.1),
                            point2: v2(c.c2.0, c.c2.1),
                            point3: v2(c.end.0, c.end.1),
                        });
                    }
                }
            }
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        }
    }
    sink.Close().ok()?;
    Some(geo)
}

unsafe fn fill_squircle(dc: &ID2D1DeviceContext, brush: &ID2D1SolidColorBrush, rect: Rect, radius: f32, color: Color) {
    if let Some(geo) = build_squircle_geom(dc, rect, radius) {
        brush.SetColor(&to_d2d_color(color));
        dc.FillGeometry(&geo, brush, None);
    }
}

unsafe fn stroke_squircle(dc: &ID2D1DeviceContext, brush: &ID2D1SolidColorBrush, rect: Rect, radius: f32, color: Color, width: f32) {
    if let Some(geo) = build_squircle_geom(dc, rect, radius) {
        brush.SetColor(&to_d2d_color(color));
        dc.DrawGeometry(&geo, brush, width, None);
    }
}

unsafe fn draw_line(
    dc: &ID2D1DeviceContext,
    brush: &ID2D1SolidColorBrush,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    color: Color,
    width: f32,
    style: &ID2D1StrokeStyle,
) {
    brush.SetColor(&to_d2d_color(color));
    dc.DrawLine(
        Vector2 { X: x0, Y: y0 },
        Vector2 { X: x1, Y: y1 },
        brush,
        width,
        Some(style),
    );
}

unsafe fn draw_text_ellipsized(
    dc: &ID2D1DeviceContext,
    dwrite: &IDWriteFactory,
    fmt: &IDWriteTextFormat,
    ellipsis: Option<&IDWriteInlineObject>,
    brush: &ID2D1SolidColorBrush,
    text: &str,
    rect: Rect,
    color: Color,
) {
    let wide: Vec<u16> = text.encode_utf16().collect();
    brush.SetColor(&to_d2d_color(color));
    if let (Some(ell), Ok(layout)) = (
        ellipsis,
        dwrite.CreateTextLayout(&wide, fmt, rect.w.max(1.0), rect.h.max(1.0)),
    ) {
        let trim = windows::Win32::Graphics::DirectWrite::DWRITE_TRIMMING {
            granularity: windows::Win32::Graphics::DirectWrite::DWRITE_TRIMMING_GRANULARITY_CHARACTER,
            delimiter: 0,
            delimiterCount: 0,
        };
        let _ = layout.SetTrimming(&trim, ell);
        dc.DrawTextLayout(
            Vector2 { X: rect.x, Y: rect.y },
            &layout,
            brush,
            D2D1_DRAW_TEXT_OPTIONS_CLIP,
        );
    } else {
        dc.DrawText(&wide, fmt, &rect.d2d(), brush, D2D1_DRAW_TEXT_OPTIONS_CLIP, Default::default());
    }
}

unsafe fn draw_text_simple(
    dc: &ID2D1DeviceContext,
    fmt: &IDWriteTextFormat,
    brush: &ID2D1SolidColorBrush,
    text: &str,
    rect: Rect,
    color: Color,
) {
    let wide: Vec<u16> = text.encode_utf16().collect();
    brush.SetColor(&to_d2d_color(color));
    dc.DrawText(
        &wide,
        fmt,
        &rect.d2d(),
        brush,
        D2D1_DRAW_TEXT_OPTIONS_CLIP,
        Default::default(),
    );
}

#[derive(Clone, Copy)]
enum TrayIcon {
    Home,
    Note,
    Heart { filled: bool },
    Prev,
    Play,
    Pause,
    Next,
    Lyrics,
    Lock { locked: bool },
    MiniWindow,
    Settings,
    Refresh,
    Exit,
}

unsafe fn draw_icon(
    dc: &ID2D1DeviceContext,
    brush: &ID2D1SolidColorBrush,
    stroke: &ID2D1StrokeStyle,
    cx: f32,
    cy: f32,
    s: f32,
    icon: TrayIcon,
    color: Color,
) {
    let Ok(factory) = dc.GetFactory() else {
        return;
    };
    brush.SetColor(&to_d2d_color(color));
    let sw = (s * 0.11).clamp(1.2, 1.8);
    let r = s * 0.5;

    match icon {
        TrayIcon::Home => {
            if let Ok(geom) = factory.CreatePathGeometry() {
                if let Ok(sink) = geom.Open() {
                    sink.BeginFigure(Vector2 { X: cx - r * 0.85, Y: cy - r * 0.05 }, D2D1_FIGURE_BEGIN_HOLLOW);
                    sink.AddLine(Vector2 { X: cx, Y: cy - r * 0.82 });
                    sink.AddLine(Vector2 { X: cx + r * 0.85, Y: cy - r * 0.05 });
                    sink.EndFigure(D2D1_FIGURE_END_OPEN);

                    sink.BeginFigure(Vector2 { X: cx - r * 0.62, Y: cy - r * 0.18 }, D2D1_FIGURE_BEGIN_HOLLOW);
                    sink.AddLine(Vector2 { X: cx - r * 0.62, Y: cy + r * 0.72 });
                    sink.AddLine(Vector2 { X: cx - r * 0.18, Y: cy + r * 0.72 });
                    sink.AddLine(Vector2 { X: cx - r * 0.18, Y: cy + r * 0.24 });
                    sink.AddLine(Vector2 { X: cx + r * 0.18, Y: cy + r * 0.24 });
                    sink.AddLine(Vector2 { X: cx + r * 0.18, Y: cy + r * 0.72 });
                    sink.AddLine(Vector2 { X: cx + r * 0.62, Y: cy + r * 0.72 });
                    sink.AddLine(Vector2 { X: cx + r * 0.62, Y: cy - r * 0.18 });
                    sink.EndFigure(D2D1_FIGURE_END_OPEN);
                    let _ = sink.Close();
                    dc.DrawGeometry(&geom, brush, sw, Some(stroke));
                }
            }
        }
        TrayIcon::Note => {
            let e1 = D2D1_ELLIPSE {
                point: Vector2 { X: cx - r * 0.28, Y: cy + r * 0.44 },
                radiusX: r * 0.28,
                radiusY: r * 0.21,
            };
            dc.FillEllipse(&e1, brush);
            draw_line(dc, brush, cx - r * 0.03, cy + r * 0.42, cx - r * 0.03, cy - r * 0.58, color, sw * 1.05, stroke);
            draw_line(dc, brush, cx - r * 0.03, cy - r * 0.58, cx + r * 0.48, cy - r * 0.34, color, sw * 1.25, stroke);
        }
        TrayIcon::Heart { filled } => {
            if let Ok(geom) = factory.CreatePathGeometry() {
                if let Ok(sink) = geom.Open() {
                    let top_y = cy - r * 0.24;
                    let bot_y = cy + r * 0.68;
                    sink.BeginFigure(
                        Vector2 { X: cx, Y: bot_y },
                        if filled { D2D1_FIGURE_BEGIN_FILLED } else { D2D1_FIGURE_BEGIN_HOLLOW },
                    );
                    sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                        point1: Vector2 { X: cx - r * 0.92, Y: cy + r * 0.12 },
                        point2: Vector2 { X: cx - r * 0.98, Y: cy - r * 0.68 },
                        point3: Vector2 { X: cx - r * 0.38, Y: cy - r * 0.68 },
                    });
                    sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                        point1: Vector2 { X: cx - r * 0.12, Y: cy - r * 0.68 },
                        point2: Vector2 { X: cx, Y: top_y - r * 0.18 },
                        point3: Vector2 { X: cx, Y: top_y },
                    });
                    sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                        point1: Vector2 { X: cx, Y: top_y - r * 0.18 },
                        point2: Vector2 { X: cx + r * 0.12, Y: cy - r * 0.68 },
                        point3: Vector2 { X: cx + r * 0.38, Y: cy - r * 0.68 },
                    });
                    sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                        point1: Vector2 { X: cx + r * 0.98, Y: cy - r * 0.68 },
                        point2: Vector2 { X: cx + r * 0.92, Y: cy + r * 0.12 },
                        point3: Vector2 { X: cx, Y: bot_y },
                    });
                    sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                    let _ = sink.Close();
                    if filled {
                        dc.FillGeometry(&geom, brush, None);
                    } else {
                        dc.DrawGeometry(&geom, brush, sw, Some(stroke));
                    }
                }
            }
        }
        TrayIcon::Play => {
            if let Ok(geom) = factory.CreatePathGeometry() {
                if let Ok(sink) = geom.Open() {
                    let ox = r * 0.12;
                    sink.BeginFigure(Vector2 { X: cx - r * 0.48 + ox, Y: cy - r * 0.66 }, D2D1_FIGURE_BEGIN_FILLED);
                    sink.AddLine(Vector2 { X: cx + r * 0.66 + ox, Y: cy });
                    sink.AddLine(Vector2 { X: cx - r * 0.48 + ox, Y: cy + r * 0.66 });
                    sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                    let _ = sink.Close();
                    dc.FillGeometry(&geom, brush, None);
                }
            }
        }
        TrayIcon::Pause => {
            let bw = (s * 0.20).max(2.6);
            let bh = s * 0.68;
            let gap = s * 0.18;
            fill_squircle(dc, brush, Rect::new(cx - gap * 0.5 - bw, cy - bh * 0.5, bw, bh), 1.5, color);
            fill_squircle(dc, brush, Rect::new(cx + gap * 0.5, cy - bh * 0.5, bw, bh), 1.5, color);
        }
        TrayIcon::Prev | TrayIcon::Next => {
            let dir = if matches!(icon, TrayIcon::Next) { 1.0f32 } else { -1.0f32 };
            if let Ok(geom) = factory.CreatePathGeometry() {
                if let Ok(sink) = geom.Open() {
                    // Double chevron triangles matching reference tray transport controls.
                    for off in [-0.36f32, 0.22f32] {
                        let bx = cx + off * r * dir;
                        sink.BeginFigure(
                            Vector2 { X: bx - 0.26 * r * dir, Y: cy - 0.44 * r },
                            D2D1_FIGURE_BEGIN_FILLED,
                        );
                        sink.AddLine(Vector2 { X: bx + 0.36 * r * dir, Y: cy });
                        sink.AddLine(Vector2 { X: bx - 0.26 * r * dir, Y: cy + 0.44 * r });
                        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                    }
                    let _ = sink.Close();
                    dc.FillGeometry(&geom, brush, None);
                }
            }
        }
        TrayIcon::Lyrics => {
            stroke_squircle(dc, brush, Rect::new(cx - r * 0.78, cy - r * 0.62, r * 1.56, r * 1.08), 2.2, color, sw);
            draw_line(dc, brush, cx - r * 0.42, cy - r * 0.20, cx + r * 0.42, cy - r * 0.20, color, sw, stroke);
            draw_line(dc, brush, cx - r * 0.42, cy + r * 0.14, cx + r * 0.14, cy + r * 0.14, color, sw, stroke);
            draw_line(dc, brush, cx - r * 0.18, cy + r * 0.46, cx - r * 0.32, cy + r * 0.76, color, sw, stroke);
        }
        TrayIcon::Lock { locked } => {
            stroke_squircle(dc, brush, Rect::new(cx - r * 0.62, cy - r * 0.08, r * 1.24, r * 0.84), 2.0, color, sw);
            if let Ok(geom) = factory.CreatePathGeometry() {
                if let Ok(sink) = geom.Open() {
                    let sr = r * 0.38;
                    sink.BeginFigure(
                        Vector2 { X: cx - sr, Y: cy - r * 0.08 },
                        D2D1_FIGURE_BEGIN_HOLLOW,
                    );
                    sink.AddLine(Vector2 { X: cx - sr, Y: cy - r * 0.44 });
                    sink.AddArc(&D2D1_ARC_SEGMENT {
                        point: Vector2 { X: cx + sr, Y: cy - r * 0.44 },
                        size: D2D_SIZE_F { width: sr, height: sr },
                        rotationAngle: 0.0,
                        sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                        arcSize: D2D1_ARC_SIZE_SMALL,
                    });
                    if locked {
                        sink.AddLine(Vector2 { X: cx + sr, Y: cy - r * 0.08 });
                    }
                    sink.EndFigure(D2D1_FIGURE_END_OPEN);
                    let _ = sink.Close();
                    dc.DrawGeometry(&geom, brush, sw, Some(stroke));
                }
            }
        }
        TrayIcon::MiniWindow => {
            stroke_squircle(dc, brush, Rect::new(cx - r * 0.80, cy - r * 0.62, r * 1.60, r * 1.18), 2.0, color, sw);
            fill_squircle(dc, brush, Rect::new(cx + r * 0.02, cy + r * 0.02, r * 0.80, r * 0.66), 1.5, color);
        }
        TrayIcon::Settings => {
            let el = D2D1_ELLIPSE {
                point: Vector2 { X: cx, Y: cy },
                radiusX: r * 0.34,
                radiusY: r * 0.34,
            };
            dc.DrawEllipse(&el, brush, sw, Some(stroke));
            let outer_el = D2D1_ELLIPSE {
                point: Vector2 { X: cx, Y: cy },
                radiusX: r * 0.66,
                radiusY: r * 0.66,
            };
            dc.DrawEllipse(&outer_el, brush, sw * 0.85, Some(stroke));
            for k in 0..6 {
                let a = (k as f32) * std::f32::consts::TAU / 6.0;
                draw_line(
                    dc,
                    brush,
                    cx + a.cos() * r * 0.60,
                    cy + a.sin() * r * 0.60,
                    cx + a.cos() * r * 0.84,
                    cy + a.sin() * r * 0.84,
                    color,
                    sw * 1.15,
                    stroke,
                );
            }
        }
        TrayIcon::Refresh => {
            if let Ok(geom) = factory.CreatePathGeometry() {
                if let Ok(sink) = geom.Open() {
                    let ar = r * 0.66;
                    let sx = cx + ar * 0.88;
                    let sy = cy + ar * 0.42;
                    let ex = cx + ar * 0.78;
                    let ey = cy - ar * 0.56;
                    sink.BeginFigure(Vector2 { X: sx, Y: sy }, D2D1_FIGURE_BEGIN_HOLLOW);
                    sink.AddArc(&D2D1_ARC_SEGMENT {
                        point: Vector2 { X: ex, Y: ey },
                        size: D2D_SIZE_F { width: ar, height: ar },
                        rotationAngle: 0.0,
                        sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                        arcSize: windows::Win32::Graphics::Direct2D::D2D1_ARC_SIZE_LARGE,
                    });
                    sink.EndFigure(D2D1_FIGURE_END_OPEN);
                    let _ = sink.Close();
                    dc.DrawGeometry(&geom, brush, sw, Some(stroke));
                    draw_line(dc, brush, ex, ey, ex - r * 0.06, ey - r * 0.36, color, sw, stroke);
                    draw_line(dc, brush, ex, ey, ex - r * 0.38, ey + r * 0.04, color, sw, stroke);
                }
            }
        }
        TrayIcon::Exit => {
            if let Ok(geom) = factory.CreatePathGeometry() {
                if let Ok(sink) = geom.Open() {
                    sink.BeginFigure(Vector2 { X: cx - r * 0.10, Y: cy - r * 0.68 }, D2D1_FIGURE_BEGIN_HOLLOW);
                    sink.AddLine(Vector2 { X: cx - r * 0.72, Y: cy - r * 0.68 });
                    sink.AddLine(Vector2 { X: cx - r * 0.72, Y: cy + r * 0.68 });
                    sink.AddLine(Vector2 { X: cx - r * 0.10, Y: cy + r * 0.68 });
                    sink.EndFigure(D2D1_FIGURE_END_OPEN);
                    let _ = sink.Close();
                    dc.DrawGeometry(&geom, brush, sw, Some(stroke));
                }
            }
            draw_line(dc, brush, cx - r * 0.26, cy, cx + r * 0.74, cy, color, sw, stroke);
            draw_line(dc, brush, cx + r * 0.36, cy - r * 0.36, cx + r * 0.74, cy, color, sw, stroke);
            draw_line(dc, brush, cx + r * 0.36, cy + r * 0.36, cx + r * 0.74, cy, color, sw, stroke);
        }
    }
}

/// Renders the entire frosted tray popup menu onto `dc` in DIPs (`(0,0)-(layout.width, layout.height)`).
/// Safe for both the live DirectComposition popup window AND offscreen PNG proof captures.
pub unsafe fn render_tray_menu(
    dc: &ID2D1DeviceContext,
    dwrite: &IDWriteFactory,
    state: &TrayMenuState,
    layout: &TrayMenuLayout,
    hovered: Option<TrayMenuItemId>,
    cover_bmp: Option<&ID2D1Bitmap1>,
    has_dwm_acrylic: bool,
) -> Result<(), String> {
    let res = TrayRenderResources::new(dc, dwrite)?;
    let brush = dc
        .CreateSolidColorBrush(&to_d2d_color(Color::rgb(255, 255, 255)), None)
        .map_err(|e| format!("CreateSolidColorBrush: {e}"))?;

    let is_light = state.is_light;
    let fg_primary = if is_light {
        Color::rgba(20, 20, 24, 0.94)
    } else {
        Color::rgba(255, 255, 255, 0.94)
    };
    let fg_secondary = if is_light {
        Color::rgba(60, 60, 67, 0.68)
    } else {
        Color::rgba(235, 235, 245, 0.62)
    };
    let fg_disabled = if is_light {
        Color::rgba(60, 60, 67, 0.34)
    } else {
        Color::rgba(235, 235, 245, 0.34)
    };
    let hover_bg = if is_light {
        Color::rgba(0, 0, 0, 0.065)
    } else {
        Color::rgba(255, 255, 255, 0.11)
    };
    let divider_col = if is_light {
        Color::rgba(0, 0, 0, 0.09)
    } else {
        Color::rgba(255, 255, 255, 0.11)
    };
    let border_col = if is_light {
        Color::rgba(0, 0, 0, 0.10)
    } else {
        Color::rgba(255, 255, 255, 0.16)
    };

    let full = D2D_RECT_F {
        left: 0.0,
        top: 0.0,
        right: layout.width,
        bottom: layout.height,
    };

    if has_dwm_acrylic {
        // DWM owns the rounded corner mask and live blur behind the surface.
        let tint = if is_light {
            Color::rgba(248, 248, 252, 0.72)
        } else {
            Color::rgba(24, 24, 28, 0.56)
        };
        dc.Clear(Some(&to_d2d_color(tint)));
    } else {
        dc.Clear(Some(&to_d2d_color(Color::rgba(0, 0, 0, 0.0))));
        let card_bg = if is_light {
            Color::rgba(250, 250, 252, 0.97)
        } else {
            Color::rgba(30, 30, 34, 0.96)
        };
        let card_rect = Rect::new(0.5, 0.5, full.right - 1.0, full.bottom - 1.0);
        fill_squircle(dc, &brush, card_rect, CARD_RADIUS_FALLBACK, card_bg);
        stroke_squircle(dc, &brush, card_rect, CARD_RADIUS_FALLBACK, border_col, 1.0);
    }

    let draw_hover_row = |rect: Rect, id: TrayMenuItemId| {
        if hovered == Some(id) {
            fill_squircle(dc, &brush, rect, 7.0, hover_bg);
        }
    };

    // Row 1: Open AM Light
    draw_hover_row(layout.open_row, TrayMenuItemId::OpenApp);
    draw_icon(
        dc,
        &brush,
        &res.stroke_round,
        layout.open_row.x + 19.0,
        layout.open_row.cy(),
        14.5,
        TrayIcon::Home,
        fg_secondary,
    );
    let open_lbl = crate::i18n::translate_ui_text("打开 AM Light");
    draw_text_simple(
        dc,
        &res.fmt_header,
        &brush,
        &open_lbl,
        Rect::new(layout.open_row.x + 36.0, layout.open_row.y, layout.open_row.w - 44.0, layout.open_row.h),
        fg_primary,
    );

    // Dividers
    for dy in layout.dividers {
        draw_line(dc, &brush, 14.0, dy, layout.width - 14.0, dy, divider_col, 1.0, &res.stroke_round);
    }

    // Now Playing Cover
    let cov = layout.cover_rect;
    if let Some(bmp) = cover_bmp {
        if let Some(g) = build_squircle_geom(dc, cov, 8.0) {
            let geom_iface = g.cast::<windows::Win32::Graphics::Direct2D::ID2D1Geometry>().ok();
            let lp = D2D1_LAYER_PARAMETERS1 {
                contentBounds: cov.d2d(),
                geometricMask: ManuallyDrop::new(geom_iface),
                maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                maskTransform: windows_numerics::Matrix3x2::identity(),
                opacity: 1.0,
                opacityBrush: ManuallyDrop::new(None),
                layerOptions: D2D1_LAYER_OPTIONS1_NONE,
            };
            dc.PushLayer(&lp, None);
            dc.DrawBitmap(bmp, Some(&cov.d2d()), 1.0, D2D1_INTERPOLATION_MODE_LINEAR, None, None);
            dc.PopLayer();
            let _ = ManuallyDrop::into_inner(lp.geometricMask);
        } else {
            dc.DrawBitmap(bmp, Some(&cov.d2d()), 1.0, D2D1_INTERPOLATION_MODE_LINEAR, None, None);
        }
    } else {
        let placeholder_bg = if is_light {
            Color::rgba(0, 0, 0, 0.07)
        } else {
            Color::rgba(255, 255, 255, 0.10)
        };
        fill_squircle(dc, &brush, cov, 8.0, placeholder_bg);
        draw_icon(dc, &brush, &res.stroke_round, cov.cx(), cov.cy(), 18.0, TrayIcon::Note, fg_secondary);
    }
    stroke_squircle(dc, &brush, cov, 8.0, border_col, 0.75);

    // Track title & artist
    let title_txt = if state.title.trim().is_empty() {
        crate::i18n::translate_ui_text("未在播放")
    } else {
        std::borrow::Cow::Borrowed(state.title.as_str())
    };
    let artist_txt = if state.artist.trim().is_empty() {
        if state.title.trim().is_empty() {
            crate::i18n::translate_ui_text("AM Light")
        } else {
            std::borrow::Cow::Borrowed("")
        }
    } else {
        std::borrow::Cow::Borrowed(state.artist.as_str())
    };
    draw_text_ellipsized(
        dc,
        dwrite,
        &res.fmt_title,
        res.ellipsis_title.as_ref(),
        &brush,
        &title_txt,
        layout.title_rect,
        fg_primary,
    );
    draw_text_ellipsized(
        dc,
        dwrite,
        &res.fmt_artist,
        res.ellipsis_artist.as_ref(),
        &brush,
        &artist_txt,
        layout.artist_rect,
        fg_secondary,
    );

    // Heart / Like button
    if hovered == Some(TrayMenuItemId::LikeTrack) && state.can_like {
        brush.SetColor(&to_d2d_color(hover_bg));
        dc.FillEllipse(
            &windows::Win32::Graphics::Direct2D::D2D1_ELLIPSE {
                point: Vector2 { X: layout.like_rect.cx(), Y: layout.like_rect.cy() },
                radiusX: 14.0,
                radiusY: 14.0,
            },
            &brush,
        );
    }
    let heart_col = if state.is_liked {
        Color::rgb(250, 45, 72)
    } else if state.can_like {
        fg_secondary
    } else {
        fg_disabled
    };
    draw_icon(
        dc,
        &brush,
        &res.stroke_round,
        layout.like_rect.cx(),
        layout.like_rect.cy(),
        15.0,
        TrayIcon::Heart { filled: state.is_liked },
        heart_col,
    );

    // Centered transport buttons: Prev / Play-Pause / Next
    let draw_circle_btn = |rect: Rect, id: TrayMenuItemId, base_fill: Option<Color>, icon: TrayIcon, icon_sz: f32| {
        let is_hov = hovered == Some(id);
        let fill = match (base_fill, is_hov) {
            (Some(c), true) => c.with_alpha((c.a + 0.08).min(1.0)),
            (Some(c), false) => c,
            (None, true) => hover_bg,
            (None, false) => Color::rgba(0, 0, 0, 0.0),
        };
        if fill.a > 0.001 {
            brush.SetColor(&to_d2d_color(fill));
            dc.FillEllipse(
                &D2D1_ELLIPSE {
                    point: Vector2 { X: rect.cx(), Y: rect.cy() },
                    radiusX: rect.w * 0.5,
                    radiusY: rect.h * 0.5,
                },
                &brush,
            );
        }
        draw_icon(dc, &brush, &res.stroke_round, rect.cx(), rect.cy(), icon_sz, icon, fg_primary);
    };
    let play_bg = if is_light {
        Color::rgba(0, 0, 0, 0.06)
    } else {
        Color::rgba(255, 255, 255, 0.12)
    };
    draw_circle_btn(layout.prev_rect, TrayMenuItemId::PrevTrack, None, TrayIcon::Prev, 14.5);
    draw_circle_btn(
        layout.play_rect,
        TrayMenuItemId::PlayPause,
        Some(play_bg),
        if state.is_playing { TrayIcon::Pause } else { TrayIcon::Play },
        16.5,
    );
    draw_circle_btn(layout.next_rect, TrayMenuItemId::NextTrack, None, TrayIcon::Next, 14.5);

    // Toggle rows
    let draw_menu_row = |rect: Rect, id: TrayMenuItemId, icon: TrayIcon, label: &str, status: Option<&str>, enabled: bool| {
        if enabled {
            draw_hover_row(rect, id);
        }
        let col = if enabled { fg_primary } else { fg_disabled };
        let ic_col = if enabled { fg_secondary } else { fg_disabled };
        draw_icon(dc, &brush, &res.stroke_round, rect.x + 19.0, rect.cy(), 14.5, icon, ic_col);
        let right_pad = if status.is_some() { 70.0 } else { 14.0 };
        let lbl_t = crate::i18n::translate_ui_text(label);
        draw_text_simple(
            dc,
            &res.fmt_row,
            &brush,
            &lbl_t,
            Rect::new(rect.x + 36.0, rect.y, rect.w - 36.0 - right_pad, rect.h),
            col,
        );
        if let Some(st) = status {
            let st_t = crate::i18n::translate_ui_text(st);
            draw_text_simple(
                dc,
                &res.fmt_status,
                &brush,
                &st_t,
                Rect::new(rect.right() - 78.0, rect.y, 66.0, rect.h),
                if enabled { fg_secondary } else { fg_disabled },
            );
        }
    };

    draw_menu_row(
        layout.toggle_lyrics_row,
        TrayMenuItemId::ToggleDesktopLyrics,
        TrayIcon::Lyrics,
        "桌面歌词",
        Some(if state.desktop_lyrics_enabled { "已开启" } else { "已关闭" }),
        true,
    );
    draw_menu_row(
        layout.toggle_lock_row,
        TrayMenuItemId::ToggleDesktopLyricsLock,
        TrayIcon::Lock { locked: state.desktop_lyrics_locked },
        "锁定桌面歌词",
        if state.desktop_lyrics_enabled {
            Some(if state.desktop_lyrics_locked { "已锁定" } else { "未锁定" })
        } else {
            None
        },
        state.desktop_lyrics_enabled,
    );
    draw_menu_row(
        layout.toggle_mini_row,
        TrayMenuItemId::ToggleMinimalMode,
        TrayIcon::MiniWindow,
        "迷你窗口",
        Some(if state.minimal_mode { "已开启" } else { "已关闭" }),
        true,
    );

    // Footer action rows
    draw_menu_row(layout.settings_row, TrayMenuItemId::OpenSettings, TrayIcon::Settings, "设置…", None, true);
    draw_menu_row(layout.updates_row, TrayMenuItemId::CheckUpdates, TrayIcon::Refresh, "检查更新…", None, true);
    draw_menu_row(layout.exit_row, TrayMenuItemId::ExitApp, TrayIcon::Exit, "退出 AM Light", None, true);

    Ok(())
}

// ============================================================================
// Live Win32 Borderless Popup Window (DirectComposition + DWM Acrylic)
// ============================================================================

struct PopupCbState {
    /// The main window, which gets what is chosen. It does not own the popup: an owner would come
    /// to the front with it, and again when the popup closes.
    main_hwnd: HWND,
    layout: TrayMenuLayout,
    dpi_scale: f32,
    hovered: Option<TrayMenuItemId>,
    tracking_leave: bool,
    visible: bool,
    cursor_arrow: HCURSOR,
    cursor_hand: HCURSOR,
}

thread_local! {
    static POPUP_STATES: RefCell<HashMap<usize, PopupCbState>> = RefCell::new(HashMap::new());
}

unsafe extern "system" fn tray_popup_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let key = hwnd.0 as usize;
    match msg {
        WM_NCHITTEST => LRESULT(1), // HTCLIENT
        WM_MOUSEMOVE => {
            let x_px = (lparam.0 & 0xFFFF) as i16 as f32;
            let y_px = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            let (changed, main, need_track, cursor) = POPUP_STATES.with(|cell| {
                let mut map = cell.borrow_mut();
                let Some(st) = map.get_mut(&key) else {
                    return (false, HWND::default(), false, HCURSOR::default());
                };
                let scale = st.dpi_scale.max(0.5);
                let hit = st.layout.hit_test(x_px / scale, y_px / scale);
                let changed = hit != st.hovered;
                st.hovered = hit;
                let need_track = !st.tracking_leave;
                st.tracking_leave = true;
                let cur = if hit.is_some() { st.cursor_hand } else { st.cursor_arrow };
                (changed, st.main_hwnd, need_track, cur)
            });
            if !cursor.is_invalid() {
                SetCursor(Some(cursor));
            }
            if need_track {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                let _ = TrackMouseEvent(&mut tme);
            }
            if changed && !main.0.is_null() {
                let _ = PostMessageW(Some(main), WM_APP_TRAY_POPUP_ACTION, WPARAM(0), LPARAM(1));
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE_MSG => {
            let (changed, main) = POPUP_STATES.with(|cell| {
                let mut map = cell.borrow_mut();
                let Some(st) = map.get_mut(&key) else {
                    return (false, HWND::default());
                };
                st.tracking_leave = false;
                let changed = st.hovered.take().is_some();
                (changed, st.main_hwnd)
            });
            if changed && !main.0.is_null() {
                let _ = PostMessageW(Some(main), WM_APP_TRAY_POPUP_ACTION, WPARAM(0), LPARAM(1));
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let x_px = (lparam.0 & 0xFFFF) as i16 as f32;
            let y_px = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            let (hit, main) = POPUP_STATES.with(|cell| {
                let map = cell.borrow();
                let Some(st) = map.get(&key) else {
                    return (None, HWND::default());
                };
                let scale = st.dpi_scale.max(0.5);
                (st.layout.hit_test(x_px / scale, y_px / scale), st.main_hwnd)
            });
            if let Some(id) = hit {
                if !main.0.is_null() {
                    let _ = PostMessageW(
                        Some(main),
                        WM_APP_TRAY_POPUP_ACTION,
                        WPARAM(id.to_cmd_id()),
                        LPARAM(0),
                    );
                }
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u16;
            if vk == VK_ESCAPE.0 {
                dismiss(hwnd);
                return LRESULT(0);
            }
            let shift = GetKeyState(VK_SHIFT.0 as i32) < 0;
            let (dx, dy) = match vk {
                v if v == VK_DOWN.0 || (v == VK_TAB.0 && !shift) => (0, 1),
                v if v == VK_UP.0 || v == VK_TAB.0 => (0, -1),
                v if v == VK_LEFT.0 => (-1, 0),
                v if v == VK_RIGHT.0 => (1, 0),
                v if v == VK_RETURN.0 || v == VK_SPACE.0 => (0, 0),
                _ => return DefWindowProcW(hwnd, msg, wparam, lparam),
            };
            let post = POPUP_STATES.with(|cell| {
                let mut map = cell.borrow_mut();
                let st = map.get_mut(&key)?;
                if (dx, dy) == (0, 0) {
                    // Held down, the key must not run the command over and over.
                    let repeated = lparam.0 & (1 << 30) != 0;
                    let id = st.hovered.filter(|_| !repeated)?;
                    return Some((st.main_hwnd, id.to_cmd_id(), 0));
                }
                let next = st.layout.step(st.hovered, dx, dy);
                let changed = next != st.hovered;
                st.hovered = next;
                changed.then_some((st.main_hwnd, 0, 1))
            });
            if let Some((main, id, repaint)) = post {
                let _ = PostMessageW(Some(main), WM_APP_TRAY_POPUP_ACTION, WPARAM(id), LPARAM(repaint));
            }
            LRESULT(0)
        }
        // Alt and F10 close a menu.
        WM_SYSKEYDOWN => {
            dismiss(hwnd);
            LRESULT(0)
        }
        WM_ACTIVATE => {
            if (wparam.0 & 0xFFFF) == (WA_INACTIVE as usize) {
                dismiss(hwnd);
            }
            // Gives the popup the keyboard when it becomes active.
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_KILLFOCUS => {
            dismiss(hwnd);
            LRESULT(0)
        }
        // Placed for the screen as it was. Moving the hidden popup to another monitor sends the
        // first one as well.
        WM_DPICHANGED | WM_DISPLAYCHANGE => {
            if IsWindowVisible(hwnd).as_bool() {
                dismiss(hwnd);
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// Hides the popup and tells the main window, once per time it is shown.
unsafe fn dismiss(hwnd: HWND) {
    let main = POPUP_STATES.with(|cell| {
        let mut map = cell.borrow_mut();
        let st = map.get_mut(&(hwnd.0 as usize)).filter(|st| st.visible)?;
        st.visible = false;
        st.hovered = None;
        st.tracking_leave = false;
        Some(st.main_hwnd)
    });
    if let Some(main) = main {
        let _ = ShowWindow(hwnd, SW_HIDE);
        let _ = PostMessageW(Some(main), WM_APP_TRAY_POPUP_CLOSED, WPARAM(0), LPARAM(0));
    }
}

/// Puts a popup that [`TrayMenuWindow::prepare_at_cursor`] has drawn on the screen. This sends
/// activation messages to the main window at once, so its state must not be borrowed.
pub unsafe fn show(hwnd: HWND) {
    let _ = ShowWindow(hwnd, SW_SHOW);
    let _ = SetForegroundWindow(hwnd);
}

pub struct TrayMenuWindow {
    hwnd: HWND,
    dc: ID2D1DeviceContext,
    swap_chain: IDXGISwapChain1,
    dcomp_target: IDCompositionTarget,
    dcomp_visual: IDCompositionVisual,
    dcomp_device: IDCompositionDevice,
    d2d_device_ptr: usize,
    swap_size_px: (u32, u32),
    last_state: TrayMenuState,
    last_layout: TrayMenuLayout,
    last_has_cover: bool,
    scale: f32,
    has_dwm_acrylic: bool,
}

impl TrayMenuWindow {
    fn ensure_class_registered() -> Result<(), String> {
        unsafe {
            let hinst = GetModuleHandleW(None).map_err(|e| format!("GetModuleHandleW: {e}"))?;
            let cls = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(tray_popup_wnd_proc),
                hInstance: hinst.into(),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                lpszClassName: w!("AMLightTrayPopupClass"),
                ..Default::default()
            };
            let atom = RegisterClassExW(&cls);
            if atom == 0 {
                // Class may already be registered in this process.
                let _ = hinst;
            }
            Ok(())
        }
    }

    pub unsafe fn create(
        main_hwnd: HWND,
        d2d_device: &ID2D1Device,
        dxgi_device: &IDXGIDevice,
        dcomp_device: &IDCompositionDevice,
    ) -> Result<Self, String> {
        Self::ensure_class_registered()?;
        let hinst = GetModuleHandleW(None).map_err(|e| format!("GetModuleHandleW: {e}"))?;
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOREDIRECTIONBITMAP,
            w!("AMLightTrayPopupClass"),
            w!(""),
            WS_POPUP,
            0,
            0,
            268,
            360,
            None,
            None,
            Some(hinst.into()),
            None,
        )
        .map_err(|e| format!("CreateWindowExW(tray popup): {e}"))?;
        let dc = d2d_device
            .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)
            .map_err(|e| format!("CreateDeviceContext(tray popup): {e}"))?;
        let adapter = dxgi_device
            .GetAdapter()
            .map_err(|e| format!("GetAdapter: {e}"))?;
        let factory: IDXGIFactory2 = adapter
            .GetParent()
            .map_err(|e| format!("GetParent(IDXGIFactory2): {e}"))?;
        let sc_desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: 268,
            Height: 360,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            Stereo: false.into(),
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            Scaling: DXGI_SCALING_STRETCH,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
            AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
            Flags: 0,
        };
        let swap_chain = factory
            .CreateSwapChainForComposition(dxgi_device, &sc_desc, None)
            .map_err(|e| format!("CreateSwapChainForComposition(tray popup): {e}"))?;
        let dcomp_target = dcomp_device
            .CreateTargetForHwnd(hwnd, true)
            .map_err(|e| format!("CreateTargetForHwnd(tray popup): {e}"))?;
        let dcomp_visual = dcomp_device
            .CreateVisual()
            .map_err(|e| format!("CreateVisual(tray popup): {e}"))?;
        dcomp_visual
            .SetContent(&swap_chain)
            .map_err(|e| format!("SetContent(tray popup): {e}"))?;
        dcomp_target
            .SetRoot(&dcomp_visual)
            .map_err(|e| format!("SetRoot(tray popup): {e}"))?;
        let _ = dcomp_device.Commit();

        let state = TrayMenuState::default();
        let layout = compute_tray_menu_layout(&state);
        let cursor_arrow = LoadCursorW(None, IDC_ARROW).unwrap_or_default();
        let cursor_hand = LoadCursorW(None, IDC_HAND).unwrap_or_default();
        POPUP_STATES.with(|cell| {
            cell.borrow_mut().insert(
                hwnd.0 as usize,
                PopupCbState {
                    main_hwnd,
                    layout: layout.clone(),
                    dpi_scale: 1.0,
                    hovered: None,
                    tracking_leave: false,
                    visible: false,
                    cursor_arrow,
                    cursor_hand,
                },
            );
        });

        Ok(Self {
            hwnd,
            dc,
            swap_chain,
            dcomp_target,
            dcomp_visual,
            dcomp_device: dcomp_device.clone(),
            d2d_device_ptr: d2d_device.as_raw() as usize,
            swap_size_px: (268, 360),
            last_state: state,
            last_layout: layout,
            last_has_cover: false,
            scale: 1.0,
            has_dwm_acrylic: false,
        })
    }

    #[inline]
    pub fn matches_device(&self, d2d_device: &ID2D1Device) -> bool {
        self.d2d_device_ptr == (d2d_device.as_raw() as usize)
    }

    #[inline]
    pub fn is_visible(&self) -> bool {
        unsafe { IsWindowVisible(self.hwnd).as_bool() }
    }

    #[inline]
    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    /// Whether the popup shows something else than `state` and the cover at hand.
    pub fn is_outdated(&self, state: &TrayMenuState, has_cover: bool) -> bool {
        self.last_state != *state || self.last_has_cover != has_cover
    }

    /// Places and draws the popup, still hidden. [`show`] then opens it.
    pub unsafe fn prepare_at_cursor(
        &mut self,
        cursor_px: (i32, i32),
        dwrite: &IDWriteFactory,
        state: TrayMenuState,
        cover_bmp: Option<&ID2D1Bitmap1>,
    ) -> Result<(), String> {
        let pt = POINT { x: cursor_px.0, y: cursor_px.1 };
        let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        // The popup is still on the monitor it was last shown on.
        let dpi = win_compat::get_dpi_for_monitor(hmon).max(96) as f32;
        let scale = (dpi / 96.0).clamp(1.0, 3.0);
        let layout = compute_tray_menu_layout(&state);
        let pw = (layout.width * scale).round().max(1.0) as u32;
        let ph = (layout.height * scale).round().max(1.0) as u32;
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let work = if GetMonitorInfoW(hmon, &mut mi).as_bool() {
            let r: RECT = mi.rcWork;
            (r.left, r.top, r.right, r.bottom)
        } else {
            (0, 0, 1920, 1040)
        };
        let margin = (8.0 * scale).round() as i32;
        let (x, y) = place_tray_popup_in_work_area(cursor_px, (pw as i32, ph as i32), work, margin);

        self.has_dwm_acrylic = win_compat::apply_dwm_acrylic_popup_compat(self.hwnd, state.is_light);
        let _ = SetWindowPos(
            self.hwnd,
            Some(HWND_TOPMOST),
            x,
            y,
            pw as i32,
            ph as i32,
            SWP_NOACTIVATE,
        );

        POPUP_STATES.with(|cell| {
            if let Some(st) = cell.borrow_mut().get_mut(&(self.hwnd.0 as usize)) {
                st.layout = layout.clone();
                st.dpi_scale = scale;
                st.hovered = None;
                st.visible = true;
            }
        });
        self.last_state = state;
        self.last_layout = layout;
        self.scale = scale;
        self.paint_inner(dwrite, cover_bmp, pw, ph, scale)
    }

    pub unsafe fn refresh(
        &mut self,
        dwrite: &IDWriteFactory,
        state: TrayMenuState,
        cover_bmp: Option<&ID2D1Bitmap1>,
    ) -> Result<(), String> {
        let light_changed = state.is_light != self.last_state.is_light;
        let scale = self.scale;
        let layout = compute_tray_menu_layout(&state);
        let pw = (layout.width * scale).round().max(1.0) as u32;
        let ph = (layout.height * scale).round().max(1.0) as u32;
        if light_changed {
            self.has_dwm_acrylic = win_compat::apply_dwm_acrylic_popup_compat(self.hwnd, state.is_light);
        }
        POPUP_STATES.with(|cell| {
            if let Some(st) = cell.borrow_mut().get_mut(&(self.hwnd.0 as usize)) {
                st.layout = layout.clone();
            }
        });
        self.last_state = state;
        self.last_layout = layout;
        self.paint_inner(dwrite, cover_bmp, pw, ph, scale)
    }

    unsafe fn paint_inner(
        &mut self,
        dwrite: &IDWriteFactory,
        cover_bmp: Option<&ID2D1Bitmap1>,
        pw: u32,
        ph: u32,
        scale: f32,
    ) -> Result<(), String> {
        self.last_has_cover = cover_bmp.is_some();
        if self.swap_size_px != (pw, ph) {
            self.dc.SetTarget(None::<&windows::Win32::Graphics::Direct2D::ID2D1Image>);
            self.swap_chain
                .ResizeBuffers(2, pw, ph, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SWAP_CHAIN_FLAG(0))
                .map_err(|e| format!("ResizeBuffers(tray popup): {e}"))?;
            self.swap_size_px = (pw, ph);
        }
        let surface: IDXGISurface = self
            .swap_chain
            .GetBuffer(0)
            .map_err(|e| format!("GetBuffer(tray popup): {e}"))?;
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0 * scale,
            dpiY: 96.0 * scale,
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
            colorContext: ManuallyDrop::new(None),
        };
        let target = self
            .dc
            .CreateBitmapFromDxgiSurface(&surface, Some(&props))
            .map_err(|e| format!("CreateBitmapFromDxgiSurface(tray popup): {e}"))?;
        let hovered = POPUP_STATES.with(|cell| {
            cell.borrow().get(&(self.hwnd.0 as usize)).and_then(|s| s.hovered)
        });

        self.dc.SetTarget(&target);
        self.dc.SetDpi(96.0 * scale, 96.0 * scale);
        self.dc.SetTransform(&windows_numerics::Matrix3x2::identity());
        self.dc.BeginDraw();
        let draw_res = render_tray_menu(
            &self.dc,
            dwrite,
            &self.last_state,
            &self.last_layout,
            hovered,
            cover_bmp,
            self.has_dwm_acrylic,
        );
        let end_res = self.dc.EndDraw(None, None);
        self.dc.SetTarget(None::<&windows::Win32::Graphics::Direct2D::ID2D1Image>);
        draw_res?;
        end_res.map_err(|e| format!("EndDraw(tray popup): {e}"))?;
        let _ = self.swap_chain.Present(0, DXGI_PRESENT(0));
        let _ = self.dcomp_device.Commit();
        let _ = (&self.dcomp_target, &self.dcomp_visual);
        Ok(())
    }
}

impl Drop for TrayMenuWindow {
    fn drop(&mut self) {
        POPUP_STATES.with(|cell| {
            cell.borrow_mut().remove(&(self.hwnd.0 as usize));
        });
        unsafe {
            self.dc.SetTarget(None::<&windows::Win32::Graphics::Direct2D::ID2D1Image>);
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_popup_work_area_placement_handles_bottom_top_and_negative_monitors() {
        // Bottom taskbar (1920x1040 work area) -> opens above cursor, clamped inside right edge
        let (x, y) = place_tray_popup_in_work_area((1890, 1050), (268, 360), (0, 0, 1920, 1040), 8);
        assert_eq!(x, 1920 - 8 - 268);
        assert_eq!(y, 1040 - 8 - 360);

        // Top taskbar -> opens below cursor
        let (x2, y2) = place_tray_popup_in_work_area((800, 32), (268, 360), (0, 40, 1920, 1080), 8);
        assert_eq!(x2, 800 - 134);
        assert_eq!(y2, 48);

        // Secondary monitor with negative X coordinates
        let (x3, y3) = place_tray_popup_in_work_area((-1900, 1050), (268, 360), (-1920, 0, 0, 1040), 8);
        assert_eq!(x3, -1920 + 8);
        assert_eq!(y3, 1040 - 8 - 360);
    }

    #[test]
    fn tray_popup_takes_the_keyboard_and_leaves_the_main_window_where_it_is() {
        use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
        use windows::Win32::UI::Input::KeyboardAndMouse::GetFocus;
        use windows::Win32::UI::WindowsAndMessaging::{
            GetWindow, PeekMessageW, SendMessageW, GW_HWNDNEXT, GW_OWNER, MSG, PM_REMOVE, WS_VISIBLE,
        };
        unsafe fn posted(main: HWND) -> Vec<(u32, usize, isize)> {
            let mut msg = MSG::default();
            let mut out = Vec::new();
            let (first, last) = (WM_APP_TRAY_POPUP_ACTION, WM_APP_TRAY_POPUP_CLOSED);
            while PeekMessageW(&mut msg, Some(main), first, last, PM_REMOVE).as_bool() {
                out.push((msg.message, msg.wParam.0, msg.lParam.0));
            }
            out
        }
        unsafe fn is_above(upper: HWND, lower: HWND) -> bool {
            let mut at = upper;
            while let Ok(next) = GetWindow(at, GW_HWNDNEXT) {
                if next == lower {
                    return true;
                }
                at = next;
            }
            false
        }
        unsafe {
            let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
            let window = |title| {
                CreateWindowExW(
                    WS_EX_TOOLWINDOW, w!("STATIC"), title, WS_POPUP | WS_VISIBLE, 0, 0, 500, 400,
                    None, None, None, None,
                )
                .unwrap()
            };
            let main = window(w!("Main"));
            let other = window(w!("Another app"));
            let r = crate::d2d_renderer::D2DRenderer::new(main, 500, 400, 1.0).unwrap();
            let Some(dcomp) = r.dcomp_device.clone() else {
                return;
            };
            assert!(is_above(other, main));

            let mut popup =
                TrayMenuWindow::create(main, &r.d2d_device, &r.dxgi_device, &dcomp).unwrap();
            popup.prepare_at_cursor((200, 300), &r.dwrite, TrayMenuState::default(), None).unwrap();
            assert!(!popup.is_visible());
            show(popup.hwnd());
            assert!(popup.is_visible());
            assert_eq!(GetFocus(), popup.hwnd(), "key presses have to reach it");
            assert!(GetWindow(popup.hwnd(), GW_OWNER).is_err());
            assert!(is_above(other, main), "the main window stays behind");

            let press = |vk: u16| SendMessageW(popup.hwnd(), WM_KEYDOWN, Some(WPARAM(vk as usize)), None);
            let _ = posted(main);
            press(VK_UP.0);
            press(VK_RETURN.0);
            let exit = TrayMenuItemId::ExitApp.to_cmd_id();
            let action = WM_APP_TRAY_POPUP_ACTION;
            assert_eq!(posted(main), [(action, 0, 1), (action, exit, 0)]);
            press(VK_ESCAPE.0);
            assert!(!popup.is_visible());
            assert_eq!(posted(main), [(WM_APP_TRAY_POPUP_CLOSED, 0, 0)]);
            assert!(is_above(other, main), "nor does it come forward afterwards");

            drop(popup);
            drop(r);
            let _ = DestroyWindow(other);
            let _ = DestroyWindow(main);
            if com {
                CoUninitialize();
            }
        }
    }

    #[test]
    fn arrow_keys_walk_the_popup_by_row_and_skip_what_is_disabled() {
        use TrayMenuItemId::*;
        let mut state = TrayMenuState { can_like: true, desktop_lyrics_enabled: true, ..Default::default() };
        let all = compute_tray_menu_layout(&state);
        assert_eq!(all.step(None, 0, 1), Some(OpenApp));
        assert_eq!(all.step(None, 0, -1), Some(ExitApp));
        assert_eq!(all.step(None, 1, 0), None);
        let mut at = None;
        let mut way = Vec::new();
        for _ in 0..9 {
            at = all.step(at, 0, 1);
            way.extend(at);
        }
        let rows = [
            OpenApp, LikeTrack, NextTrack, ToggleDesktopLyrics, ToggleDesktopLyricsLock,
            ToggleMinimalMode, OpenSettings, CheckUpdates, ExitApp,
        ];
        assert_eq!(way, rows);
        assert_eq!(all.step(at, 0, 1), Some(OpenApp), "goes round");
        assert_eq!(all.step(Some(OpenApp), 0, -1), Some(ExitApp));
        assert_eq!(all.step(Some(NextTrack), -1, 0), Some(PlayPause));
        assert_eq!(all.step(Some(PlayPause), -1, 0), Some(PrevTrack));
        assert_eq!(all.step(Some(PrevTrack), -1, 0), Some(PrevTrack), "stays at the end of the row");
        assert_eq!(all.step(Some(PlayPause), 0, 1), Some(ToggleDesktopLyrics));

        state.can_like = false;
        state.desktop_lyrics_enabled = false;
        let some = compute_tray_menu_layout(&state);
        assert_eq!(some.step(Some(OpenApp), 0, 1), Some(PlayPause));
        assert_eq!(some.step(Some(ToggleDesktopLyrics), 0, 1), Some(ToggleMinimalMode));
        assert_eq!(some.step(Some(ToggleMinimalMode), 0, -1), Some(ToggleDesktopLyrics));
    }

    #[test]
    fn tray_popup_layout_hit_tests_and_disables_lock_when_lyrics_off() {
        let mut st = TrayMenuState::default();
        let lay_off = compute_tray_menu_layout(&st);
        assert_eq!(lay_off.hit_test(lay_off.toggle_lock_row.cx(), lay_off.toggle_lock_row.cy()), None);
        assert_eq!(lay_off.hit_test(lay_off.like_rect.cx(), lay_off.like_rect.cy()), None);
        assert_eq!(
            lay_off.hit_test(lay_off.toggle_lyrics_row.cx(), lay_off.toggle_lyrics_row.cy()),
            Some(TrayMenuItemId::ToggleDesktopLyrics)
        );
        assert_eq!(
            lay_off.hit_test(lay_off.play_rect.cx(), lay_off.play_rect.cy()),
            Some(TrayMenuItemId::PlayPause)
        );

        st.desktop_lyrics_enabled = true;
        st.can_like = true;
        let lay_on = compute_tray_menu_layout(&st);
        assert_eq!(
            lay_on.hit_test(lay_on.toggle_lock_row.cx(), lay_on.toggle_lock_row.cy()),
            Some(TrayMenuItemId::ToggleDesktopLyricsLock)
        );
        assert_eq!(
            lay_on.hit_test(lay_on.like_rect.cx(), lay_on.like_rect.cy()),
            Some(TrayMenuItemId::LikeTrack)
        );
    }

    #[test]
    fn tray_menu_offscreen_png_proofs() {
        let Ok(dir) = std::env::var("AM_LIGHT_PROOF_DIR") else {
            return;
        };
        let proof_dir = std::path::PathBuf::from(dir);
        let _ = std::fs::create_dir_all(&proof_dir);

        unsafe {
            use windows::Win32::Graphics::Direct2D::{
                D2D1CreateFactory, ID2D1Device, ID2D1Factory1, D2D1_FACTORY_TYPE_SINGLE_THREADED,
            };
            use windows::Win32::Graphics::Direct3D::{
                D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL_11_0,
            };
            use windows::Win32::Graphics::Direct3D11::{
                D3D11CreateDevice, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION,
            };
            use windows::Win32::Graphics::DirectWrite::{
                DWriteCreateFactory, DWRITE_FACTORY_TYPE_SHARED,
            };
            use windows::Win32::Graphics::Imaging::{
                GUID_ContainerFormatPng, GUID_WICPixelFormat32bppBGRA, IWICImagingFactory,
                CLSID_WICImagingFactory,
            };
            use windows::Win32::System::Com::{
                CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
            };

            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let mut dev = None;
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_WARP,
                windows::Win32::Foundation::HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut dev),
                None,
                None,
            )
            .expect("WARP D3D11CreateDevice");
            let dev = dev.unwrap();
            let dxgi: IDXGIDevice = dev.cast().unwrap();
            let factory: ID2D1Factory1 =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None).unwrap();
            let d2d_dev: ID2D1Device = factory.CreateDevice(&dxgi).unwrap();
            let dc = d2d_dev
                .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)
                .unwrap();
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).unwrap();
            let wic: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).unwrap();

            // Build a 64x64 colorful synthetic album cover bitmap
            let mut cov_px = vec![0u8; 64 * 64 * 4];
            for y in 0..64u32 {
                for x in 0..64u32 {
                    let i = ((y * 64 + x) * 4) as usize;
                    cov_px[i] = (40 + x * 3).min(255) as u8;
                    cov_px[i + 1] = (120 + y * 2).min(255) as u8;
                    cov_px[i + 2] = (190u32.saturating_sub(x)).min(255) as u8;
                    cov_px[i + 3] = 255;
                }
            }
            let cov_props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                bitmapOptions: D2D1_BITMAP_OPTIONS_NONE_ZERO(),
                colorContext: ManuallyDrop::new(None),
            };
            let cov_bmp = dc
                .CreateBitmap(
                    windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_U { width: 64, height: 64 },
                    Some(cov_px.as_ptr() as *const _),
                    64 * 4,
                    &cov_props,
                )
                .unwrap();

            for (name, is_light) in [
                ("04_tray_menu_dark.png", false),
                ("05_tray_menu_light.png", true),
            ] {
                let state = TrayMenuState {
                    title: "虞美人 (0.8x降调版)".to_string(),
                    artist: "平生不晚".to_string(),
                    artwork_key: Some("mock".to_string()),
                    is_playing: false,
                    is_liked: true,
                    can_like: true,
                    desktop_lyrics_enabled: true,
                    desktop_lyrics_locked: false,
                    minimal_mode: false,
                    is_light,
                    accent: Color::rgb(250, 45, 72),
                };
                let layout = compute_tray_menu_layout(&state);
                let pw = (layout.width * 2.0).round() as u32;
                let ph = (layout.height * 2.0).round() as u32;
                let tgt_props = D2D1_BITMAP_PROPERTIES1 {
                    pixelFormat: D2D1_PIXEL_FORMAT {
                        format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                    },
                    dpiX: 192.0,
                    dpiY: 192.0,
                    bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                    colorContext: ManuallyDrop::new(None),
                };
                let tgt = dc
                    .CreateBitmap(
                        windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_U { width: pw, height: ph },
                        None,
                        0,
                        &tgt_props,
                    )
                    .unwrap();
                let read_props = D2D1_BITMAP_PROPERTIES1 {
                    pixelFormat: D2D1_PIXEL_FORMAT {
                        format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                    },
                    dpiX: 96.0,
                    dpiY: 96.0,
                    bitmapOptions: windows::Win32::Graphics::Direct2D::D2D1_BITMAP_OPTIONS_CPU_READ
                        | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                    colorContext: ManuallyDrop::new(None),
                };
                let read_bmp = dc
                    .CreateBitmap(
                        windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_U { width: pw, height: ph },
                        None,
                        0,
                        &read_props,
                    )
                    .unwrap();

                dc.SetTarget(&tgt);
                dc.SetDpi(192.0, 192.0);
                dc.BeginDraw();
                render_tray_menu(
                    &dc,
                    &dwrite,
                    &state,
                    &layout,
                    Some(TrayMenuItemId::OpenApp),
                    Some(&cov_bmp),
                    false,
                )
                .unwrap();
                dc.EndDraw(None, None).unwrap();
                dc.SetTarget(None::<&windows::Win32::Graphics::Direct2D::ID2D1Image>);
                read_bmp.CopyFromBitmap(None, &tgt, None).unwrap();
                let mapped = read_bmp
                    .Map(windows::Win32::Graphics::Direct2D::D2D1_MAP_OPTIONS_READ)
                    .unwrap();
                let mut raw = vec![0u8; (pw * ph * 4) as usize];
                for y in 0..ph as usize {
                    std::ptr::copy_nonoverlapping(
                        mapped.bits.add(y * mapped.pitch as usize),
                        raw.as_mut_ptr().add(y * pw as usize * 4),
                        pw as usize * 4,
                    );
                }
                read_bmp.Unmap().unwrap();

                let out_path = proof_dir.join(name);
                let stream = wic.CreateStream().unwrap();
                let wpath: Vec<u16> = out_path.to_string_lossy().encode_utf16().chain([0]).collect();
                stream.InitializeFromFilename(windows::core::PCWSTR(wpath.as_ptr()), 0x40000000).unwrap();
                let enc = wic.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null()).unwrap();
                enc.Initialize(&stream, windows::Win32::Graphics::Imaging::WICBitmapEncoderNoCache).unwrap();
                let mut frame = None;
                enc.CreateNewFrame(&mut frame, std::ptr::null_mut()).unwrap();
                let frame = frame.unwrap();
                frame.Initialize(None).unwrap();
                frame.SetSize(pw, ph).unwrap();
                let mut fmt = GUID_WICPixelFormat32bppBGRA;
                frame.SetPixelFormat(&mut fmt).unwrap();
                frame.WritePixels(ph, pw * 4, &raw).unwrap();
                frame.Commit().unwrap();
                enc.Commit().unwrap();
            }
        }
    }

    #[allow(non_snake_case)]
    fn D2D1_BITMAP_OPTIONS_NONE_ZERO() -> windows::Win32::Graphics::Direct2D::D2D1_BITMAP_OPTIONS {
        windows::Win32::Graphics::Direct2D::D2D1_BITMAP_OPTIONS_NONE
    }
}
