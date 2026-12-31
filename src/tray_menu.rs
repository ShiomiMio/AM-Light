#![cfg(all(feature = "full-app", target_os = "windows"))]

//! Popup menu of the tray icon: a borderless window drawn by the main window's renderer, with the
//! acrylic of Windows 11 behind it where there is one and an opaque card elsewhere.

use crate::app_ui::{WM_APP_TRAY_POPUP_ACTION, WM_APP_TRAY_POPUP_CLOSED};
use crate::d2d_renderer::{D2DRenderer, SfIcon, TextAlign};
use crate::theme::{Color, RectF, Theme};
use crate::win_compat;
use std::cell::RefCell;
use std::collections::HashMap;
use windows::core::{w, Interface};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::ID2D1Device;
use windows::Win32::Graphics::DirectComposition::{
    IDCompositionDevice, IDCompositionTarget, IDCompositionVisual,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGIDevice, IDXGIFactory2, IDXGISwapChain1, DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1,
    DXGI_SWAP_CHAIN_FLAG, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL, DXGI_USAGE_RENDER_TARGET_OUTPUT,
};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, SetFocus, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_DOWN,
    VK_END, VK_ESCAPE, VK_HOME, VK_LEFT, VK_RETURN, VK_RIGHT, VK_SPACE, VK_TAB, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, IsWindowVisible, LoadCursorW, PostMessageW,
    RegisterClassExW, SetForegroundWindow, SetWindowPos, ShowWindow, HWND_TOPMOST, IDC_ARROW,
    SWP_NOACTIVATE, SW_HIDE, SW_SHOW, WA_INACTIVE, WM_ACTIVATE, WM_CHAR, WM_CLOSE,
    WM_DISPLAYCHANGE, WM_KEYDOWN, WM_KILLFOCUS, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WNDCLASSEXW, WS_EX_NOREDIRECTIONBITMAP,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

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
    /// The song itself: shows it in the main window.
    NowPlaying = 12,
}

/// What the arrow keys walk through: up and down from row to row, left and right inside one.
const KEY_ROWS: [&[TrayMenuItemId]; 9] = [
    &[TrayMenuItemId::OpenApp],
    &[TrayMenuItemId::NowPlaying, TrayMenuItemId::LikeTrack],
    &[TrayMenuItemId::PrevTrack, TrayMenuItemId::PlayPause, TrayMenuItemId::NextTrack],
    &[TrayMenuItemId::ToggleDesktopLyrics],
    &[TrayMenuItemId::ToggleDesktopLyricsLock],
    &[TrayMenuItemId::ToggleMinimalMode],
    &[TrayMenuItemId::OpenSettings],
    &[TrayMenuItemId::CheckUpdates],
    &[TrayMenuItemId::ExitApp],
];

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
            12 => Some(Self::NowPlaying),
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

    /// Text of the row in Simplified Chinese; empty for the buttons.
    const fn label(self) -> &'static str {
        match self {
            Self::OpenApp => "显示主窗口",
            Self::ToggleDesktopLyrics => "桌面歌词",
            Self::ToggleDesktopLyricsLock => "锁定桌面歌词",
            Self::ToggleMinimalMode => "极简模式",
            Self::OpenSettings => "设置…",
            Self::CheckUpdates => "检查更新…",
            Self::ExitApp => "退出 AM Light",
            Self::NowPlaying | Self::LikeTrack | Self::PrevTrack | Self::PlayPause | Self::NextTrack => "",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct TrayMenuState {
    pub title: String,
    pub artist: String,
    pub artwork_key: Option<String>,
    /// The cover is loaded and can be drawn.
    pub has_cover: bool,
    pub is_playing: bool,
    pub is_liked: bool,
    pub can_like: bool,
    pub desktop_lyrics_enabled: bool,
    pub desktop_lyrics_locked: bool,
    pub minimal_mode: bool,
    pub is_light: bool,
    /// No acrylic: transparency is reduced or the contrast raised.
    pub solid: bool,
    pub accent: Color,
}

impl Default for TrayMenuState {
    fn default() -> Self {
        Self {
            title: String::new(),
            artist: String::new(),
            artwork_key: None,
            has_cover: false,
            is_playing: false,
            is_liked: false,
            can_like: false,
            desktop_lyrics_enabled: false,
            desktop_lyrics_locked: false,
            minimal_mode: false,
            is_light: false,
            solid: false,
            accent: Color::rgb(250, 45, 72),
        }
    }
}

impl TrayMenuState {
    fn has_song(&self) -> bool {
        !self.title.trim().is_empty()
    }
}

#[derive(Clone, Debug)]
pub struct TrayMenuHit {
    pub id: TrayMenuItemId,
    pub rect: RectF,
    pub enabled: bool,
}

#[derive(Clone, Debug)]
pub struct TrayMenuLayout {
    pub width: f32,
    pub height: f32,
    pub open_row: RectF,
    pub dividers: [f32; 3],
    pub song_row: RectF,
    pub cover_rect: RectF,
    pub title_rect: RectF,
    pub artist_rect: RectF,
    pub like_rect: RectF,
    pub prev_rect: RectF,
    pub play_rect: RectF,
    pub next_rect: RectF,
    pub toggle_lyrics_row: RectF,
    pub toggle_lock_row: RectF,
    pub toggle_mini_row: RectF,
    pub settings_row: RectF,
    pub updates_row: RectF,
    pub exit_row: RectF,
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

    fn is_enabled(&self, id: TrayMenuItemId) -> bool {
        self.hits.iter().any(|h| h.id == id && h.enabled)
    }

    /// Item the keyboard moves to from `from`, or `None` for keys that move nothing. Up and down
    /// go round at the ends, like the menus of Windows.
    pub fn key_target(&self, from: Option<TrayMenuItemId>, key: u16) -> Option<TrayMenuItemId> {
        let rows = KEY_ROWS.len();
        let at = from.and_then(|id| KEY_ROWS.iter().position(|row| row.contains(&id)));
        let (start, step) = match key {
            k if k == VK_DOWN.0 => (at.map_or(0, |i| i + 1), 1),
            k if k == VK_UP.0 => (at.unwrap_or(0) + rows - 1, rows - 1),
            k if k == VK_HOME.0 => (0, 1),
            k if k == VK_END.0 => (rows - 1, rows - 1),
            k if k == VK_LEFT.0 || k == VK_RIGHT.0 => {
                let (row, id) = (KEY_ROWS[at?], from?);
                let i = row.iter().position(|&x| x == id)?;
                let next = if k == VK_RIGHT.0 { i.checked_add(1) } else { i.checked_sub(1) };
                return next.and_then(|i| row.get(i)).copied().filter(|&id| self.is_enabled(id));
            }
            _ => return None,
        };
        (0..rows).map(|n| KEY_ROWS[(start + n * step) % rows]).find_map(|row| {
            // The middle of the three playback buttons is the one people mean.
            let first = if row.len() == 3 { row[1] } else { row[0] };
            std::iter::once(first)
                .chain(row.iter().copied())
                .find(|&id| self.is_enabled(id))
        })
    }

    /// Next row after `from` whose text starts with `ch`, as in any menu.
    fn letter_target(&self, from: Option<TrayMenuItemId>, ch: char) -> Option<TrayMenuItemId> {
        let rows = KEY_ROWS.len();
        let at = from.and_then(|id| KEY_ROWS.iter().position(|row| row.contains(&id)));
        let wanted: Vec<char> = ch.to_lowercase().collect();
        (1..=rows)
            .map(|n| KEY_ROWS[(at.unwrap_or(rows - 1) + n) % rows][0])
            .find(|&id| {
                let text = crate::i18n::ui_label(id.label());
                self.is_enabled(id)
                    && text.chars().next().is_some_and(|c| c.to_lowercase().eq(wanted.iter().copied()))
            })
    }
}

pub fn compute_tray_menu_layout(state: &TrayMenuState) -> TrayMenuLayout {
    let w = TRAY_POPUP_WIDTH_DIP;
    let mut y = 8.0f32;

    let open_row = RectF::new(6.0, y, w - 12.0, HEADER_H);
    y += HEADER_H;

    let div0 = y + DIVIDER_GAP * 0.5;
    y += DIVIDER_GAP;

    let cover_sz = 42.0f32;
    let cover_rect = RectF::new(PAD_X + 2.0, y + (NOW_PLAYING_TOP_H - cover_sz) * 0.5, cover_sz, cover_sz);
    let like_sz = 30.0f32;
    let like_rect = RectF::new(
        w - PAD_X - like_sz,
        y + (NOW_PLAYING_TOP_H - like_sz) * 0.5,
        like_sz,
        like_sz,
    );
    let song_row = RectF::new(6.0, y, like_rect.x - 12.0, NOW_PLAYING_TOP_H);
    let text_x = cover_rect.right() + 10.0;
    let text_w = (like_rect.x - text_x - 6.0).max(40.0);
    let title_rect = RectF::new(text_x, y + 9.0, text_w, 19.0);
    let artist_rect = RectF::new(text_x, y + 29.0, text_w, 16.0);
    y += NOW_PLAYING_TOP_H;

    let play_sz = 40.0f32;
    let skip_sz = 34.0f32;
    let gap = 16.0f32;
    let cy = y + TRANSPORT_ROW_H * 0.5;
    let play_rect = RectF::new((w - play_sz) * 0.5, cy - play_sz * 0.5, play_sz, play_sz);
    let prev_rect = RectF::new(play_rect.x - gap - skip_sz, cy - skip_sz * 0.5, skip_sz, skip_sz);
    let next_rect = RectF::new(play_rect.right() + gap, cy - skip_sz * 0.5, skip_sz, skip_sz);
    y += TRANSPORT_ROW_H;

    let div1 = y + DIVIDER_GAP * 0.5;
    y += DIVIDER_GAP;

    let toggle_lyrics_row = RectF::new(6.0, y, w - 12.0, ROW_H);
    y += ROW_H;
    let toggle_lock_row = RectF::new(6.0, y, w - 12.0, ROW_H);
    y += ROW_H;
    let toggle_mini_row = RectF::new(6.0, y, w - 12.0, ROW_H);
    y += ROW_H;

    let div2 = y + DIVIDER_GAP * 0.5;
    y += DIVIDER_GAP;

    let settings_row = RectF::new(6.0, y, w - 12.0, ROW_H);
    y += ROW_H;
    let updates_row = RectF::new(6.0, y, w - 12.0, ROW_H);
    y += ROW_H;
    let exit_row = RectF::new(6.0, y, w - 12.0, ROW_H);
    y += ROW_H + 8.0;

    let has_song = state.has_song();
    let hits = vec![
        TrayMenuHit { id: TrayMenuItemId::OpenApp, rect: open_row, enabled: true },
        TrayMenuHit { id: TrayMenuItemId::NowPlaying, rect: song_row, enabled: has_song },
        TrayMenuHit { id: TrayMenuItemId::LikeTrack, rect: like_rect, enabled: state.can_like },
        TrayMenuHit { id: TrayMenuItemId::PrevTrack, rect: prev_rect, enabled: has_song },
        TrayMenuHit { id: TrayMenuItemId::PlayPause, rect: play_rect, enabled: has_song },
        TrayMenuHit { id: TrayMenuItemId::NextTrack, rect: next_rect, enabled: has_song },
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
        song_row,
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

/// Draws the whole menu. `lit` is the row under the pointer or picked with the keyboard.
pub fn render_tray_menu(
    r: &mut D2DRenderer,
    state: &TrayMenuState,
    layout: &TrayMenuLayout,
    lit: Option<TrayMenuItemId>,
    pressed: bool,
    look: win_compat::DwmPopupLook,
) {
    let full = RectF::new(0.0, 0.0, layout.width, layout.height);
    let primary = Theme::text_primary();
    let secondary = Theme::text_secondary();
    let disabled = primary.with_alpha(primary.a * 0.35);

    let surface = Theme::popover_surface();
    if look.acrylic {
        r.fill_rect(full, surface.with_alpha(if state.is_light { 0.72 } else { 0.56 }));
    } else if look.rounded {
        r.fill_rect(full, surface.with_alpha(1.0));
    } else {
        r.fill_rounded_rect(full, CARD_RADIUS_FALLBACK, surface.with_alpha(1.0));
        r.stroke_rounded_rect(full, CARD_RADIUS_FALLBACK, Theme::separator(), 1.0);
    }

    let wash = |id: TrayMenuItemId| {
        let on = lit == Some(id) && layout.is_enabled(id);
        let alpha = if pressed { 0.16 } else { 0.09 };
        on.then(|| Theme::ink(if Theme::is_high_contrast() { alpha * 2.5 } else { alpha }))
    };
    for y in layout.dividers {
        r.draw_line(14.0, y, layout.width - 14.0, y, Theme::separator(), 1.0);
    }

    // The song
    if let Some(c) = wash(TrayMenuItemId::NowPlaying) {
        r.fill_rounded_rect(layout.song_row, 8.0, c);
    }
    let cover = layout.cover_rect;
    let drawn = state.artwork_key.as_deref().is_some_and(|key| {
        r.draw_rounded_artwork_flat(key, false, cover, 6.0, 1.0)
            || r.draw_rounded_artwork_flat(key, true, cover, 6.0, 1.0)
    });
    if !drawn {
        r.fill_rounded_rect(cover, 6.0, Theme::ink(0.08));
        r.draw_icon(SfIcon::MusicNote, cover.inset(11.0, 11.0), secondary);
    }
    r.stroke_rounded_rect_inset(cover, 6.0, Theme::ink(0.10), 1.0);
    if state.has_song() {
        let (title, artist) = (layout.title_rect, layout.artist_rect);
        if state.artist.trim().is_empty() {
            let whole = RectF::new(title.x, cover.y, title.w, cover.h);
            r.draw_text_raw(&state.title, whole, 13.0, 600, primary, TextAlign::Left, true, false);
        } else {
            r.draw_text_raw(&state.title, title, 13.0, 600, primary, TextAlign::Left, true, false);
            r.draw_text_raw(&state.artist, artist, 11.5, 400, secondary, TextAlign::Left, true, false);
        }
    } else {
        let whole = RectF::new(layout.title_rect.x, cover.y, layout.title_rect.w, cover.h);
        r.draw_text("未在播放", whole, 13.0, 500, secondary, TextAlign::Left, true, false);
    }

    let round_button = |id: TrayMenuItemId, rect: RectF, icon: SfIcon, size: f32, color: Color, plate: bool| {
        let radius = rect.w * 0.5;
        if plate {
            r.fill_circle(rect.center_x(), rect.center_y(), radius, Theme::ink(0.07));
        }
        if let Some(c) = wash(id) {
            r.fill_circle(rect.center_x(), rect.center_y(), radius, c);
        }
        let color = if layout.is_enabled(id) { color } else { disabled };
        let inset = (rect.w - size) * 0.5;
        r.draw_icon(icon, rect.inset(inset, inset), color);
    };
    let (heart, heart_color) = if state.is_liked {
        (SfIcon::HeartFilled, state.accent)
    } else {
        (SfIcon::Heart, secondary)
    };
    round_button(TrayMenuItemId::LikeTrack, layout.like_rect, heart, 18.0, heart_color, false);
    let play = if state.is_playing { SfIcon::Pause } else { SfIcon::Play };
    round_button(TrayMenuItemId::PrevTrack, layout.prev_rect, SfIcon::Prev, 20.0, primary, false);
    round_button(TrayMenuItemId::PlayPause, layout.play_rect, play, 20.0, primary, true);
    round_button(TrayMenuItemId::NextTrack, layout.next_rect, SfIcon::Next, 20.0, primary, false);

    let on_off = |on: bool| if on { "已开启" } else { "已关闭" };
    let lock = if state.desktop_lyrics_locked { SfIcon::Lock } else { SfIcon::LockOpen };
    let lock_text = if state.desktop_lyrics_locked { "已锁定" } else { "未锁定" };
    let rows = [
        (TrayMenuItemId::OpenApp, layout.open_row, SfIcon::House, ""),
        (
            TrayMenuItemId::ToggleDesktopLyrics,
            layout.toggle_lyrics_row,
            SfIcon::LyricsBubble,
            on_off(state.desktop_lyrics_enabled),
        ),
        (
            TrayMenuItemId::ToggleDesktopLyricsLock,
            layout.toggle_lock_row,
            lock,
            if state.desktop_lyrics_enabled { lock_text } else { "" },
        ),
        (
            TrayMenuItemId::ToggleMinimalMode,
            layout.toggle_mini_row,
            SfIcon::MinimalMode,
            on_off(state.minimal_mode),
        ),
        (TrayMenuItemId::OpenSettings, layout.settings_row, SfIcon::Gear, ""),
        (TrayMenuItemId::CheckUpdates, layout.updates_row, SfIcon::Refresh, ""),
        (TrayMenuItemId::ExitApp, layout.exit_row, SfIcon::Power, ""),
    ];
    for (id, row, icon, status) in rows {
        if let Some(c) = wash(id) {
            r.fill_rounded_rect(row, 6.0, c);
        }
        let enabled = layout.is_enabled(id);
        let (text_color, side_color) = if enabled { (primary, secondary) } else { (disabled, disabled) };
        r.draw_icon(icon, RectF::new(row.x + 11.0, row.center_y() - 8.0, 16.0, 16.0), side_color);
        let mut right = row.right() - 12.0;
        if !status.is_empty() {
            let shown = crate::i18n::ui_label(status);
            let w = r.measure_single_line_text_width(&shown, 11.5, 400).ceil() + 1.0;
            let at = RectF::new(right - w, row.y, w, row.h);
            r.draw_text_raw(&shown, at, 11.5, 400, side_color, TextAlign::Right, true, false);
            right -= w + 8.0;
        }
        let x = row.x + 36.0;
        // Bold, because clicking the tray icon does the same.
        let weight = if id == TrayMenuItemId::OpenApp { 600 } else { 500 };
        let at = RectF::new(x, row.y, right - x, row.h);
        let label = crate::i18n::ui_label(id.label());
        r.draw_text_raw(&label, at, 13.0, weight, text_color, TextAlign::Left, true, false);
    }
}

// ============================================================================
// The window
// ============================================================================

struct PopupCbState {
    /// The main window, which gets what is chosen. It does not own the popup: an owner would come
    /// to the front with it, and again when the popup closes.
    main_hwnd: HWND,
    layout: TrayMenuLayout,
    dpi_scale: f32,
    lit: Option<TrayMenuItemId>,
    /// Item the mouse button went down on.
    pressed: Option<TrayMenuItemId>,
    last_mouse: Option<(i16, i16)>,
    tracking_leave: bool,
    visible: bool,
}

impl PopupCbState {
    fn hit(&self, at: (i16, i16)) -> Option<TrayMenuItemId> {
        let scale = self.dpi_scale.max(0.5);
        self.layout.hit_test(f32::from(at.0) / scale, f32::from(at.1) / scale)
    }

    fn reset(&mut self, visible: bool) {
        self.visible = visible;
        self.lit = None;
        self.pressed = None;
        self.last_mouse = None;
        self.tracking_leave = false;
    }
}

thread_local! {
    static POPUP_STATES: RefCell<HashMap<usize, PopupCbState>> = RefCell::new(HashMap::new());
}

fn with_popup<T>(hwnd: HWND, f: impl FnOnce(&mut PopupCbState) -> T) -> Option<T> {
    POPUP_STATES.with(|cell| cell.borrow_mut().get_mut(&(hwnd.0 as usize)).map(f))
}

/// `item` is `None` when only the picture changed.
unsafe fn post_action(owner: HWND, item: Option<TrayMenuItemId>) {
    let (id, repaint) = item.map_or((0, 1), |id| (id.to_cmd_id(), 0));
    let _ = PostMessageW(Some(owner), WM_APP_TRAY_POPUP_ACTION, WPARAM(id), LPARAM(repaint));
}

unsafe fn close_popup(hwnd: HWND) {
    let owner = with_popup(hwnd, |st| {
        let was_open = st.visible;
        st.reset(false);
        was_open.then_some(st.main_hwnd)
    });
    if let Some(owner) = owner.flatten() {
        let _ = ShowWindow(hwnd, SW_HIDE);
        let _ = PostMessageW(Some(owner), WM_APP_TRAY_POPUP_CLOSED, WPARAM(0), LPARAM(0));
    }
}

unsafe extern "system" fn tray_popup_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let point = || ((lparam.0 & 0xFFFF) as i16, ((lparam.0 >> 16) & 0xFFFF) as i16);
    match msg {
        WM_MOUSEMOVE => {
            let at = point();
            let moved = with_popup(hwnd, |st| {
                // Windows repeats the position when the window appears or changes under a resting
                // pointer; that must not take the row away from the keyboard.
                if st.last_mouse.replace(at) == Some(at) {
                    return (None, false);
                }
                let hit = st.hit(at).filter(|&id| st.pressed.is_none_or(|p| p == id));
                let changed = std::mem::replace(&mut st.lit, hit) != hit;
                let track = !std::mem::replace(&mut st.tracking_leave, true);
                (changed.then_some(st.main_hwnd), track)
            });
            if let Some((changed, track)) = moved {
                if track {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = TrackMouseEvent(&mut tme);
                }
                if let Some(owner) = changed {
                    post_action(owner, None);
                }
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE_MSG => {
            let owner = with_popup(hwnd, |st| {
                st.tracking_leave = false;
                st.last_mouse = None;
                st.lit.take().map(|_| st.main_hwnd)
            });
            if let Some(owner) = owner.flatten() {
                post_action(owner, None);
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let owner = with_popup(hwnd, |st| {
                st.pressed = st.hit(point());
                st.lit = st.pressed;
                st.main_hwnd
            });
            SetCapture(hwnd);
            if let Some(owner) = owner {
                post_action(owner, None);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let released = with_popup(hwnd, |st| {
                let hit = st.hit(point());
                let clicked = st.pressed.take().filter(|&id| hit == Some(id));
                st.lit = hit;
                (st.main_hwnd, clicked)
            });
            let _ = ReleaseCapture();
            if let Some((owner, clicked)) = released {
                post_action(owner, None);
                if clicked.is_some() {
                    post_action(owner, clicked);
                }
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let key = wparam.0 as u16;
            if key == VK_ESCAPE.0 || key == VK_TAB.0 {
                close_popup(hwnd);
                return LRESULT(0);
            }
            let used = with_popup(hwnd, |st| {
                if key == VK_RETURN.0 || key == VK_SPACE.0 {
                    // Holding the key down must not press the button again and again.
                    let repeated = lparam.0 & (1 << 30) != 0;
                    return st.lit.filter(|_| !repeated).map(|id| (st.main_hwnd, Some(id)));
                }
                let to = st.layout.key_target(st.lit, key)?;
                st.lit = Some(to);
                Some((st.main_hwnd, None))
            });
            if let Some((owner, item)) = used.flatten() {
                post_action(owner, item);
            }
            LRESULT(0)
        }
        WM_CHAR => {
            let found = char::from_u32(wparam.0 as u32).filter(|c| !c.is_control() && *c != ' ');
            let owner = found.and_then(|ch| {
                with_popup(hwnd, |st| {
                    st.lit = Some(st.layout.letter_target(st.lit, ch)?);
                    Some(st.main_hwnd)
                })
            });
            if let Some(owner) = owner.flatten() {
                post_action(owner, None);
            }
            LRESULT(0)
        }
        WM_ACTIVATE if (wparam.0 & 0xFFFF) == WA_INACTIVE as usize => {
            close_popup(hwnd);
            LRESULT(0)
        }
        // Alt+F4 would destroy the window, and the menu could not open again.
        // The place was chosen for the screens as they were before WM_DISPLAYCHANGE.
        WM_KILLFOCUS | WM_CLOSE | WM_DISPLAYCHANGE => {
            close_popup(hwnd);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// Opens a menu that [`TrayMenuWindow::prepare_at`] has drawn. This sends activation messages to
/// the main window at once, so its state must not be borrowed.
pub unsafe fn show(hwnd: HWND) {
    let _ = with_popup(hwnd, |st| st.reset(true));
    let _ = ShowWindow(hwnd, SW_SHOW);
    let _ = SetForegroundWindow(hwnd);
    // Without the focus, keys arrive as Alt combinations and none of them would work.
    let _ = SetFocus(Some(hwnd));
}

pub struct TrayMenuWindow {
    hwnd: HWND,
    swap_chain: IDXGISwapChain1,
    /// Keep the surface attached to the window.
    _dcomp_target: IDCompositionTarget,
    _dcomp_visual: IDCompositionVisual,
    dcomp_device: IDCompositionDevice,
    d2d_device_ptr: usize,
    swap_size_px: (u32, u32),
    last_state: TrayMenuState,
    dpi_scale: f32,
    look: win_compat::DwmPopupLook,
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
            w!("AM Light"),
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
        POPUP_STATES.with(|cell| {
            cell.borrow_mut().insert(
                hwnd.0 as usize,
                PopupCbState {
                    main_hwnd,
                    layout,
                    dpi_scale: 1.0,
                    lit: None,
                    pressed: None,
                    last_mouse: None,
                    tracking_leave: false,
                    visible: false,
                },
            );
        });

        Ok(Self {
            hwnd,
            swap_chain,
            _dcomp_target: dcomp_target,
            _dcomp_visual: dcomp_visual,
            dcomp_device: dcomp_device.clone(),
            d2d_device_ptr: d2d_device.as_raw() as usize,
            swap_size_px: (268, 360),
            last_state: state,
            dpi_scale: 1.0,
            look: win_compat::DwmPopupLook::default(),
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
    pub fn last_state(&self) -> &TrayMenuState {
        &self.last_state
    }

    #[inline]
    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    /// Places and draws the menu, still hidden, next to a screen position: the pointer or the tray
    /// icon. [`show`] then opens it.
    pub unsafe fn prepare_at(
        &mut self,
        anchor_px: (i32, i32),
        r: &mut D2DRenderer,
        state: TrayMenuState,
    ) -> Result<(), String> {
        // The window may still be on another monitor, so its own DPI is no guide.
        self.dpi_scale = (win_compat::get_dpi_near(anchor_px).max(96) as f32 / 96.0).clamp(1.0, 3.0);
        let layout = compute_tray_menu_layout(&state);
        let (pw, ph) = self.size_px(&layout);

        let pt = POINT { x: anchor_px.0, y: anchor_px.1 };
        let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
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
        let margin = (8.0 * self.dpi_scale).round() as i32;
        let (x, y) = place_tray_popup_in_work_area(anchor_px, (pw as i32, ph as i32), work, margin);

        self.look = win_compat::apply_dwm_acrylic_popup_compat(self.hwnd, state.is_light, !state.solid);
        let _ = with_popup(self.hwnd, |st| st.reset(false));
        self.paint(r, state, layout)?;
        let _ = SetWindowPos(
            self.hwnd,
            Some(HWND_TOPMOST),
            x,
            y,
            pw as i32,
            ph as i32,
            SWP_NOACTIVATE,
        );
        Ok(())
    }

    pub unsafe fn refresh(&mut self, r: &mut D2DRenderer, state: TrayMenuState) -> Result<(), String> {
        if (state.is_light, state.solid) != (self.last_state.is_light, self.last_state.solid) {
            self.look = win_compat::apply_dwm_acrylic_popup_compat(self.hwnd, state.is_light, !state.solid);
        }
        let layout = compute_tray_menu_layout(&state);
        self.paint(r, state, layout)
    }

    fn size_px(&self, layout: &TrayMenuLayout) -> (u32, u32) {
        let px = |dip: f32| (dip * self.dpi_scale).round().max(1.0) as u32;
        (px(layout.width), px(layout.height))
    }

    unsafe fn paint(
        &mut self,
        r: &mut D2DRenderer,
        state: TrayMenuState,
        layout: TrayMenuLayout,
    ) -> Result<(), String> {
        let (pw, ph) = self.size_px(&layout);
        if self.swap_size_px != (pw, ph) {
            self.swap_chain
                .ResizeBuffers(2, pw, ph, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SWAP_CHAIN_FLAG(0))
                .map_err(|e| format!("ResizeBuffers(tray popup): {e}"))?;
            self.swap_size_px = (pw, ph);
        }
        let scale = self.dpi_scale;
        let (lit, pressed) = with_popup(self.hwnd, |st| {
            st.layout = layout.clone();
            st.dpi_scale = scale;
            // What is under the pointer may have been switched off by the last click.
            st.lit = st.lit.filter(|&id| layout.is_enabled(id));
            (st.lit, st.pressed.is_some())
        })
        .unwrap_or((None, false));
        let look = self.look;
        r.paint_popup(&self.swap_chain, scale, |r| {
            render_tray_menu(r, &state, &layout, lit, pressed, look);
        })?;
        self.last_state = state;
        let _ = self.dcomp_device.Commit();
        Ok(())
    }
}

impl Drop for TrayMenuWindow {
    fn drop(&mut self) {
        POPUP_STATES.with(|cell| {
            cell.borrow_mut().remove(&(self.hwnd.0 as usize));
        });
        unsafe {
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
    fn tray_popup_layout_hit_tests_and_disables_lock_when_lyrics_off() {
        let mut st = TrayMenuState { title: "Song".into(), ..Default::default() };
        let lay_off = compute_tray_menu_layout(&st);
        assert_eq!(lay_off.hit_test(lay_off.toggle_lock_row.center_x(), lay_off.toggle_lock_row.center_y()), None);
        assert_eq!(lay_off.hit_test(lay_off.like_rect.center_x(), lay_off.like_rect.center_y()), None);
        assert_eq!(
            lay_off.hit_test(lay_off.toggle_lyrics_row.center_x(), lay_off.toggle_lyrics_row.center_y()),
            Some(TrayMenuItemId::ToggleDesktopLyrics)
        );
        assert_eq!(
            lay_off.hit_test(lay_off.play_rect.center_x(), lay_off.play_rect.center_y()),
            Some(TrayMenuItemId::PlayPause)
        );

        st.desktop_lyrics_enabled = true;
        st.can_like = true;
        let lay_on = compute_tray_menu_layout(&st);
        assert_eq!(
            lay_on.hit_test(lay_on.toggle_lock_row.center_x(), lay_on.toggle_lock_row.center_y()),
            Some(TrayMenuItemId::ToggleDesktopLyricsLock)
        );
        assert_eq!(
            lay_on.hit_test(lay_on.like_rect.center_x(), lay_on.like_rect.center_y()),
            Some(TrayMenuItemId::LikeTrack)
        );
    }

    #[test]
    fn nothing_playing_leaves_no_playback_button_to_press() {
        let lay = compute_tray_menu_layout(&TrayMenuState::default());
        for rect in [lay.song_row, lay.prev_rect, lay.play_rect, lay.next_rect] {
            assert_eq!(lay.hit_test(rect.center_x(), rect.center_y()), None);
        }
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
            let mut r = crate::d2d_renderer::D2DRenderer::new(main, 500, 400, 1.0).unwrap();
            let Some(dcomp) = r.dcomp_device.clone() else {
                return;
            };
            assert!(is_above(other, main));

            let mut popup =
                TrayMenuWindow::create(main, &r.d2d_device, &r.dxgi_device, &dcomp).unwrap();
            popup.prepare_at((200, 300), &mut r, TrayMenuState::default()).unwrap();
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
    fn arrow_keys_walk_the_rows_and_skip_what_is_off() {
        use TrayMenuItemId::*;
        let idle = compute_tray_menu_layout(&TrayMenuState::default());
        assert_eq!(idle.key_target(None, VK_DOWN.0), Some(OpenApp));
        assert_eq!(idle.key_target(None, VK_UP.0), Some(ExitApp));
        assert_eq!(idle.key_target(Some(OpenApp), VK_DOWN.0), Some(ToggleDesktopLyrics));
        assert_eq!(idle.key_target(Some(ToggleDesktopLyrics), VK_DOWN.0), Some(ToggleMinimalMode));
        assert_eq!(idle.key_target(Some(ToggleDesktopLyrics), VK_UP.0), Some(OpenApp));
        assert_eq!(idle.key_target(Some(ExitApp), VK_DOWN.0), Some(OpenApp));
        assert_eq!(idle.key_target(Some(OpenSettings), VK_HOME.0), Some(OpenApp));
        assert_eq!(idle.key_target(Some(OpenApp), VK_END.0), Some(ExitApp));
        assert_eq!(idle.key_target(Some(OpenApp), VK_RIGHT.0), None);

        let playing = compute_tray_menu_layout(&TrayMenuState {
            title: "Song".into(),
            can_like: true,
            ..Default::default()
        });
        assert_eq!(playing.key_target(Some(OpenApp), VK_DOWN.0), Some(NowPlaying));
        assert_eq!(playing.key_target(Some(NowPlaying), VK_RIGHT.0), Some(LikeTrack));
        assert_eq!(playing.key_target(Some(LikeTrack), VK_DOWN.0), Some(PlayPause));
        assert_eq!(playing.key_target(Some(PlayPause), VK_LEFT.0), Some(PrevTrack));
        assert_eq!(playing.key_target(Some(PrevTrack), VK_LEFT.0), None);
        assert_eq!(playing.key_target(Some(PlayPause), VK_RIGHT.0), Some(NextTrack));
        assert_eq!(playing.key_target(Some(NextTrack), VK_UP.0), Some(NowPlaying));
    }

    #[test]
    fn every_text_of_the_menu_is_translated() {
        use crate::i18n::{ui_label_for, ResolvedLang};
        let rows = KEY_ROWS.iter().flat_map(|row| row.iter()).map(|id| id.label());
        let states = ["已开启", "已关闭", "已锁定", "未锁定"];
        for text in rows.chain(states).filter(|t| !t.is_empty()) {
            for lang in [ResolvedLang::En, ResolvedLang::Ko] {
                let shown = ui_label_for(text, lang);
                let han = shown.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c));
                assert!(!han, "{text} is shown as {shown}");
            }
        }
    }

    #[test]
    fn every_item_can_be_reached_with_the_keyboard() {
        let lay = compute_tray_menu_layout(&TrayMenuState::default());
        for hit in &lay.hits {
            assert!(KEY_ROWS.iter().any(|row| row.contains(&hit.id)), "{:?}", hit.id);
            assert_eq!(TrayMenuItemId::from_cmd_id(hit.id.to_cmd_id()), Some(hit.id));
        }
    }
}
