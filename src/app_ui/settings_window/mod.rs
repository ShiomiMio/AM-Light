mod index;
mod keyboard;
mod spots;
use super::*;
use index::Setting;
use keyboard::{draw_focus_ring, KeyFocus};
pub(in crate::app_ui) use spots::{SettingsSpot, Spot};
use settings_widgets::{DrawnControl, SwitchDrag};
use settings_nav::{SettingsDetailPage as Detail, SettingsSectionId as Section};

impl AppUi {
    #[inline]
    pub(crate) fn is_lyrics_page_active_for_settings(&self) -> bool {
        self.show_lyrics_overlay
            || self.lyrics_open_spring.target > 0.5
            || self.lyrics_open_spring.value > 0.12
    }

    pub(crate) fn collect_cache_mem_counts(&self) -> CacheMemCounts {
        let count_for = |b: PlaybackBackend| {
            let sidebar_n = PlaylistDiskCache::backend_key(b)
                .and_then(|k| self.playlist_cache.sidebar_by_backend.get(k))
                .map_or(0, Vec::len);
            let detail_n = self
                .playlist_cache
                .details
                .values()
                .filter(|d| is_sidebar_playlist_kind_for_backend(&d.kind, b))
                .count();
            sidebar_n + detail_n
        };
        CacheMemCounts {
            detail_mem_items: self.detail_mem_cache.len(),
            am_playlists: count_for(PlaybackBackend::AppleMusicNative),
            netease_playlists: count_for(PlaybackBackend::NetEase),
            qq_playlists: count_for(PlaybackBackend::QQMusic),
            kugou_playlists: count_for(PlaybackBackend::KuGou),
            bili_playlists: count_for(PlaybackBackend::Bilibili),
            spotify_playlists: count_for(PlaybackBackend::Spotify),
            local_songs: self.local_songs.len(),
        }
    }

    pub(crate) fn request_cache_stats_refresh(&mut self, force: bool) {
        if self.cache_scan_in_flight {
            return;
        }
        if !force
            && self
                .cache_overview
                .scanned_at
                .is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(15))
        {
            return;
        }
        self.cache_scan_in_flight = true;
        self.cache_overview.scanning = true;
        let mem = self.collect_cache_mem_counts();
        let tx = self.tx.clone();
        let wake = self.wake_hwnd;
        self.rt.spawn(async move {
            let snapshot = tokio::task::spawn_blocking(move || {
                cache_stats::scan_all_platform_caches_blocking(mem)
            })
            .await
            .unwrap_or_default();
            let _ = tx.send(AsyncMsg::CacheOverviewLoaded(snapshot));
            Self::post_ui_wake(wake);
        });
    }

    pub(crate) fn request_supporters_refresh(&mut self, force: bool) {
        if self.wake_hwnd == 0 || std::env::var_os("AM_LIGHT_TEST_SANDBOX").is_some() {
            return;
        }
        if self.supporters.loading {
            return;
        }
        if !force
            && !self.supporters.items.is_empty()
            && self
                .supporters
                .fetched_at
                .is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(300))
        {
            return;
        }
        if force {
            self.supporters.requested_avatars.clear();
            self.supporters.avatar_bytes.clear();
        }
        self.supporters.loading = true;
        self.supporters.error = None;
        let tx = self.tx.clone();
        let wake = self.wake_hwnd;
        self.rt.spawn(async move {
            let res = crate::supporters::fetch_supporters_live().await;
            let _ = tx.send(AsyncMsg::SupportersLoaded(res));
            Self::post_ui_wake(wake);
        });
    }

    pub(crate) fn request_supporter_avatar(
        &mut self,
        renderer: &D2DRenderer,
        key: &str,
        url: &str,
    ) -> bool {
        if url.is_empty()
            || self.wake_hwnd == 0
            || std::env::var_os("AM_LIGHT_TEST_SANDBOX").is_some()
            || renderer.has_artwork(key, false)
            || self.supporters.avatar_bytes.contains_key(key)
            || !self.supporters.requested_avatars.insert(key.to_string())
        {
            return false;
        }
        let key_owned = key.to_string();
        let url_owned = url.to_string();
        let tx = self.tx.clone();
        let wake = self.wake_hwnd;
        self.rt.spawn(async move {
            match crate::supporters::fetch_supporter_avatar_bytes(&url_owned).await {
                Ok(bytes) => {
                    let _ = tx.send(AsyncMsg::SupporterAvatarLoaded {
                        key: key_owned,
                        bytes,
                    });
                }
                Err(err) => {
                    crate::logger::warn(
                        "supporters",
                        &format!("avatar fetch failed for {key_owned} ({url_owned}): {err}"),
                    );
                    let _ = tx.send(AsyncMsg::SupporterAvatarFailed { key: key_owned });
                }
            }
            Self::post_ui_wake(wake);
        });
        true
    }

    pub(crate) fn open_settings_overlay(&mut self, section: Option<Section>) {
        if section.is_some() {
            self.pending_settings_section = section;
        }
        // Hide any previously open detached Settings window when switching to the regular overlay.
        if self.settings_hwnd != 0 {
            let sh = self.settings_hwnd;
            self.settings_hwnd = 0;
            unsafe {
                let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                    Some(windows::Win32::Foundation::HWND(sh as *mut _)),
                    windows::Win32::UI::WindowsAndMessaging::WM_CLOSE,
                    windows::Win32::Foundation::WPARAM(0),
                    windows::Win32::Foundation::LPARAM(0),
                );
            }
        }
        self.show_more_popover = false;
        self.show_queue_popover = false;
        self.show_sidebar_footer_popover = false;
        self.context_menu = None;
        let mut surface = self
            .settings_overlay_surface
            .take()
            .unwrap_or_else(|| Box::new(SettingsSurface::default()));
        surface.open(self);
        surface.trigger_open_transition(self.settings.reduce_motion);
        self.settings_overlay_surface = Some(surface);
        self.show_settings_overlay = true;
        if self.settings.reduce_motion {
            self.settings_overlay_open_t = 1.0;
        }
        self.request_cache_stats_refresh(false);
    }

    /// Moves the Settings overlay into its own detached window, keeping the current page.
    pub(crate) fn detach_settings_overlay_to_window(&mut self) {
        if self.wake_hwnd == 0 || self.is_lyrics_page_active_for_settings() {
            return;
        }
        self.pending_settings_section =
            Some(self.settings_nav.active_subpage.unwrap_or(Section::General));
        self.pending_settings_detail = self.settings_nav.active_detail;
        self.close_settings_overlay();
        self.settings_overlay_open_t = 0.0;
        Self::post_win_msg(self.wake_hwnd, WM_APP_SETTINGS_WINDOW);
    }

    /// Puts Settings back into the main window after its detached window asks to dock.
    pub(crate) fn dock_settings_window_to_overlay(&mut self) {
        self.pending_settings_section =
            Some(self.settings_nav.active_subpage.unwrap_or(Section::General));
        self.pending_settings_detail = self.settings_nav.active_detail;
        self.open_settings_overlay(None);
    }

    pub(crate) fn close_settings_overlay(&mut self) {
        if !self.show_settings_overlay {
            return;
        }
        self.show_settings_overlay = false;
        self.show_output_device_popover = false;
        SettingsSurface::reset_focus(self);
        if let Some(mut s) = self.settings_overlay_surface.take() {
            s.cancel_drag(self);
            s.clear_editor(self);
            s.focused = false;
            self.settings_overlay_surface = Some(s);
        }
        if self.settings.reduce_motion {
            self.settings_overlay_open_t = 0.0;
        }
    }

    pub(super) fn request_settings_window(&mut self, section: Option<Section>) -> bool {
        if self.wake_hwnd == 0 || self.settings_window_view {
            return false;
        }
        if self.is_lyrics_page_active_for_settings() {
            // Opened from Lyrics page: use the standalone detached window for side-by-side preview.
            self.close_menus();
            self.show_settings_overlay = false;
            self.settings_overlay_open_t = 0.0;
            if section.is_some() {
                self.pending_settings_section = section;
            }
            Self::post_win_msg(self.wake_hwnd, WM_APP_SETTINGS_WINDOW);
            return true;
        }
        // Regular views: open as an in-window floating Settings overlay over the main window.
        self.open_settings_overlay(section);
        true
    }

    pub(crate) fn settings_overlay_panel_rect(win_rect: RectF) -> RectF {
        let max_w = (win_rect.w - 32.0).max(320.0);
        let max_h = (win_rect.h - 32.0).max(300.0);
        let pw = (win_rect.w - 84.0).clamp(720.0, 960.0).min(max_w);
        let ph = (win_rect.h - 68.0).clamp(520.0, 700.0).min(max_h);
        RectF::new(
            win_rect.x + (win_rect.w - pw) * 0.5,
            win_rect.y + (win_rect.h - ph) * 0.5,
            pw,
            ph,
        )
    }

    pub(crate) fn draw_settings_overlay_modal(&mut self, r: &mut D2DRenderer, win_rect: RectF, dt: f32) {
        let raw_t = self.settings_overlay_open_t.clamp(0.0, 1.0);
        if !self.show_settings_overlay && raw_t <= 0.008 {
            self.settings_overlay_rect = RectF::default();
            return;
        }
        let ease = if self.settings.reduce_motion {
            if self.show_settings_overlay { 1.0 } else { 0.0 }
        } else {
            raw_t
        };
        if ease <= 0.005 {
            self.settings_overlay_rect = RectF::default();
            return;
        }

        let dpi = r.dpi_scale.max(1.0);
        let snap_px = |v: f32| (v * dpi).round() / dpi;
        let raw_panel = Self::settings_overlay_panel_rect(win_rect);
        let base_panel = RectF::new(
            snap_px(raw_panel.x),
            snap_px(raw_panel.y),
            snap_px(raw_panel.w),
            snap_px(raw_panel.h),
        );
        // Keep Settings text at exact 1:1 pixel scale throughout the transition so Direct2D
        // never changes glyph rasterization/snapping mid-animation; settle via opacity + integer-px drift.
        let ease = smoothstep(0.0, 0.72, ease);
        let dy = snap_px((1.0 - ease) * 10.0);
        let panel = RectF::new(base_panel.x, base_panel.y + dy, base_panel.w, base_panel.h);
        self.settings_overlay_rect = panel;

        // Soft modal backdrop blur + scrim
        if !self.settings.reduce_transparency {
            let blurred = r.draw_window_backdrop_blur(win_rect, 11.0 * ease, ease);
            let scrim_a = if blurred { 0.24 } else { 0.36 };
            r.fill_rect(win_rect, Theme::scrim(scrim_a * ease));
        } else {
            r.fill_rect(win_rect, Theme::scrim(0.36 * ease));
        }

        let mut surface = self
            .settings_overlay_surface
            .take()
            .unwrap_or_else(|| Box::new(SettingsSurface::default()));
        let mask_surface_hover = self.mouse_pos.0 < -9000.0 && self.mouse_pos.1 < -9000.0;
        let saved_surface_ptr = surface.pointer;
        let saved_surface_pressed = surface.pressed;
        if mask_surface_hover {
            surface.pointer = (-9999.0, -9999.0);
            surface.pressed = false;
        }
        let pushed_fade = ease < 0.995 && r.push_opacity_layer(panel.inset(-2.0, -2.0), ease);
        let pushed_clip = r.push_rounded_clip(panel, 18.0);
        let prev_output_anchor = self.output_device_popover_anchor;
        self.output_device_popover_anchor = RectF::default();
        r.restore_default_dc_aa_state();
        r.set_transform(&windows_numerics::Matrix3x2 {
            M11: 1.0,
            M22: 1.0,
            M31: panel.x,
            M32: panel.y,
            ..Default::default()
        });
        self.a11y.settings_layer = r.text_log.layer();
        surface.draw_embedded(self, r, base_panel.w, base_panel.h, dt);
        r.reset_transform();
        if self.output_device_popover_anchor.w > 0.0 {
            self.output_device_popover_anchor.x += panel.x;
            self.output_device_popover_anchor.y += panel.y;
        } else if self.show_output_device_popover && prev_output_anchor.w > 0.0 {
            self.output_device_popover_anchor = prev_output_anchor;
        }
        if mask_surface_hover {
            surface.pointer = saved_surface_ptr;
            surface.pressed = saved_surface_pressed;
        }

        if pushed_clip {
            r.pop_layer();
        }
        // Subtle perimeter catchlight in dark mode only (keep Light Mode completely borderless)
        if !Theme::is_light() {
            r.stroke_rounded_rect(
                panel.inset(0.5, 0.5),
                17.5,
                Color::rgba(255, 255, 255, 0.12 * ease),
                1.0,
            );
        }
        if pushed_fade {
            r.pop_layer();
        }
        self.settings_overlay_surface = Some(surface);
    }

    pub(crate) fn settings_overlay_has_child_modal(&self) -> bool {
        self.qr_zoom_open
            || self.show_output_device_popover
            || self.local_folder_modal.is_some()
            || self.listen_together.modal_open
            || self.update_modal.is_some()
            || self.whats_new_modal.is_some()
            || self.close_prompt_open
    }

    pub(crate) fn settings_overlay_mouse_move(&mut self, x: f32, y: f32) -> bool {
        let panel = self.settings_overlay_rect;
        let lx = x - panel.x;
        let ly = y - panel.y;
        let mut surface = self
            .settings_overlay_surface
            .take()
            .unwrap_or_else(|| Box::new(SettingsSurface::default()));
        let was_int = surface.last_hover_interactive;
        let was_link = surface.last_hover_link_idx;
        let was_hit = surface.last_hover_hit_idx;
        let dragging = surface.is_dragging() || surface.pressed;
        surface.motion(self, lx, ly);
        let (now_int, now_link, now_hit) = surface.hover_probe(lx, ly);
        surface.last_hover_interactive = now_int;
        surface.last_hover_link_idx = now_link;
        surface.last_hover_hit_idx = now_hit;
        let changed = dragging
            || surface.animating
            || self.has_settling_toggle
            || now_int != was_int
            || now_link != was_link
            || now_hit != was_hit;
        self.settings_overlay_surface = Some(surface);
        changed
    }

    pub(crate) fn settings_overlay_mouse_down(&mut self, x: f32, y: f32) -> bool {
        let panel = self.settings_overlay_rect;
        if !panel.contains(x, y) {
            return true;
        }
        let lx = x - panel.x;
        let ly = y - panel.y;
        let mut surface = self
            .settings_overlay_surface
            .take()
            .unwrap_or_else(|| Box::new(SettingsSurface::default()));
        surface.down(self, lx, ly);
        self.settings_overlay_surface = Some(surface);
        true
    }

    pub(crate) fn settings_overlay_mouse_up(&mut self, x: f32, y: f32) -> bool {
        let panel = self.settings_overlay_rect;
        let mut surface = self
            .settings_overlay_surface
            .take()
            .unwrap_or_else(|| Box::new(SettingsSurface::default()));
        let was_pressed = surface.pressed;
        let was_drag = surface.drag.is_some();
        if !was_pressed && !was_drag && !panel.contains(x, y) {
            self.settings_overlay_surface = Some(surface);
            // Allow clicking the visible main-window top-right controls (`—`, `□`, `×`) directly
            // without requiring a separate scrim dismiss click first.
            let win_ctrl_act = self
                .hit_regions
                .iter()
                .rev()
                .find(|hr| hr.rect.contains(x, y))
                .map(|hr| hr.action.clone())
                .filter(|act| {
                    matches!(
                        act,
                        UiAction::WindowClose
                            | UiAction::WindowMinimize
                            | UiAction::WindowToggleMaximize
                    )
                });
            if let Some(act) = win_ctrl_act {
                self.execute_action(act);
            } else {
                self.close_settings_overlay();
            }
            return true;
        }
        let lx = x - panel.x;
        let ly = y - panel.y;
        surface.up(self, lx, ly);
        let cmd = surface.take_window_cmd();
        self.settings_overlay_surface = Some(surface);
        match cmd {
            Some(SettingsWindowCmd::Close) => self.close_settings_overlay(),
            Some(SettingsWindowCmd::Detach) => self.detach_settings_overlay_to_window(),
            _ => {}
        }
        true
    }

    pub(crate) fn settings_overlay_wheel(&mut self, delta: f32) {
        let mut surface = self
            .settings_overlay_surface
            .take()
            .unwrap_or_else(|| Box::new(SettingsSurface::default()));
        surface.wheel(self, delta);
        self.settings_overlay_surface = Some(surface);
    }

    pub(crate) fn settings_overlay_escape(&mut self) -> bool {
        let mut surface = self
            .settings_overlay_surface
            .take()
            .unwrap_or_else(|| Box::new(SettingsSurface::default()));
        let handled = surface.escape(self);
        self.settings_overlay_surface = Some(surface);
        if !handled {
            self.close_settings_overlay();
        }
        true
    }

    pub(crate) fn settings_overlay_text(&mut self, ch: char) -> bool {
        let mut surface = self
            .settings_overlay_surface
            .take()
            .unwrap_or_else(|| Box::new(SettingsSurface::default()));
        surface.text(self, ch);
        self.settings_overlay_surface = Some(surface);
        true
    }

    pub(crate) fn settings_overlay_key_down(
        &mut self,
        vk: u16,
        ctrl: bool,
        shift: bool,
    ) -> (bool, Option<String>) {
        let Some(mut surface) = self.settings_overlay_surface.take() else {
            return (false, None);
        };
        let out = surface.key_down(self, vk, ctrl, shift);
        self.settings_overlay_surface = Some(surface);
        out
    }

    pub(crate) fn settings_overlay_text_field_focused(&self) -> bool {
        (self.settings_nav.lyrics_font_language_picker_open
            && self.settings_nav.lyrics_font_language_search_focused)
            || self
                .settings_overlay_surface
                .as_ref()
                .is_some_and(|s| s.text_field_focused())
    }

    pub(crate) fn settings_overlay_paste(&mut self, txt: &str) -> bool {
        let mut surface = self
            .settings_overlay_surface
            .take()
            .unwrap_or_else(|| Box::new(SettingsSurface::default()));
        surface.paste(self, txt);
        self.settings_overlay_surface = Some(surface);
        true
    }

    pub(crate) fn settings_overlay_focus_search(&mut self) -> bool {
        let mut surface = self
            .settings_overlay_surface
            .take()
            .unwrap_or_else(|| Box::new(SettingsSurface::default()));
        surface.focus_search(self);
        self.settings_overlay_surface = Some(surface);
        true
    }

    pub(crate) fn settings_overlay_is_interactive_at(&self, x: f32, y: f32) -> bool {
        let panel = self.settings_overlay_rect;
        if !panel.contains(x, y) {
            return false;
        }
        self.settings_overlay_surface
            .as_ref()
            .is_some_and(|s| s.interactive(x - panel.x, y - panel.y))
    }

    pub(crate) fn settings_overlay_is_animating(&self) -> bool {
        let target = if self.show_settings_overlay { 1.0 } else { 0.0 };
        if self.settings_overlay_open_t != target {
            return true;
        }
        self.show_settings_overlay
            && self
                .settings_overlay_surface
                .as_ref()
                .is_some_and(|s| s.animating)
    }
}

/// Window icon for moving Settings between the main overlay and a window of its own.
fn draw_settings_mode_icon(r: &mut D2DRenderer, rect: RectF, to_detached: bool, color: Color) {
    let x = rect.x + 8.0;
    let y = rect.y + 8.0;
    let win = RectF::new(x, y + 2.5, 12.5, 10.5);
    r.stroke_rounded_rect(win, 2.0, color, 1.35);
    if to_detached {
        r.draw_line(x + 7.0, y + 10.0, x + 14.0, y + 3.0, color, 1.35);
        r.draw_line(x + 10.0, y + 3.0, x + 14.0, y + 3.0, color, 1.35);
        r.draw_line(x + 14.0, y + 3.0, x + 14.0, y + 7.0, color, 1.35);
    } else {
        r.draw_line(x + 14.0, y + 3.0, x + 7.0, y + 10.0, color, 1.35);
        r.draw_line(x + 7.0, y + 10.0, x + 11.0, y + 10.0, color, 1.35);
        r.draw_line(x + 7.0, y + 10.0, x + 7.0, y + 6.0, color, 1.35);
    }
}

pub(crate) const SETTINGS_TITLEBAR_H: f32 = 52.0;
/// Height of a search result.
const RESULT_H: f32 = 56.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SettingsWindowCmd {
    Minimize,
    ToggleMaximize,
    Close,
    /// Move the in-window overlay into a standalone Settings window.
    Detach,
    /// Return a standalone Settings window into the main window's overlay.
    Attach,
}

/// The slider under the pointer: near its default the knob snaps to it, a double click sets it.
#[derive(Clone, Copy)]
struct SliderGrip {
    bar: RectF,
    default: f32,
    reset: bool,
}

impl SliderGrip {
    fn x(&self, x: f32) -> f32 {
        let at = self.bar.x + self.bar.w * self.default;
        if self.reset || (x - at).abs() <= 4.0 {
            at
        } else {
            x
        }
    }
}

/// Buttons that go on stepping their value while they are held.
fn is_stepper(action: &UiAction) -> bool {
    matches!(
        action,
        UiAction::SetAnimationSpeed(_)
            | UiAction::SetFrostedGlassOpacity(_)
            | UiAction::SetFrostedGlassResolution(_)
            | UiAction::SetLyricsFontScale(_)
            | UiAction::SetLyricsCustomFps(_)
            | UiAction::SetVizCustomFps(_)
            | UiAction::SetDesktopLyricsFontSize(_)
            | UiAction::PluginSetConfigNumber { .. }
    )
}

/// Below this width the list of sections and the page take turns, as in a narrow window of Apple's.
const ONE_COLUMN_BELOW: f32 = 600.;

/// A second-level page on its way over the page it belongs to, or back to the right.
struct PageSlide {
    /// `None` for a first-level page over the list of sections.
    page: Option<Detail>,
    /// Scroll position of the page that is leaving.
    left_scroll: f32,
    /// 0 with the lower page in view, 1 with the one that comes over it.
    at: f32,
    speed: f32,
}

impl PageSlide {
    /// Where the lower and the upper page are drawn in a column of width `w`.
    fn offsets(&self, w: f32, dpi: f32) -> (f32, f32) {
        let snap = |v: f32| (v * dpi).round() / dpi;
        (snap(w * -0.3 * self.at), snap(w * (1. - self.at)))
    }
}

/// Top of the page below the title.
fn page_top(detail: Option<Detail>) -> f32 {
    if detail == Some(Detail::Plugins) { 94. } else { 64. }
}

#[derive(Clone, Copy)]
enum Link {
    Search,
    Clear,
    Category(Section),
    Target(&'static Setting),
    WindowControl(SettingsWindowCmd),
}

#[derive(Default)]
pub(crate) struct SettingsSurface {
    query: String,
    query_edit: text_edit::FieldEdit,
    field_edit: text_edit::FieldEdit,
    proxy_editor: Option<(NetworkProxyTarget, String)>,
    plugin_focus: Option<PluginFocusedInput>,
    source_focus: bool,
    nas_focus: Option<u8>,
    token_focus: bool,
    focused: bool,
    scroll: f32,
    scroll_target: f32,
    scroll_vel: f32,
    last_frame_at: Option<Instant>,
    max_scroll: f32,
    pointer: (f32, f32),
    pressed: bool,
    drag: Option<ActiveDrag>,
    pub(in crate::app_ui) hits: Vec<HitRegion>,
    links: Vec<(RectF, Link)>,
    search_cache: Option<(String, i18n::AppLanguage, Vec<&'static Setting>)>,
    target: Option<&'static Setting>,
    highlight: Option<(&'static Setting, Instant)>,
    section_fade_since: Option<Instant>,
    slide: Option<PageSlide>,
    open_fade_since: Option<Instant>,
    pending_window_cmd: Option<SettingsWindowCmd>,
    last_lyrics_font_style: Option<d2d_renderer::LyricsFontStyle>,
    pub(crate) last_hover_interactive: bool,
    pub(crate) last_hover_link_idx: Option<usize>,
    pub(crate) last_hover_hit_idx: Option<usize>,
    pub(crate) surrogate: Option<u16>,
    pub(crate) animating: bool,
    /// Shown in a window of its own, which therefore asks its own questions.
    detached: bool,
    /// Drawn with room for one column only.
    one_column: bool,
    /// Whether that column shows the page, not the list of sections.
    page_open: bool,
    /// The overlay/window toggle is offered unless Settings was opened over the Lyrics page.
    mode_toggle_allowed: bool,
    prompt: Option<ConfirmPrompt>,
    prompt_open: bool,
    /// The control the keyboard is on; hidden again once the pointer is used.
    key_focus: Option<KeyFocus>,
    /// `key_focus` of the first-level page below a second-level page.
    parent_focus: Option<KeyFocus>,
    tab_steps: i32,
    enter_field: Option<UiAction>,
    last_press: Option<Instant>,
    /// The search result the arrow keys went to. Without one, Enter opens the first that can be.
    result: Option<usize>,
    reveal_result: bool,
    last_click: Option<(Instant, f32, f32)>,
    slider: Option<SliderGrip>,
    /// When a − or + button that is held down steps again, and whether it has done so.
    next_step: Option<(Instant, bool)>,
    scrollbar: PageScrollbarState,
    body_h: f32,
    hover: HoverState,
}

/// Hover animations of a window of its own, kept apart from those of the main window.
#[derive(Default)]
struct HoverState {
    alphas: HashMap<u64, f32>,
    visited: HashSet<u64>,
    bands: HashMap<u64, u8>,
    settling: bool,
}

impl HoverState {
    fn swap(&mut self, ui: &mut AppUi) {
        std::mem::swap(&mut self.alphas, &mut ui.hover_alphas);
        std::mem::swap(&mut self.visited, &mut ui.visited_hover_keys);
        std::mem::swap(&mut self.bands, &mut ui.hover_backdrop_bands);
        std::mem::swap(&mut self.settling, &mut ui.has_settling_hover);
    }
}

/// Dialogs that only the main window shows. They neither take the keys and clicks of a settings
/// window of its own, nor does Enter there answer them.
struct MainDialogs {
    playlist: Option<LocalPlaylistDialog>,
    transfer: Option<PlaylistTransferState>,
    artists: Option<ArtistPickerModal>,
    comments: bool,
    inbox: bool,
    new_netease_playlist: bool,
    qr_code: bool,
}

impl MainDialogs {
    fn set_aside(ui: &mut AppUi) -> Self {
        use std::mem::take;
        Self {
            playlist: ui.local_playlist_dialog.take(),
            transfer: ui.transfer_modal.take(),
            artists: ui.artist_picker_modal.take(),
            comments: take(&mut ui.comments_modal.open),
            inbox: take(&mut ui.ne_inbox.open),
            new_netease_playlist: take(&mut ui.ne_inbox.create_playlist_open),
            qr_code: take(&mut ui.qr_zoom_open),
        }
    }

    /// What the settings have opened meanwhile stays.
    fn put_back(self, ui: &mut AppUi) {
        ui.local_playlist_dialog = ui.local_playlist_dialog.take().or(self.playlist);
        let copying = ui.is_playlist_transfer_in_flight();
        ui.transfer_modal = ui.transfer_modal.take().or(self.transfer.map(|mut copy| {
            // Another source may have been chosen, which ends the copy.
            copy.running &= copying;
            copy
        }));
        ui.artist_picker_modal = ui.artist_picker_modal.take().or(self.artists);
        ui.comments_modal.open |= self.comments;
        ui.ne_inbox.open |= self.inbox;
        ui.ne_inbox.create_playlist_open |= self.new_netease_playlist;
        ui.qr_zoom_open |= self.qr_code && ui.has_active_account_qr();
    }
}

impl SettingsSurface {
    pub(crate) fn detached() -> Self {
        Self {
            detached: true,
            mode_toggle_allowed: true,
            ..Self::default()
        }
    }

    // Borrow the player's live model on the UI thread. Route, input and scroll belong
    // to this HWND only. The same typed actions still have a single settings writer.
    fn scoped<T>(&mut self, ui: &mut AppUi, run: impl FnOnce(&mut Self, &mut AppUi) -> T) -> T {
        use std::mem::{replace, swap};
        let lyrics_page_active = ui.is_lyrics_page_active_for_settings();
        self.mode_toggle_allowed = !lyrics_page_active;
        let route = replace(&mut ui.route, PageRoute::Settings);
        let previous_scroll = (ui.scroll_target_y, ui.scroll_vel_y);
        let main_search = std::mem::take(&mut ui.search_box_rect);
        let main_flags = (
            ui.show_lyrics_overlay,
            ui.minimal_mode,
            ui.search_focused,
            ui.narrow_sidebar_overlay_open,
            ui.show_more_popover,
            ui.show_queue_popover,
            ui.show_sidebar_footer_popover,
        );
        ui.show_lyrics_overlay = false;
        ui.minimal_mode = false;
        ui.search_focused = false;
        ui.narrow_sidebar_overlay_open = false;
        ui.show_more_popover = false;
        ui.show_queue_popover = false;
        ui.show_sidebar_footer_popover = false;
        ui.settings_window_view = true;
        swap(&mut self.proxy_editor, &mut ui.network_proxy_editor);
        swap(&mut self.plugin_focus, &mut ui.plugins_ui.focused_input);
        swap(&mut self.source_focus, &mut ui.custom_source_ui.url_focused);
        swap(&mut self.nas_focus, &mut ui.nas_editor.focused_field);
        swap(&mut self.token_focus, &mut ui.token_box_focused);
        swap(&mut self.field_edit, &mut ui.field_edit);
        swap(&mut self.hits, &mut ui.hit_regions);
        swap(&mut self.pointer, &mut ui.mouse_pos);
        swap(&mut self.pressed, &mut ui.mouse_down);
        swap(&mut self.drag, &mut ui.active_drag);
        swap(&mut self.scroll, &mut ui.scroll_y);
        swap(&mut self.max_scroll, &mut ui.max_scroll_y);
        if self.detached {
            swap(&mut self.prompt, &mut ui.confirm_prompt);
            swap(&mut self.prompt_open, &mut ui.close_prompt_open);
            self.hover.swap(ui);
        }
        let main_dialogs = self.detached.then(|| MainDialogs::set_aside(ui));
        ui.scroll_target_y = ui.scroll_y;
        ui.scroll_vel_y = 0.;
        let result = run(self, ui);
        if let Some(dialogs) = main_dialogs {
            dialogs.put_back(ui);
        }
        if self.detached {
            swap(&mut self.prompt, &mut ui.confirm_prompt);
            swap(&mut self.prompt_open, &mut ui.close_prompt_open);
            self.hover.swap(ui);
        }
        swap(&mut self.max_scroll, &mut ui.max_scroll_y);
        swap(&mut self.scroll, &mut ui.scroll_y);
        swap(&mut self.drag, &mut ui.active_drag);
        swap(&mut self.pressed, &mut ui.mouse_down);
        swap(&mut self.pointer, &mut ui.mouse_pos);
        swap(&mut self.proxy_editor, &mut ui.network_proxy_editor);
        swap(&mut self.plugin_focus, &mut ui.plugins_ui.focused_input);
        swap(&mut self.source_focus, &mut ui.custom_source_ui.url_focused);
        swap(&mut self.nas_focus, &mut ui.nas_editor.focused_field);
        swap(&mut self.token_focus, &mut ui.token_box_focused);
        swap(&mut self.field_edit, &mut ui.field_edit);
        swap(&mut self.hits, &mut ui.hit_regions);
        ui.settings_window_view = false;
        ui.search_box_rect = main_search;
        (ui.scroll_target_y, ui.scroll_vel_y) = previous_scroll;
        (
            ui.show_lyrics_overlay,
            ui.minimal_mode,
            ui.search_focused,
            ui.narrow_sidebar_overlay_open,
            ui.show_more_popover,
            ui.show_queue_popover,
            ui.show_sidebar_footer_popover,
        ) = main_flags;
        ui.route = route;
        result
    }

    pub(crate) fn trigger_open_transition(&mut self, reduce_motion: bool) {
        self.section_fade_since = None;
        self.slide = None;
        self.open_fade_since = (!reduce_motion).then(Instant::now);
    }

    pub(crate) fn open(&mut self, ui: &mut AppUi) {
        let detail = ui.pending_settings_detail.take();
        if let Some(section) = ui.pending_settings_section.take() {
            let target = std::mem::take(&mut ui.settings_scroll_to_local_nas)
                .then(|| index::SETTINGS.iter().find(|s| s.label == "网络位置"))
                .flatten();
            self.select(ui, section, detail, target);
            if target.is_some() {
                self.nas_focus = Some(0);
            }
        } else if ui.settings_nav.active_subpage.is_none() {
            self.select(ui, Section::General, None, None);
            // Nobody has asked for that page: with one column the list comes first.
            self.page_open = false;
        }
        if ui.wake_hwnd != 0 {
            ui.refresh_devices_and_prefs(false);
            ui.refresh_drm_health_async(false);
            ui.refresh_amp_compat_async(false);
            if ui.recent_playback_mismatches.is_empty() {
                ui.recent_playback_mismatches = am_agent::recent_playback_mismatches();
            }
            ui.request_cache_stats_refresh(false);
        }
    }
    fn clear_editor(&mut self, ui: &mut AppUi) {
        self.proxy_editor = None;
        ui.commit_plugin_input(self.plugin_focus.take());
        self.source_focus = false;
        self.nas_focus = None;
        self.token_focus = false;
    }
    pub(crate) fn reset_focus(ui: &mut AppUi) {
        let plugin_input = ui.plugins_ui.focused_input.take();
        ui.commit_plugin_input(plugin_input);
        ui.plugins_ui.active_slider_drag = None;
        ui.settings_nav.lyrics_font_language_search_focused = false;
        ui.network_proxy_editor = None;
        ui.token_box_focused = false;
        ui.nas_editor.focused_field = None;
        ui.custom_source_ui.url_focused = false;
        ui.show_output_device_popover = false;
        if ui.recording_global_hotkey.take().is_some() {
            AppUi::post_win_msg(ui.wake_hwnd, WM_APP_SYNC_GLOBAL_HOTKEYS);
        }
    }
    #[cfg(test)]
    pub(in crate::app_ui) fn select_section_for_test(&mut self, ui: &mut AppUi, section: Section) {
        self.select(ui, section, None, None);
    }
    #[cfg(test)]
    pub(in crate::app_ui) fn select_detail_for_test(&mut self, ui: &mut AppUi, page: Detail) {
        self.select(ui, page.parent(), Some(page), None);
    }
    fn select(
        &mut self,
        ui: &mut AppUi,
        section: Section,
        detail: Option<Detail>,
        target: Option<&'static Setting>,
    ) {
        let previous = (
            ui.settings_nav.active_subpage,
            ui.settings_nav.active_detail,
        );
        Self::reset_focus(ui);
        self.clear_editor(ui);
        ui.prepare_settings_page(section, detail);
        ui.settings_nav.open_subpage_instant(section);
        if let Some(page) = detail {
            ui.settings_nav.open_detail(page, 0.);
        }
        self.target = target;
        let from_list = self.one_column && !self.page_open;
        if from_list && self.query.trim().is_empty() {
            self.show_page(ui, true);
            ui.forget_settings_presses();
        } else if from_list || previous.0.is_some() && previous != (Some(section), detail) {
            self.fade_page(ui);
            ui.forget_settings_presses();
        }
        self.page_open = true;
        self.key_focus = self.key_focus.filter(|focus| *focus == KeyFocus::Sidebar);
        self.query.clear();
        self.focused = false;
        self.reset_scroll();
        self.highlight = None;
        self.links.clear();
        self.hits.clear();
    }
    fn fade_page(&mut self, ui: &AppUi) {
        self.slide = None;
        self.section_fade_since = (!ui.settings.reduce_motion).then(Instant::now);
    }
    /// Where there is one column: the page slides in over the list of sections, or away again.
    fn show_page(&mut self, ui: &AppUi, open: bool) {
        self.page_open = open;
        self.section_fade_since = None;
        let under_way = self.slide.take().filter(|slide| slide.page.is_none());
        let start = if open { 0. } else { 1. };
        let (at, speed) = under_way.map_or((start, 0.), |slide| (slide.at, slide.speed));
        self.slide = (!ui.settings.reduce_motion).then_some(PageSlide {
            page: None,
            left_scroll: 0.,
            at,
            speed,
        });
        self.animating = true;
    }
    /// Lets the page of `from` go: a second-level page slides over the one it belongs to and back.
    fn slide_page(&mut self, ui: &AppUi, from: (Option<Section>, Option<Detail>), left_scroll: f32) {
        let nav = &ui.settings_nav;
        let page = match (from.1, nav.active_detail) {
            (Some(page), None) | (None, Some(page)) if from.0 == nav.active_subpage => page,
            _ => return self.fade_page(ui),
        };
        self.section_fade_since = None;
        // Still on its way, it turns round where it is.
        let under_way = self.slide.take().filter(|slide| slide.page == Some(page));
        let start = if from.1.is_some() { 1. } else { 0. };
        let (at, speed) = under_way.map_or((start, 0.), |slide| (slide.at, slide.speed));
        let page = Some(page);
        self.slide =
            (!ui.settings.reduce_motion).then_some(PageSlide { page, left_scroll, at, speed });
    }
    fn reset_scroll(&mut self) {
        self.scroll = 0.;
        self.scroll_target = 0.;
        self.scroll_vel = 0.;
        self.result = None;
    }
    pub(crate) fn take_window_cmd(&mut self) -> Option<SettingsWindowCmd> {
        self.pending_window_cmd.take()
    }
    fn activate(&mut self, ui: &mut AppUi, link: Link) {
        match link {
            Link::Search | Link::Clear => {
                Self::reset_focus(ui);
                self.clear_editor(ui);
                self.focused = true;
                self.query_edit.note_click(self.pointer.0, self.pointer.1);
                if matches!(link, Link::Clear) {
                    self.query.clear();
                    self.reset_scroll();
                }
            }
            Link::Category(section) => self.select(ui, section, None, None),
            Link::Target(item) => self.select(ui, item.section, item.page, Some(item)),
            Link::WindowControl(cmd) => self.pending_window_cmd = Some(cmd),
        }
    }
    pub(crate) fn focus_search(&mut self, ui: &mut AppUi) {
        self.activate(ui, Link::Search);
        self.query_edit
            .select_all(TextFieldId::SettingsSearch, &self.query);
    }
    fn text_field_focused(&self) -> bool {
        self.focused
            || self.proxy_editor.is_some()
            || self.plugin_focus.is_some()
            || self.source_focus
            || self.nas_focus.is_some()
            || self.token_focus
    }

    pub(crate) fn typing(&self, ui: &AppUi) -> bool {
        self.text_field_focused() || ui.settings_nav.lyrics_font_language_search_focused
    }

    /// Editing keys for the focused field. Returns `(handled, text to copy)`.
    pub(crate) fn key_down(
        &mut self,
        ui: &mut AppUi,
        vk: u16,
        ctrl: bool,
        shift: bool,
    ) -> (bool, Option<String>) {
        if self.navigation_key(ui, vk, ctrl, shift) {
            return (true, None);
        }
        if !self.focused {
            return self.scoped(ui, |_, ui| {
                if ui.focused_text_field().is_some() {
                    ui.on_text_key_down(vk, ctrl, shift)
                } else {
                    (false, None)
                }
            });
        }
        let (out, edited) = self.query_edit.key_down(
            TextFieldId::SettingsSearch,
            &mut self.query,
            vk,
            ctrl,
            shift,
        );
        if edited {
            self.reset_scroll();
        }
        (out.handled, out.copied)
    }
    /// Bottom of the focused field's caret, in this surface's own coordinates.
    pub(crate) fn ime_caret_point(&self) -> Option<(f32, f32)> {
        if self.focused {
            return self.query_edit.caret_pos(TextFieldId::SettingsSearch);
        }
        let id = if let Some(input) = self.plugin_focus.as_ref() {
            input.text_field()
        } else if let Some((target, _)) = self.proxy_editor.as_ref() {
            TextFieldId::Proxy(*target)
        } else if self.source_focus {
            TextFieldId::CustomSourceUrl
        } else {
            TextFieldId::Nas(self.nas_focus?)
        };
        self.field_edit.caret_pos(id)
    }
    fn search_results(&mut self) -> &[&'static Setting] {
        let lang = i18n::active_language();
        let hit = self
            .search_cache
            .as_ref()
            .is_some_and(|(q, l, _)| *l == lang && q == &self.query);
        if !hit {
            let found = index::results(&self.query);
            self.search_cache = Some((self.query.clone(), lang, found));
        }
        self.search_cache
            .as_ref()
            .map(|(_, _, v)| v.as_slice())
            .unwrap_or(&[])
    }

    pub(crate) fn text(&mut self, ui: &mut AppUi, ch: char) {
        // Tab has already moved the focus when its key went down.
        if ch == '\t' && !self.prompt_open {
            return;
        }
        if matches!(ch, ' ' | '\r')
            && !self.prompt_open
            && !self.typing(ui)
            && self.press_focused(ui)
        {
            return;
        }
        if !self.focused || self.prompt_open {
            // Forward only to active inline Settings inputs/prompts so global `Space`/`L`
            // shortcuts never leak out of `token_focus` or an idle Settings window.
            let has_inline_target = self.prompt_open
                || ui.close_prompt_open
                || (ui.settings_nav.lyrics_font_language_picker_open
                    && ui.settings_nav.lyrics_font_language_search_focused)
                || self.plugin_focus.is_some()
                || self.proxy_editor.is_some()
                || self.source_focus
                || (ui.nas_editor.open && self.nas_focus.is_some());
            if has_inline_target {
                self.scoped(ui, |_, ui| ui.on_char_input(ch));
            }
            return;
        }
        match ch {
            '\r' => {
                if !self.query.trim().is_empty() {
                    let results = self.search_results().to_vec();
                    let chosen = results.get(self.chosen_result(ui, &results));
                    if let Some(item) = chosen.filter(|item| item.unavailable(ui).is_none()) {
                        self.activate(ui, Link::Target(item));
                        return;
                    }
                }
            }
            c => {
                let id = TextFieldId::SettingsSearch;
                if self.query_edit.type_char(id, &mut self.query, c).is_none() {
                    return;
                }
            }
        }
        self.reset_scroll();
    }
    pub(crate) fn paste(&mut self, ui: &mut AppUi, text: &str) {
        if self.focused {
            self.query_edit
                .paste(TextFieldId::SettingsSearch, &mut self.query, text);
            self.reset_scroll();
        } else {
            self.scoped(ui, |_, ui| ui.on_paste_text(text));
        }
    }
    pub(crate) fn escape(&mut self, ui: &mut AppUi) -> bool {
        if std::mem::take(&mut self.prompt_open) {
            return true;
        }
        if self.plugin_focus.is_some() {
            return self.scoped(ui, |_, ui| ui.cancel_plugin_input());
        }
        if std::mem::take(&mut self.source_focus)
            | std::mem::take(&mut self.token_focus)
            | self.nas_focus.take().is_some()
        {
            return true;
        }
        if self.focused || !self.query.is_empty() {
            self.query.clear();
            self.focused = false;
            self.reset_scroll();
            return true;
        }
        if self.proxy_editor.take().is_some() {
            return true;
        }
        if ui.settings_nav.lyrics_font_language_picker_open {
            ui.settings_nav.close_language_picker();
            return true;
        }
        if ui.show_output_device_popover
            || ui.recording_global_hotkey.is_some()
            || ui.local_folder_modal.is_some()
            || ui.update_modal.is_some()
            || ui.whats_new_modal.is_some()
            || ui.listen_together.modal_open
        {
            return self.scoped(ui, |_, ui| ui.handle_escape_key());
        }
        if ui.settings_nav.active_detail.is_some() && (!self.one_column || self.page_open) {
            self.navigate(ui, UiAction::CloseSettingsDetail);
            return true;
        }
        if self.one_column && self.page_open {
            self.navigate(ui, UiAction::CloseSettingsDetail);
            return true;
        }
        false
    }
    /// Opens or leaves a second-level page. The scroll position comes with the action.
    fn navigate(&mut self, ui: &mut AppUi, action: UiAction) {
        let push = matches!(action, UiAction::OpenSettingsDetail(_));
        if !push && ui.settings_nav.active_detail.is_none() {
            // Back from a first-level page, which only one column offers.
            Self::reset_focus(ui);
            self.clear_editor(ui);
            self.key_focus = self.key_focus.map(|_| KeyFocus::Sidebar);
            self.highlight = None;
            ui.forget_settings_presses();
            return self.show_page(ui, false);
        }
        let from = (ui.settings_nav.active_subpage, ui.settings_nav.active_detail);
        let left_scroll = self.scroll;
        let focus = self.key_focus.take();
        if push {
            self.parent_focus = focus;
            self.key_focus = focus.map(|_| KeyFocus::Back);
        } else {
            self.key_focus = self.parent_focus.take().filter(|_| focus.is_some());
        }
        self.scoped(ui, |_, ui| ui.execute_action(action));
        self.clear_editor(ui);
        self.scroll_target = self.scroll;
        self.scroll_vel = 0.;
        self.highlight = None;
        self.slide_page(ui, from, left_scroll);
    }
    pub(crate) fn wheel(&mut self, ui: &mut AppUi, delta: f32) {
        if self.prompt_open {
            return;
        }
        if ui.show_output_device_popover
            || ui.local_folder_modal.is_some()
            || ui.whats_new_modal.is_some()
            || ui.listen_together.modal_open
        {
            self.scoped(ui, |_, ui| {
                ui.on_wheel(delta);
                ui.output_device_scroll_y = ui.output_device_scroll_target_y;
            });
        } else {
            // Over the player, `on_wheel` has seen the message already.
            if self.detached {
                ui.wheel.note(delta, Instant::now());
            }
            let step = ui.wheel.travel(delta, 560., 108. / 84.);
            self.scroll_target = (self.scroll_target - step).clamp(0., self.max_scroll);
            if ui.settings.reduce_motion {
                self.scroll = self.scroll_target;
                self.scroll_vel = 0.;
            } else if !self.animating {
                self.last_frame_at = Some(Instant::now());
            }
        }
    }
    pub(crate) fn is_dragging(&self) -> bool {
        self.drag.is_some() || self.pressed
    }
    pub(crate) fn dismiss_prompt(&mut self) {
        self.prompt_open = false;
        self.prompt = None;
    }
    pub(crate) fn cancel_drag(&mut self, ui: &mut AppUi) {
        self.pressed = false;
        self.drag = None;
        self.slider = None;
        self.next_step = None;
        ui.plugins_ui.active_slider_drag = None;
        ui.settings_controls.press_at = None;
        ui.settings_controls.switch_drag = None;
    }
    pub(crate) fn hover_probe(&self, x: f32, y: f32) -> (bool, Option<usize>, Option<usize>) {
        let link_idx = self
            .links
            .iter()
            .enumerate()
            .rev()
            .find(|(_, (rect, _))| rect.contains(x, y))
            .map(|(i, _)| i);
        let hit_idx = self
            .hits
            .iter()
            .enumerate()
            .rev()
            .find(|(_, h)| h.rect.contains(x, y) && !matches!(h.action, UiAction::SwallowClick))
            .map(|(i, _)| i);
        (link_idx.is_some() || hit_idx.is_some(), link_idx, hit_idx)
    }

    pub(crate) fn interactive(&self, x: f32, y: f32) -> bool {
        self.links.iter().any(|(rect, _)| rect.contains(x, y))
            || self.hits.iter().any(|h| h.rect.contains(x, y))
    }
    pub(crate) fn is_text_field_at(&self, x: f32, y: f32) -> bool {
        if let Some((_, link)) = self.links.iter().rev().find(|(rect, _)| rect.contains(x, y)) {
            return matches!(link, Link::Search);
        }
        self.hits
            .iter()
            .rev()
            .find(|h| h.rect.contains(x, y))
            .is_some_and(|h| lifecycle::is_text_field_action(&h.action))
    }
    pub(crate) fn motion(&mut self, ui: &mut AppUi, x: f32, y: f32) {
        self.pointer = (x, y);
        if let Some(knob) = ui.settings_controls.switch_drag.as_mut().filter(|_| self.pressed) {
            let dx = x - knob.press_x;
            knob.moved |= dx.abs() > 3.0;
            let start = if knob.on { 1.0 } else { 0.0 };
            knob.pos = (start + dx / settings_widgets::SWITCH_TRAVEL).clamp(0.0, 1.0);
        }
        if self.drag.is_some() {
            let is_sb = matches!(self.drag, Some(ActiveDrag::PageScrollbar { .. }));
            let x = self.slider.map_or(x, |grip| grip.x(x));
            self.scoped(ui, |_, ui| ui.apply_drag_at_xy(x, y, false));
            if is_sb {
                self.scroll_target = self.scroll;
                self.scroll_vel = 0.;
            }
        }
    }
    /// Keeps an address that was typed when its field is left, as Enter does.
    fn commit_proxy(&mut self, ui: &mut AppUi) {
        let Some((target, typed)) = &self.proxy_editor else {
            return;
        };
        let target = *target;
        let saved = match target {
            NetworkProxyTarget::Playback => &ui.settings.playback_proxy_url,
            NetworkProxyTarget::Updates => &ui.settings.update_proxy_url,
        };
        if typed.trim() != saved {
            self.scoped(ui, |_, ui| ui.execute_action(UiAction::SaveNetworkProxyUrl(target)));
        }
    }
    pub(crate) fn down(&mut self, ui: &mut AppUi, x: f32, y: f32) {
        self.pointer = (x, y);
        self.pressed = true;
        self.key_focus = None;
        self.slider = None;
        ui.settings_controls.press_at = Some((x, y));
        ui.settings_controls.switch_drag = None;
        let double = self
            .last_click
            .replace((Instant::now(), x, y))
            .is_some_and(|(at, px, py)| {
                at.elapsed().as_millis() < 400 && (px - x).abs() < 5.0 && (py - y).abs() < 5.0
            });
        let editing = self.proxy_editor.as_ref().map(|(target, _)| *target);
        let in_editor = self.hits.iter().any(|h| {
            matches!(h.action, UiAction::FocusNetworkProxyUrl(target) if Some(target) == editing)
                && h.rect.contains(x, y)
        });
        if !in_editor {
            self.commit_proxy(ui);
        }
        if self.links.iter().any(|(r, _)| r.contains(x, y)) {
            return;
        }
        self.focused = false;
        self.scoped(ui, |_, ui| ui.on_mouse_down(x, y));
        if matches!(self.drag, Some(ActiveDrag::PageScrollbar { .. })) {
            self.scroll_target = self.scroll;
            self.scroll_vel = 0.;
        }
        let hit = self.hits.iter().rev().find(|hit| hit.rect.contains(x, y));
        self.next_step = hit
            .filter(|hit| is_stepper(&hit.action))
            .map(|_| (Instant::now() + std::time::Duration::from_millis(420), false));
        let control = ui.settings_controls.drawn.iter().copied().find(|c| match c {
            DrawnControl::Switch { track, .. } => track.inset(-4.0, -4.0).contains(x, y),
            DrawnControl::Slider { hit, .. } => hit.contains(x, y),
            DrawnControl::Segments { .. } => false,
        });
        match control {
            Some(DrawnControl::Switch { id, on, .. }) => {
                ui.settings_controls.switch_drag = Some(SwitchDrag {
                    id,
                    on,
                    press_x: x,
                    pos: if on { 1.0 } else { 0.0 },
                    moved: false,
                });
            }
            Some(DrawnControl::Slider { bar, default: Some(default), .. })
                if self.drag.is_some() =>
            {
                self.slider = Some(SliderGrip { bar, default, reset: double });
                self.motion(ui, x, y);
            }
            _ => {}
        }
    }
    pub(crate) fn up(&mut self, ui: &mut AppUi, x: f32, y: f32) {
        if !self.pressed {
            return;
        }
        self.pressed = false;
        self.pointer = (x, y);
        let press = ui.settings_controls.press_at.take();
        let knob = ui.settings_controls.switch_drag.take();
        let grip = self.slider.take();
        if let Some((_, true)) = self.next_step.take() {
            return;
        }
        if let Some(drag) = self.drag.take() {
            let is_sb = matches!(drag, ActiveDrag::PageScrollbar { .. });
            let x = grip.map_or(x, |grip| grip.x(x));
            self.scoped(ui, |_, ui| {
                ui.active_drag = Some(drag);
                ui.apply_drag_at_xy(x, y, true);
                ui.active_drag = None;
                ui.plugins_ui.active_slider_drag = None;
            });
            if is_sb {
                self.scroll_target = self.scroll;
                self.scroll_vel = 0.;
            }
            return;
        }
        // A press counts where it began: let go beside its control, it does nothing.
        let (mut x, mut y) = (x, y);
        if let Some(knob) = knob.filter(|knob| knob.moved) {
            let Some(from) = press.filter(|_| (knob.pos > 0.5) != knob.on) else {
                return;
            };
            (x, y) = from;
        }
        let (px, py) = press.unwrap_or((x, y));
        let same_segments = ui.settings_controls.drawn.iter().any(|c| match c {
            DrawnControl::Segments { rect, .. } => rect.contains(x, y) && rect.contains(px, py),
            _ => false,
        });
        let link_at = |x, y| self.links.iter().rposition(|(rect, _)| rect.contains(x, y));
        if let Some(i) = link_at(x, y) {
            if link_at(px, py) == Some(i) {
                self.activate(ui, self.links[i].1);
            }
            return;
        }
        let hit_at = |x, y| self.hits.iter().rposition(|hit| hit.rect.contains(x, y));
        match hit_at(x, y) {
            Some(i) if same_segments || hit_at(px, py) == Some(i) => {
                self.run_action(ui, self.hits[i].action.clone());
            }
            Some(_) => {}
            None => ui.show_output_device_popover = false,
        }
    }
    /// Steps a value again while its − or + button is held.
    fn repeat_step(&mut self, ui: &mut AppUi) {
        let Some((at, _)) = self.next_step.filter(|_| self.pressed) else {
            return;
        };
        self.animating = true;
        let now = Instant::now();
        if now < at {
            return;
        }
        self.next_step = Some((now + std::time::Duration::from_millis(75), true));
        let (x, y) = self.pointer;
        let (px, py) = ui.settings_controls.press_at.unwrap_or((x, y));
        let held = |hit: &&HitRegion| hit.rect.contains(x, y) && hit.rect.contains(px, py);
        let action = self.hits.iter().rev().find(held).map(|hit| hit.action.clone());
        if let Some(action) = action.filter(is_stepper) {
            self.run_action(ui, action);
        }
    }
    fn run_action(&mut self, ui: &mut AppUi, action: UiAction) {
        match action {
            UiAction::SettingsJumpSection(section) | UiAction::OpenSettingsSubpage(section) => {
                self.select(ui, section, None, None)
            }
            action @ (UiAction::OpenSettingsDetail(_) | UiAction::CloseSettingsDetail) => {
                self.navigate(ui, action)
            }
            action @ (UiAction::SetPlaybackBackend(_)
            | UiAction::SelectPluginBackend(_)
            | UiAction::RefreshCurrentView) => ui.execute_action(action),
            // Pages open in the main window, so the settings make room for it.
            action @ UiAction::Navigate(_) => {
                Self::reset_focus(ui);
                self.clear_editor(ui);
                ui.show_lyrics_overlay = false;
                ui.close_settings_overlay();
                ui.execute_action(action);
                if self.detached {
                    AppUi::post_win_msg(ui.wake_hwnd, WM_APP_TRAY_RESTORE_WINDOW);
                }
            }
            action => self.scoped(ui, |_, ui| ui.execute_action(action)),
        }
    }

    #[cfg(test)]
    pub(crate) fn draw(&mut self, ui: &mut AppUi, r: &mut D2DRenderer) {
        self.draw_ex(ui, r, false);
    }
    pub(crate) fn draw_ex(&mut self, ui: &mut AppUi, r: &mut D2DRenderer, maximized: bool) {
        let now = Instant::now();
        let dt = self
            .last_frame_at
            .map(|prev| now.duration_since(prev).as_secs_f32())
            .unwrap_or(1.0 / 60.0)
            .clamp(0.001, 0.05);
        self.last_frame_at = Some(now);
        self.scoped(ui, |surface, ui| surface.render(ui, r, maximized, dt));
        self.enter_focused_field(ui);
        self.repeat_step(ui);
    }

    pub(crate) fn draw_embedded(
        &mut self,
        ui: &mut AppUi,
        r: &mut D2DRenderer,
        w: f32,
        h: f32,
        dt: f32,
    ) {
        self.last_frame_at = Some(Instant::now());
        self.scoped(ui, |surface, ui| {
            surface.render_contents(ui, r, w, h, true, false, 0.0, dt);
        });
        self.enter_focused_field(ui);
        self.repeat_step(ui);
    }

    fn render(&mut self, ui: &mut AppUi, r: &mut D2DRenderer, maximized: bool, dt: f32) {
        let w = r.logical_width();
        let h = r.logical_height();
        let frame = RectF::new(0., 0., w, h);
        let bg = Theme::settings_canvas_bg().with_alpha(1.);
        let (open_alpha, open_dy) = if !ui.settings.reduce_motion {
            if let Some(since) = self.open_fade_since {
                let raw = (since.elapsed().as_secs_f32() * clamp_animation_speed(ui.settings.animation_speed) / 0.18).clamp(0.0, 1.0);
                if raw >= 1.0 {
                    self.open_fade_since = None;
                    (1.0f32, 0.0f32)
                } else {
                    let eased = pace::settle(raw);
                    let dpi = r.dpi_scale.max(1.0);
                    let dy = (((1.0 - eased) * 6.0) * dpi).round() / dpi;
                    (0.08 + 0.92 * eased, dy)
                }
            } else {
                (1.0, 0.0)
            }
        } else {
            self.open_fade_since = None;
            (1.0, 0.0)
        };
        let use_premul_fade = r.premultiplied_swapchain && open_alpha < 0.995;
        if use_premul_fade {
            r.begin_draw(Color::rgba(0, 0, 0, 0.0));
        } else {
            r.begin_draw(bg);
        }
        let pushed_open_fade = use_premul_fade && r.push_opacity_layer(frame, open_alpha);
        if use_premul_fade {
            r.fill_rect(frame, bg);
        }
        self.render_contents(ui, r, w, h, false, maximized, open_dy, dt);
        if open_alpha < 0.995 {
            self.animating = true;
        }
        if pushed_open_fade {
            r.pop_layer();
        }
        let corner_r = if maximized {
            0.0
        } else {
            ui.settings.window_corner_radius.clamp(0.0, 28.0)
        };
        r.end_window_draw_and_present_alpha(corner_r, maximized, 0, open_alpha);
    }

    #[allow(clippy::too_many_arguments)]
    fn render_contents(
        &mut self,
        ui: &mut AppUi,
        r: &mut D2DRenderer,
        w: f32,
        h: f32,
        embedded_overlay: bool,
        maximized: bool,
        open_dy: f32,
        dt: f32,
    ) {
        let saved_frame_dt = ui.frame_dt;
        ui.frame_dt = dt;
        if ui.settings.reduce_motion {
            ui.scroll_y = self.scroll_target;
            self.scroll_vel = 0.;
        } else {
            let omega = ui.wheel.omega();
            if self.drag.is_none() {
                self.scroll_target =
                    rest_on_pixel(self.scroll_target, self.max_scroll, r.dpi_scale);
            }
            step_scroll(
                &mut ui.scroll_y,
                &mut self.scroll_vel,
                self.scroll_target,
                dt,
                omega,
            );
        }
        let one_column = w < ONE_COLUMN_BELOW;
        self.one_column = one_column;
        let sidebar = if one_column { 0. } else { (w * 0.24).clamp(184., 234.) };
        let width = (w - sidebar - if one_column { 32. } else { 48. }).min(700.);
        let x = sidebar + (w - sidebar - width) * 0.5;
        let light = Theme::is_light();
        r.set_light_mode(light);
        r.set_surface_style(ui.surface_style());
        r.set_frosted_glass_opacity(ui.settings.frosted_glass_opacity);
        r.set_frosted_glass_resolution(ui.settings.frosted_glass_resolution);
        r.set_glass_shadow_enabled(ui.settings.liquid_glass_shadow_enabled);
        r.set_glass_button_hover_enabled(ui.settings.liquid_glass_button_hover_enabled);

        if self.last_lyrics_font_style.as_ref() != Some(&ui.settings.lyrics_font_style) {
            let _ = r.set_lyrics_font_style(&ui.settings.lyrics_font_style);
            self.last_lyrics_font_style = Some(ui.settings.lyrics_font_style.clone());
        }
        let section = ui.settings_nav.active_subpage.unwrap_or(Section::General);
        let searching = !self.query.trim().is_empty();
        let detail = ui.settings_nav.active_detail.filter(|_| !searching);
        if !embedded_overlay && detail == Some(Detail::Plugins) {
            ui.plugins_ui.step_animations(dt, ui.settings.reduce_motion);
        }
        // The search field stands above the list, so searching leads back to it.
        if one_column && self.page_open && (self.focused || searching) {
            self.show_page(ui, false);
        }
        if !one_column && self.slide.as_ref().is_some_and(|slide| slide.page.is_none()) {
            self.slide = None;
        }
        if !one_column {
            // The page is in view, so it stays when the window gets narrow.
            self.page_open = true;
        }
        let on_list = one_column && !self.page_open;
        let top = if on_list && searching { 108. } else { page_top(detail) };
        let frame = RectF::new(0., 0., w, h);
        let body = RectF::new(sidebar, top, w - sidebar, h - top);
        let bg = Theme::settings_canvas_bg().with_alpha(1.);
        let ink = Theme::text_primary();
        let show_mode_toggle = self.mode_toggle_allowed;
        self.links.clear();
        self.body_h = body.h;
        ui.hit_regions.clear();
        ui.settings_controls.drawn.clear();
        self.animating = false;
        let old_settling = ui.has_settling_toggle;
        ui.has_settling_toggle = false;
        let saved_hover_state = (!embedded_overlay).then(|| {
            let prev_settling = std::mem::replace(&mut ui.has_settling_hover, false);
            let prev_visited = std::mem::take(&mut ui.visited_hover_keys);
            (prev_settling, prev_visited)
        });
        ui.settings_nav.subpage_trans_spring.snap(1.);
        #[cfg(test)]
        ui.seen_toggle_ids_this_frame.clear();
        if embedded_overlay {
            r.fill_rect(frame, bg);
        }
        let has_back = !on_list && (detail.is_some() || one_column);
        let (section_alpha, section_dy) = self.page_transition(ui, searching);
        self.step_slide(ui, dt, searching);
        let slide = self.slide.take();
        // Of the two pages the first-level one is below, the second-level one comes over it.
        let (under_dx, over_dx) =
            slide.as_ref().map_or((0., 0.), |slide| slide.offsets(body.w, r.dpi_scale));
        let over_list = slide.as_ref().is_some_and(|slide| slide.page.is_none());
        let page_dx = if detail.is_some() || over_list { over_dx } else { under_dx };
        let list_dx = if over_list { over_dx } else { 0. };
        if on_list || over_list {
            let pointer = ui.mouse_pos;
            if !on_list {
                ui.mouse_pos = (-9999., -9999.);
            }
            self.draw_section_list(ui, r, RectF::new(under_dx, 0., w, h), section, searching);
            ui.mouse_pos = pointer;
            if !on_list {
                self.links.clear();
            }
        }
        let list_links = std::mem::take(&mut self.links);
        if let Some(slide) = slide.as_ref().filter(|_| over_list) {
            Self::cover_for_slide(r, body, h, over_dx, slide.at, bg);
        }
        if let Some(slide) = slide.as_ref().filter(|_| detail.is_some() && !over_list) {
            let from = RectF::new(x + under_dx, 0., width, h);
            Self::draw_leaving_page(ui, r, slide, None, from, body);
            Self::cover_for_slide(r, body, h, over_dx, slide.at, bg);
        }
        r.push_clip(body);
        let pushed_section_fade = section_alpha < 0.995 && r.push_opacity_layer(body, section_alpha);
        let mut y = top + 6. + section_dy + open_dy - ui.scroll_y;
        let mut reveal = None;
        if searching {
            let matches = self.search_results().to_vec();
            if std::mem::take(&mut self.reveal_result) {
                let row = y + self.chosen_result(ui, &matches) as f32 * RESULT_H;
                if row < top + 8. {
                    reveal = Some(ui.scroll_y + row - top - 8.);
                } else if row + RESULT_H > h - 8. {
                    reveal = Some(ui.scroll_y + row + RESULT_H - h + 8.);
                }
            }
            y = self.draw_results(ui, r, RectF::new(x, y, width, h), top, &matches);
        } else if !on_list || over_list {
            ui.settings_locating = self.target.is_some() || self.tab_steps != 0;
            ui.settings_controls.page_offset = (page_dx, section_dy);
            y = ui.draw_settings_page(r, x + page_dx, y, width) + 6.;
            ui.settings_controls.page_offset = (0., 0.);
            ui.settings_locating = false;
            if on_list {
                ui.hit_regions.clear();
                ui.settings_controls.drawn.clear();
            }
        }
        ui.max_scroll_y = (y - section_dy - open_dy + 32. + ui.scroll_y - h).max(0.);
        let mut jumped = false;
        let reveal = reveal.or(self.step_focus(ui, has_back, body));
        let mut desired = reveal.unwrap_or(self.scroll_target);
        self.draw_page_focus(ui, r);
        if let Some(setting) = self.target.take() {
            let anchor = setting.anchor(&ui.hit_regions);
            if let Some(rect) = anchor {
                desired = ui.scroll_y + rect.center_y() - body.y - body.h * 0.4;
                self.highlight = Some((setting, Instant::now()));
                jumped = true;
            }
        }
        if let Some((setting, since)) = self.highlight.filter(|_| !searching) {
            let alpha = 1. - since.elapsed().as_secs_f32() / 1.8;
            if alpha <= 0. {
                self.highlight = None;
            } else if let Some(rect) = setting.anchor(&ui.hit_regions) {
                let half = (rect.h * 0.5).clamp(18., 25.);
                let row = if setting.page == Some(Detail::Hotkeys) && rect.w > 120. {
                    // The shortcuts stand in two columns.
                    rect
                } else {
                    RectF::new(x + 4., rect.center_y() - half, width - 8., half * 2.)
                };
                r.fill_rounded_rect(row, 12., Theme::accent().with_alpha(alpha * 0.10));
                r.stroke_rounded_rect_inset(row, 12., Theme::accent().with_alpha(alpha * 0.8), 1.4);
                self.animating = true;
            }
        }
        if pushed_section_fade {
            r.pop_layer();
        }
        r.pop_clip();
        if let Some(slide) = slide.as_ref().filter(|_| detail.is_none() && !over_list) {
            let from = RectF::new(x + over_dx, 0., width, h);
            Self::cover_for_slide(r, body, h, over_dx, slide.at, bg);
            Self::draw_leaving_page(ui, r, slide, slide.page, from, body);
        }
        self.links.retain_mut(|(rect, _)| {
            let end = rect.bottom();
            rect.y = rect.y.max(top);
            rect.h = end - rect.y;
            rect.h > 0.
        });
        self.links.extend(list_links);
        clip_hit_regions_below_topbar(&mut ui.hit_regions, top);
        // Rows fade out below the title instead of being cut.
        let under = (ui.scroll_y / 3.).round().clamp(0., 8.) / 8.;
        if under > 0. && (!on_list || over_list || searching) {
            r.fill_linear_gradient_rect(
                RectF::new(sidebar + list_dx, top, w - sidebar, 20.),
                0.,
                0.,
                top,
                0.,
                top + 20.,
                bg.with_alpha(under),
                bg.with_alpha(0.),
            );
        }
        fn clip_rect_below_top(rect: &mut RectF, top: f32) {
            if rect.w <= 0.0 || rect.h <= 0.0 {
                return;
            }
            let end = rect.bottom();
            if end <= top {
                *rect = RectF::default();
            } else if rect.y < top {
                rect.y = top;
                rect.h = end - top;
            }
        }
        clip_rect_below_top(&mut ui.plugins_ui.url_box_rect, top);
        ui.plugins_ui.field_input_rects.retain_mut(|(_, rect)| {
            clip_rect_below_top(rect, top);
            rect.w > 0.0 && rect.h > 0.0
        });
        clip_rect_below_top(&mut ui.custom_source_ui.url_box_rect, top);
        clip_rect_below_top(&mut ui.token_box_rect, top);
        for rect in &mut ui.nas_editor.field_rects {
            clip_rect_below_top(rect, top);
        }
        let controls_reserve = if embedded_overlay {
            if show_mode_toggle { 100. } else { 62. }
        } else if show_mode_toggle {
            172.
        } else {
            134.
        };
        let title_right = (w - controls_reserve).max(x + 120.).min(x + width - 4.);
        let title_right = title_right + list_dx;
        let header = RectF::new(x + list_dx, 0., width, 94.);
        // While a page slides the titles take turns, each moving a little the way of its page.
        let (mut shown, mut title_dx) = (section_alpha, 0.);
        if let Some(slide) = slide.as_ref().filter(|_| over_list) {
            // Gone before it comes below the buttons of the window.
            shown = smoothstep(0.35, 0.95, slide.at);
        }
        if let Some(slide) = slide.as_ref().filter(|_| !over_list) {
            let under = 1. - smoothstep(0., 0.55, slide.at);
            let over = smoothstep(0.35, 0.95, slide.at);
            let (under_x, over_x) = (slide.at * -24., (1. - slide.at) * 48.);
            let page = slide.page;
            let (left, left_shown, left_dx) = if detail.is_some() {
                (shown, title_dx) = (over, over_x);
                (None, under, under_x)
            } else {
                (shown, title_dx) = (under, under_x);
                (page, over, over_x)
            };
            let title = left.map_or_else(|| section.title_text(), Detail::title_text);
            let hits = ui.hit_regions.len();
            self.draw_page_title(ui, r, header, title_right, &title, left, left_shown, left_dx);
            ui.hit_regions.truncate(hits);
        }
        let title = match detail {
            _ if searching => i18n::translate_ui_text("搜索结果"),
            Some(page) => page.title_text(),
            None => section.title_text(),
        };
        if !on_list || over_list {
            self.draw_page_title(ui, r, header, title_right, &title, detail, shown, title_dx);
        }
        if on_list {
            ui.hit_regions.retain(|hit| hit.rect.y >= top);
        }
        self.slide = slide;
        let clamped_target = desired.clamp(0., ui.max_scroll_y);
        self.scroll_target = clamped_target;
        if ui.settings.reduce_motion {
            if (clamped_target - ui.scroll_y).abs() > 0.01 {
                ui.scroll_y = clamped_target;
                self.scroll_vel = 0.;
                self.animating = true;
            }
        } else {
            if ui.scroll_y > ui.max_scroll_y {
                ui.scroll_y = ui.max_scroll_y;
                if self.scroll_vel > 0. {
                    self.scroll_vel = 0.;
                }
                self.animating = true;
            }
            if jumped || (self.scroll_target - ui.scroll_y).abs() > 0.12 || self.scroll_vel.abs() > 0.8 {
                self.animating = true;
            }
        }
        self.draw_scrollbar(ui, r, body, dt);
        if !one_column {
            self.draw_section_list(ui, r, RectF::new(0., 0., sidebar, h), section, searching);
        }
        let (mx, my) = ui.mouse_pos;
        if !embedded_overlay
            && (ui.show_output_device_popover
                || ui.local_folder_modal.is_some()
                || ui.listen_together.modal_open
                || ui.update_modal.is_some()
                || ui.whats_new_modal.is_some()
                || ui.close_prompt_open)
        {
            self.links.clear();
            ui.hit_regions.clear();
            ui.settings_controls.drawn.clear();
            if ui.show_output_device_popover {
                ui.output_device_popover_anim_t = 1.0;
                ui.output_device_popover_open_spring.snap(1.);
                ui.draw_output_device_popover(r, frame);
            }
            if ui.local_folder_modal.is_some() {
                ui.local_folder_open_spring.snap(1.);
                ui.draw_local_folder_picker_modal(r, frame);
            }
            if ui.listen_together.modal_open {
                ui.lt_modal_open_spring.snap(1.);
                ui.draw_listen_together_modal(r, frame);
            }
            if ui.update_modal.is_some() {
                ui.update_modal_open_spring.snap(1.);
                ui.draw_update_available_modal(r, frame);
            }
            if ui.whats_new_modal.is_some() {
                ui.whats_new_modal_open_spring.snap(1.);
                ui.draw_whats_new_modal(r, frame);
            }
            if ui.close_prompt_open {
                // The spring belongs to the main window, which may show a question of its own.
                let main = ui.close_prompt_open_spring.clone();
                ui.close_prompt_open_spring.snap(1.);
                ui.draw_close_prompt_modal(r, frame);
                ui.close_prompt_open_spring = main;
            }
        }
        if !embedded_overlay {
            if let Some((msg, err, time)) = &ui.banner_text {
                if time.elapsed().as_millis() < ui.banner_duration_ms as u128 {
                    let bar_w = (w - 140. - x).min(width).max(160.);
                    let bar = RectF::new(x, 7., bar_w, 44.);
                    r.fill_rounded_rect(bar, 14., Theme::card_surface().with_alpha(1.));
                    r.draw_text(
                        msg,
                        bar.inset(12., 0.),
                        13.,
                        500,
                        if *err { Theme::accent() } else { ink },
                        TextAlign::Center,
                        true,
                        true,
                    );
                }
            }
        }
        // Custom frameless controls: Close and window-mode toggle in the floating overlay;
        // window-mode toggle, Min, Max and Close in the standalone window.
        let ctrl_size = 32.;
        let ctrl_gap = 6.;
        let ctrl_y = 10.;
        let close_x = w - 14. - ctrl_size;
        enum ControlGlyph {
            Sf(SfIcon),
            /// `true` when clicking moves the overlay into a separate window.
            WindowMode(bool),
        }
        let mut win_controls: Vec<(f32, ControlGlyph, SettingsWindowCmd, bool)> =
            Vec::with_capacity(4);
        let mut cx = close_x;
        win_controls.push((
            cx,
            ControlGlyph::Sf(SfIcon::WinClose),
            SettingsWindowCmd::Close,
            true,
        ));
        if !embedded_overlay {
            cx -= ctrl_gap + ctrl_size;
            win_controls.push((
                cx,
                ControlGlyph::Sf(if maximized {
                    SfIcon::WinRestore
                } else {
                    SfIcon::WinMaximize
                }),
                SettingsWindowCmd::ToggleMaximize,
                false,
            ));
            cx -= ctrl_gap + ctrl_size;
            win_controls.push((
                cx,
                ControlGlyph::Sf(SfIcon::WinMinimize),
                SettingsWindowCmd::Minimize,
                false,
            ));
            if show_mode_toggle {
                cx -= ctrl_gap + ctrl_size;
                win_controls.push((
                    cx,
                    ControlGlyph::WindowMode(false),
                    SettingsWindowCmd::Attach,
                    false,
                ));
            }
        } else if show_mode_toggle {
            cx -= ctrl_gap + ctrl_size;
            win_controls.push((
                cx,
                ControlGlyph::WindowMode(true),
                SettingsWindowCmd::Detach,
                false,
            ));
        }
        for (cx, glyph, cmd, is_close) in &win_controls {
            let rect = RectF::new(*cx, ctrl_y, ctrl_size, ctrl_size);
            let hovered = rect.contains(mx, my);
            if hovered {
                let fill = if *is_close {
                    Color::rgba(232, 17, 35, if ui.mouse_down { 0.96 } else { 0.86 })
                } else {
                    Theme::ink(if ui.mouse_down { 0.16 } else { 0.09 })
                };
                r.fill_rounded_rect(rect, ctrl_size * 0.5, fill);
            }
            let icon_col = if *is_close && hovered {
                Color::rgb(255, 255, 255)
            } else {
                ink.with_alpha(if hovered { 0.96 } else { 0.72 })
            };
            match *glyph {
                ControlGlyph::Sf(icon) => r.draw_icon(icon, rect.inset(9.5, 9.5), icon_col),
                ControlGlyph::WindowMode(to_detached) => {
                    draw_settings_mode_icon(r, rect, to_detached, icon_col);
                }
            }
            self.links.push((rect, Link::WindowControl(*cmd)));
        }
        let scrubbing = matches!(ui.active_drag, Some(ActiveDrag::PageScrollbar { .. }));
        if !embedded_overlay {
            ui.decay_unvisited_hover_alphas(dt);
        }
        self.animating |= ui.has_settling_toggle
            || ui.has_settling_hover
            || self.scrollbar.is_animating(scrubbing)
            || (!embedded_overlay && r.has_active_glass_motion())
            || (detail == Some(Detail::Plugins) && ui.plugins_ui.has_settling_anims())
            || ui.art_fading_until.is_some_and(|t| t > Instant::now());
        if let Some((prev_settling, prev_visited)) = saved_hover_state {
            ui.has_settling_hover = prev_settling;
            ui.visited_hover_keys = prev_visited;
        }
        ui.has_settling_toggle = old_settling;
        ui.frame_dt = saved_frame_dt;
    }
    /// The search field and the sections: the sidebar, or a page of its own with one column.
    fn draw_section_list(
        &mut self,
        ui: &mut AppUi,
        r: &mut D2DRenderer,
        area: RectF,
        section: Section,
        searching: bool,
    ) {
        let (x, sidebar, h) = (area.x, area.w, area.h);
        let (light, ink, muted) = (Theme::is_light(), Theme::text_primary(), Theme::text_secondary());
        let alone = self.one_column;
        if !alone {
            r.fill_rect(area, Theme::sidebar_opaque().with_alpha(1.));
            r.draw_line(sidebar, 0., sidebar, h, Theme::ink(0.10), 1.);
        }
        r.draw_text(
            "设置",
            RectF::new(x + 20., 9., sidebar - 36., 46.),
            if alone { 23. } else { 21. },
            700,
            ink,
            TextAlign::Left,
            true,
            false,
        );
        let edge = if alone { 16. } else { 12. };
        let search = RectF::new(x + edge, 61., sidebar - edge * 2., 35.);
        let (mx, my) = ui.mouse_pos;
        let search_hov = search.contains(mx, my) || self.focused;
        let search_fill = if light {
            Color::rgba(15, 23, 42, if search_hov { 0.08 } else { 0.055 })
        } else {
            Color::rgba(255, 255, 255, if search_hov { 0.11 } else { 0.075 })
        };
        r.fill_rounded_rect(search, 13., search_fill);
        if self.focused {
            r.stroke_rounded_rect_inset(search, 13., Theme::accent(), 1.5);
        }
        r.draw_icon(SfIcon::Search, RectF::new(search.x + 10.5, 71., 15., 15.), muted);
        let text_r = RectF::new(search.x + 33., 61., search.w - 61., 35.);
        if self.focused {
            self.query_edit.draw(
                r,
                TextFieldId::SettingsSearch,
                &self.query,
                text_r,
                FieldTextStyle {
                    size: 13.,
                    weight: 400,
                    color: ink,
                    accent: Theme::accent(),
                    mono: false,
                },
            );
        } else {
            let label = if self.query.is_empty() {
                i18n::translate_ui_text("搜索设置").into_owned()
            } else {
                self.query.clone()
            };
            r.draw_text_raw(
                &label,
                text_r,
                13.,
                400,
                if self.query.is_empty() { muted } else { ink },
                TextAlign::Left,
                true,
                false,
            );
        }
        self.links.push((search, Link::Search));
        if !self.query.is_empty() {
            let clear = RectF::new(search.right() - 29., 64., 28., 28.);
            r.draw_icon(SfIcon::WinClose, clear.inset(8., 8.), muted);
            self.links.push((clear, Link::Clear));
        }
        if alone {
            if !searching {
                self.draw_section_rows(ui, r, RectF::new(search.x, 112., search.w, h - 128.), section);
            }
            return;
        }
        let pitch = ((h - 127.) / Section::COUNT as f32).clamp(32., 46.);
        for (i, category) in Section::ALL.into_iter().enumerate() {
            let rect = RectF::new(10., 114. + i as f32 * pitch, sidebar - 20., pitch - 4.);
            let selected = category == section && !searching;
            let over = !selected && rect.contains(mx, my);
            let lit = ui.eval_hover_alpha(fnv1a_hover_key("settings_sidebar", category.full_title()), over);
            let fill = if selected { Theme::accent_soft() } else { Theme::row_hover() };
            let fill = fill.with_alpha(fill.a * if selected { 1. } else { lit });
            let fill = if over && ui.mouse_down { fill.with_alpha(fill.a * 1.7) } else { fill };
            r.fill_rounded_rect(rect, 10., fill);
            if self.key_focus == Some(KeyFocus::Sidebar) && category == section {
                draw_focus_ring(r, rect, 10.);
            }
            let icon = RectF::new(21., rect.center_y() - 9., 18., 18.);
            r.draw_icon(
                category.icon(),
                icon,
                if selected { Theme::accent() } else { muted },
            );
            let title = category.title_text();
            let size = AppUi::fitting_size(r, &title, 13.5, 600, sidebar - 63., 11.);
            r.draw_text_raw(
                &title,
                RectF::new(49., rect.y, sidebar - 63., rect.h),
                size,
                if selected { 600 } else { 400 },
                ink,
                TextAlign::Left,
                true,
                false,
            );
            self.links.push((rect, Link::Category(category)));
        }
    }
    /// The sections as rows of one card that each lead to a page.
    fn draw_section_rows(
        &mut self,
        ui: &mut AppUi,
        r: &mut D2DRenderer,
        area: RectF,
        section: Section,
    ) {
        let pitch = (area.h / Section::COUNT as f32).clamp(32., 48.);
        let card = RectF::new(area.x, area.y, area.w, pitch * Section::COUNT as f32);
        AppUi::draw_ipad_card_box(r, card, false);
        for (i, category) in Section::ALL.into_iter().enumerate() {
            let row = RectF::new(card.x, card.y + i as f32 * pitch, card.w, pitch);
            let hover = ui.draw_settings_row_highlight(r, row);
            let mid = row.center_y();
            if i > 0 {
                r.draw_line(row.x + 50., row.y, row.right() - 1.5, row.y, Theme::ink(0.085), 1.);
            }
            if self.key_focus == Some(KeyFocus::Sidebar) && category == section {
                draw_focus_ring(r, row.inset(4., 4.), 12.);
            }
            let icon = RectF::new(row.x + 18., mid - 9., 18., 18.);
            r.draw_icon(category.icon(), icon, Theme::accent());
            r.draw_text_raw(
                &category.title_text(),
                RectF::new(row.x + 50., row.y, row.w - 90., row.h),
                14.5,
                400,
                Theme::text_primary(),
                TextAlign::Left,
                true,
                false,
            );
            let chevron = RectF::new(row.right() - 28., mid - 6.5, 13., 13.);
            r.draw_icon(SfIcon::ChevronRight, chevron, Theme::ink(0.34 + 0.31 * hover));
            self.links.push((row, Link::Category(category)));
        }
    }
    /// Opacity and offset of the page while it takes the place of another section.
    fn page_transition(&mut self, ui: &AppUi, searching: bool) -> (f32, f32) {
        let Some(since) = self.section_fade_since.filter(|_| !searching && !ui.settings.reduce_motion)
        else {
            self.section_fade_since = None;
            return (1., 0.);
        };
        let speed = clamp_animation_speed(ui.settings.animation_speed);
        let raw = since.elapsed().as_secs_f32() * speed / 0.16;
        if raw >= 1. {
            self.section_fade_since = None;
            return (1., 0.);
        }
        self.animating = true;
        let left = 1. - pace::settle(raw);
        (1. - 0.68 * left, left * 8.)
    }
    /// Moves a page that slides on, and forgets it once it has arrived.
    fn step_slide(&mut self, ui: &AppUi, dt: f32, searching: bool) {
        let Some(slide) = self.slide.as_mut() else { return };
        let over = match slide.page {
            Some(_) => ui.settings_nav.active_detail.is_some(),
            None => self.page_open,
        };
        let to = if over { 1. } else { 0. };
        let dt = dt * clamp_animation_speed(ui.settings.animation_speed);
        let moves = !searching
            && !ui.settings.reduce_motion
            && pace::glide(&mut slide.at, &mut slide.speed, to, dt, pace::PANEL, 0.0008);
        if moves {
            self.animating = true;
        } else {
            self.slide = None;
        }
    }
    /// Draws the page that goes away. Nothing on it can be used any more.
    fn draw_leaving_page(
        ui: &mut AppUi,
        r: &mut D2DRenderer,
        slide: &PageSlide,
        detail: Option<Detail>,
        at: RectF,
        body: RectF,
    ) {
        use std::mem::{replace, take};
        let top = page_top(detail);
        let detail = replace(&mut ui.settings_nav.active_detail, detail);
        let scroll = replace(&mut ui.scroll_y, slide.left_scroll);
        let pointer = replace(&mut ui.mouse_pos, (-9999., -9999.));
        let hits = take(&mut ui.hit_regions);
        let drawn = take(&mut ui.settings_controls.drawn);
        let fields = (ui.token_box_rect, ui.nas_editor.field_rects, ui.output_device_popover_anchor);
        ui.settings_controls.page_offset = (at.x - body.x - (body.w - at.w) * 0.5, 0.);
        r.push_clip(RectF::new(body.x, top, body.w, at.h - top));
        ui.draw_settings_page(r, at.x, top + 6. - slide.left_scroll, at.w);
        r.pop_clip();
        ui.settings_controls.page_offset = (0., 0.);
        (ui.token_box_rect, ui.nas_editor.field_rects, ui.output_device_popover_anchor) = fields;
        ui.settings_controls.drawn = drawn;
        ui.hit_regions = hits;
        ui.mouse_pos = pointer;
        ui.scroll_y = scroll;
        ui.settings_nav.active_detail = detail;
    }
    /// The background of a second-level page over the page below it, which gets a little darker.
    fn cover_for_slide(r: &mut D2DRenderer, body: RectF, h: f32, dx: f32, at: f32, bg: Color) {
        let light = Theme::is_light();
        let edge = body.x + dx;
        let shade = |a: f32| Color::rgba(0, 0, 0, a);
        r.push_clip(RectF::new(body.x, 0., body.w, h));
        r.fill_rect(
            RectF::new(body.x, 0., dx, h),
            shade(if light { 0.06 } else { 0.24 } * at),
        );
        r.fill_linear_gradient_rect(
            RectF::new(edge - 14., 0., 14., h),
            0.,
            edge - 14.,
            0.,
            edge,
            0.,
            shade(0.),
            shade(if light { 0.07 } else { 0.26 }),
        );
        r.fill_rect(RectF::new(edge, 0., body.right() - edge, h), bg);
        r.pop_clip();
    }
    /// Title of a page, with the way back in front of it on a second-level page.
    #[allow(clippy::too_many_arguments)]
    fn draw_page_title(
        &self,
        ui: &mut AppUi,
        r: &mut D2DRenderer,
        area: RectF,
        right: f32,
        title: &str,
        page: Option<Detail>,
        alpha: f32,
        dx: f32,
    ) {
        let x = area.x;
        let fades = alpha < 0.995;
        if alpha <= 0.004 || (fades && !r.push_opacity_layer(area.inset(-8., 0.), alpha)) {
            return;
        }
        let (mut title_x, mut size) = (x + 4., 23.);
        // With one column there is no room for the name of the page before.
        let back = match page {
            Some(_) if self.one_column => Some(i18n::translate_ui_text("返回")),
            Some(page) => Some(page.parent().title_text()),
            None => self.one_column.then(|| i18n::translate_ui_text("设置")),
        };
        if let Some(back) = back {
            let end = ui.draw_settings_back_pill(r, x, 32., &back, UiAction::CloseSettingsDetail);
            if self.key_focus == Some(KeyFocus::Back) {
                draw_focus_ring(r, RectF::new(x, 16., end - x, 32.), 16.);
            }
            // With a back control in front of it, a long title gets smaller before it is cut.
            title_x = end + 14.;
            size = AppUi::fitting_size(r, title, 23., 700, (right - title_x).max(80.) - 4., 16.);
        }
        r.draw_text_raw(
            title,
            RectF::new(title_x + dx, 8., (right - title_x).max(80.), 48.),
            size,
            700,
            Theme::text_primary(),
            TextAlign::Left,
            true,
            false,
        );
        if page == Some(Detail::Plugins) {
            let red = if Theme::is_light() {
                Color::rgb(180, 22, 40)
            } else {
                Color::rgb(255, 119, 126)
            };
            r.draw_text(
                "实验性功能，后续版本可能移除。",
                RectF::new(x + 4., 54., area.w - 8., 34.),
                13.5,
                600,
                red,
                TextAlign::Left,
                true,
                true,
            );
        }
        if fades {
            r.pop_layer();
        }
    }
    fn draw_scrollbar(&mut self, ui: &mut AppUi, r: &mut D2DRenderer, body: RectF, dt: f32) {
        let track = RectF::new(body.right() - 14., body.y, 14., body.h);
        let held = matches!(ui.active_drag, Some(ActiveDrag::PageScrollbar { .. }));
        let over = track.contains(ui.mouse_pos.0, ui.mouse_pos.1) && ui.active_drag.is_none();
        self.scrollbar.step(
            dt,
            ui.scroll_y,
            self.scroll_vel,
            ui.max_scroll_y,
            over,
            held,
            ui.settings.reduce_motion,
        );
        if ui.max_scroll_y <= 0. {
            return;
        }
        let inner = body.inset(0., 4.);
        let height = (inner.h * body.h / (body.h + ui.max_scroll_y)).max(34.);
        let width = self.scrollbar.thumb_width(held);
        let thumb = RectF::new(
            body.right() - 4. - width,
            inner.y + (inner.h - height) * ui.scroll_y / ui.max_scroll_y,
            width,
            height,
        );
        let ink = self.scrollbar.thumb_ink_alpha(held, false);
        r.fill_rounded_rect(thumb, width * 0.5, Theme::ink(ink));
        ui.hit_regions.push(HitRegion {
            rect: track,
            action: UiAction::ScrubPageScrollbar { track: RectF { y: inner.y, h: inner.h, ..track }, thumb },
        });
    }
    fn chosen_result(&self, ui: &AppUi, found: &[&'static Setting]) -> usize {
        let first = || found.iter().position(|item| item.unavailable(ui).is_none());
        self.result.or_else(first).unwrap_or(0).min(found.len().saturating_sub(1))
    }
    /// The settings found for a search as one card, or what to do when there are none.
    fn draw_results(
        &mut self,
        ui: &mut AppUi,
        r: &mut D2DRenderer,
        area: RectF,
        top: f32,
        found: &[&'static Setting],
    ) -> f32 {
        if found.is_empty() {
            let mid = area.center_x();
            r.draw_icon(
                SfIcon::Search,
                RectF::new(mid - 17., area.y + 56., 34., 34.),
                Theme::ink(0.26),
            );
            let typed = self.query.trim();
            r.draw_text(
                &format!("未找到与“{typed}”匹配的设置"),
                RectF::new(area.x, area.y + 106., area.w, 26.),
                17.,
                600,
                Theme::text_primary(),
                TextAlign::Center,
                true,
                false,
            );
            r.draw_text(
                "请检查拼写，或换个关键词。",
                RectF::new(area.x, area.y + 134., area.w, 22.),
                13.,
                400,
                Theme::text_secondary(),
                TextAlign::Center,
                true,
                false,
            );
            return area.y + 170.;
        }
        let chosen = self.focused.then(|| self.chosen_result(ui, found));
        let card = RectF::new(area.x, area.y, area.w, RESULT_H * found.len() as f32);
        AppUi::draw_ipad_card_box(r, card, false);
        for (i, setting) in found.iter().enumerate() {
            let row = RectF::new(area.x, area.y + i as f32 * RESULT_H, area.w, RESULT_H);
            if row.bottom() < top || row.y > area.h {
                continue;
            }
            if i > 0 {
                AppUi::draw_ipad_divider(r, row.x + 40., row.w - 40., row.y);
            }
            self.draw_result(ui, r, row, setting, chosen == Some(i));
        }
        card.bottom() + 8.
    }
    fn draw_result(
        &mut self,
        ui: &mut AppUi,
        r: &mut D2DRenderer,
        row: RectF,
        setting: &'static Setting,
        chosen: bool,
    ) {
        let unavailable = setting.unavailable(ui);
        if chosen {
            r.fill_rounded_rect(row.inset(4., 4.), 12., Theme::accent_soft());
        }
        if unavailable.is_none() {
            ui.draw_settings_row_highlight(r, row);
        }
        let light = Theme::is_light();
        let accent = setting.section.badge_accent(light);
        let dim = if unavailable.is_some() { 0.5 } else { 1. };
        let chip = RectF::new(row.x + 16., row.center_y() - 14., 28., 28.);
        r.fill_rounded_rect(chip, 8., accent.with_alpha(if light { 0.12 } else { 0.18 } * dim));
        r.draw_icon(setting.section.icon(), chip.inset(6.5, 6.5), accent.with_alpha(dim));
        let label = RectF::new(chip.right() + 14., row.y + 9., row.right() - chip.right() - 50., 20.);
        let ink = if unavailable.is_some() { Theme::text_secondary() } else { Theme::text_primary() };
        self.draw_result_label(r, label, &setting.label_text(), ink);
        let place = setting.place();
        r.draw_text_raw(
            &match &unavailable {
                Some(reason) => format!("{place} · {reason}"),
                None => place,
            },
            RectF::new(label.x, label.bottom() + 1., label.w, 18.),
            12.,
            400,
            Theme::text_secondary(),
            TextAlign::Left,
            true,
            false,
        );
        if unavailable.is_some() {
            return;
        }
        r.draw_icon(
            SfIcon::ChevronRight,
            RectF::new(row.right() - 28., row.center_y() - 6.5, 13., 13.),
            Theme::ink(0.34),
        );
        self.links.push((row, Link::Target(setting)));
    }
    /// The label of a result with the part that was typed in the accent colour.
    fn draw_result_label(&self, r: &mut D2DRenderer, rect: RectF, label: &str, ink: Color) {
        const SIZE: f32 = 14.5;
        let low = label.to_lowercase();
        let typed = self.query.trim().to_lowercase();
        // Only where lower case has the same length do positions in it hold for the label.
        let found = low.find(&typed).filter(|_| low.len() == label.len() && !typed.is_empty());
        let found = found.map(|at| (at, at + typed.len()));
        let found = found.filter(|&(a, b)| label.is_char_boundary(a) && label.is_char_boundary(b));
        let Some((a, b)) = found.filter(|_| {
            r.measure_single_line_text_width(label, SIZE, 500) < rect.w - 8.
        }) else {
            r.draw_text_raw(label, rect, SIZE, 400, ink, TextAlign::Left, true, false);
            return;
        };
        let mut x = rect.x;
        for (part, weight, color) in [
            (&label[..a], 400, ink),
            (&label[a..b], 600, Theme::accent_ink_over(Theme::bg_elevated(), Theme::accent_soft())),
            (&label[b..], 400, ink),
        ] {
            let w = r.measure_single_line_text_width(part, SIZE, weight);
            let at = RectF::new(x, rect.y, w + 4., rect.h);
            r.draw_text_raw(part, at, SIZE, weight, color, TextAlign::Left, true, false);
            x += w;
        }
    }
}

#[cfg(test)]
mod structure_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, WS_EX_TOOLWINDOW, WS_POPUP,
    };
    #[test]
    fn a_dialog_of_the_main_window_takes_no_key_of_the_settings_window() {
        let _sandbox = crate::paths::ScopedTestDataDir::temp_unique("settings-main-dialog");
        let mut ui = AppUi::new(0);
        ui.handle_local_playlist_action(LocalPlaylistAction::New(Vec::new()));
        ui.comments_modal.open = true;
        let mut s = SettingsSurface::detached();
        s.source_focus = true;
        s.text(&mut ui, 'a');
        s.paste(&mut ui, "b");
        assert_eq!(ui.custom_source_ui.url_input, "ab");
        s.text(&mut ui, '\r');
        assert!(ui.local_playlist_dialog.as_ref().is_some_and(|d| d.name().is_empty()));
        assert!(ui.comments_modal.open);
    }

    #[test]
    fn detached_settings_navigation_search_and_real_d2d() {
        let _sandbox = crate::paths::ScopedTestDataDir::temp_unique("settings-window");
        let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                windows::core::w!("STATIC"),
                windows::core::w!("Preferences proof"),
                WS_POPUP,
                0,
                0,
                980,
                720,
                None,
                None,
                None,
                None,
            )
        }
        .unwrap();
        let mut r = D2DRenderer::new(hwnd, 980, 720, 1.).unwrap();
        let mut ui = AppUi::new(0);
        let old_language = i18n::active_language();
        let light = Theme::is_light();
        Theme::set_light_mode(true);
        i18n::set_active_language(AppLanguage::ZhCn);
        ui.settings.reduce_motion = true;
        ui.route = PageRoute::LibSongs;
        ui.scroll_y = 230.;
        ui.show_lyrics_overlay = true;
        ui.search_query = "my song".into();
        let mut s = SettingsSurface::detached();
        s.open(&mut ui);
        let save = |r: &D2DRenderer, name: &str| {
            if let Some(dir) = std::env::var_os("AM_SETTINGS_PROOF") {
                std::fs::create_dir_all(&dir).unwrap();
                r.save_backbuffer_to_png(&PathBuf::from(dir).join(format!("{name}.png")))
                    .unwrap();
            }
        };
        assert_eq!(ui.settings_nav.active_subpage, Some(Section::General));
        s.draw(&mut ui, &mut r);
        save(&r, "general");
        s.select_detail_for_test(&mut ui, Detail::Proxy);
        s.draw(&mut ui, &mut r);
        let proxy = s
            .hits
            .iter()
            .find(|hit| {
                matches!(
                    hit.action,
                    UiAction::FocusNetworkProxyUrl(NetworkProxyTarget::Playback)
                )
            })
            .unwrap()
            .rect;
        s.down(&mut ui, proxy.center_x(), proxy.center_y());
        s.up(&mut ui, proxy.center_x(), proxy.center_y());
        s.paste(&mut ui, "https://127.0.0.1:7890");
        assert!(ui.network_proxy_editor.is_none());
        s.text(&mut ui, '\r');
        assert_eq!(ui.settings.playback_proxy_url, "https://127.0.0.1:7890");
        ui.banner_text = None;
        s.select_detail_for_test(&mut ui, Detail::Hotkeys);
        s.draw(&mut ui, &mut r);
        let row = s
            .hits
            .iter()
            .find(|h| matches!(h.action, UiAction::ToggleGlobalHotkeys))
            .unwrap()
            .rect;
        let previous = ui.settings.global_hotkeys_enabled;
        s.down(&mut ui, row.center_x(), row.center_y());
        s.up(&mut ui, row.center_x(), row.center_y());
        assert_ne!(ui.settings.global_hotkeys_enabled, previous);
        for section in Section::ALL {
            let rect = s
                .links
                .iter()
                .find(|(_, link)| matches!(link,Link::Category(c) if *c==section))
                .unwrap()
                .0;
            s.down(&mut ui, rect.center_x(), rect.center_y());
            s.up(&mut ui, rect.center_x(), rect.center_y());
            s.draw(&mut ui, &mut r);
            assert_eq!(ui.settings_nav.active_subpage, Some(section));
            assert!(!s.links.iter().any(|(_, link)| matches!(link, Link::Target(_))));
            assert_eq!(ui.route, PageRoute::LibSongs);
            assert_eq!(ui.scroll_y, 230.);
            assert!(ui.show_lyrics_overlay);
            if section == Section::Appearance {
                s.focus_search(&mut ui);
                s.paste(&mut ui, "性能策略");
                s.draw(&mut ui, &mut r);
                let row=s.links.iter().find(|(_,link)|matches!(link,Link::Target(item) if item.label=="性能策略")).unwrap().0;
                assert!(row.bottom() <= 720.);
                s.down(&mut ui, row.center_x(), row.center_y());
                s.up(&mut ui, row.center_x(), row.center_y());
                s.draw(&mut ui, &mut r);
                s.draw(&mut ui, &mut r);
                assert_eq!(ui.settings_nav.active_subpage, Some(Section::Advanced));
                assert!(s.hits.iter().any(|h| matches!(
                    h.action,
                    UiAction::SetPerfPolicyMode(_)
                ) && h.rect.y > 65.
                    && h.rect.bottom() < 720.));
                save(&r, "highlight");
            }
        }
        s.focus_search(&mut ui);
        s.paste(&mut ui, "字体");
        s.draw(&mut ui, &mut r);
        save(&r, "search");
        assert_eq!(ui.search_query, "my song");
        // Focusing again selects the old query, so the paste replaces it.
        s.focus_search(&mut ui);
        s.paste(&mut ui, "按语种设置字体");
        s.text(&mut ui, '\r');
        s.draw(&mut ui, &mut r);
        s.draw(&mut ui, &mut r);
        assert!(s
            .hits
            .iter()
            .any(
                |h| matches!(h.action, UiAction::ToggleLyricsLanguageFontPicker) && h.rect.y < 720.
            ));
        save(&r, "lyrics");
        // Smooth inertial scroll & custom frameless window controls verification
        ui.settings.reduce_motion = false;
        s.select_detail_for_test(&mut ui, Detail::DesktopLyrics);
        s.draw_ex(&mut ui, &mut r, false);
        assert!(s.max_scroll > 50., "desktop lyrics settings should be scrollable");
        s.wheel(&mut ui, -2.0);
        assert!(s.scroll_target > 100., "wheel must advance smooth scroll target");
        assert_eq!(s.scroll, 0., "smooth scroll must not teleport immediately on wheel");
        s.draw_ex(&mut ui, &mut r, false);
        assert!(s.scroll > 0. && s.scroll < s.scroll_target, "first frame must glide smoothly toward target");
        assert!(s.animating, "smooth scroll must keep surface animating until settled");
        for _ in 0..80 {
            s.last_frame_at = Some(Instant::now() - std::time::Duration::from_millis(16));
            s.draw_ex(&mut ui, &mut r, false);
        }
        assert!((s.scroll - s.scroll_target).abs() < 1.0, "smooth scroll must settle cleanly onto target");
        // Custom window close button hit test
        let close_rect = s
            .links
            .iter()
            .find(|(_, link)| matches!(link, Link::WindowControl(SettingsWindowCmd::Close)))
            .expect("custom frameless Close button must be rendered")
            .0;
        assert!(s.interactive(close_rect.center_x(), close_rect.center_y()));
        s.down(&mut ui, close_rect.center_x(), close_rect.center_y());
        s.up(&mut ui, close_rect.center_x(), close_rect.center_y());
        assert_eq!(s.take_window_cmd(), Some(SettingsWindowCmd::Close));
        ui.settings.reduce_motion = true;
        let mut reopened = SettingsSurface::default();
        reopened.open(&mut ui);
        assert_eq!(ui.settings_nav.active_subpage, Some(Section::Lyrics));
        r.resize(1302, 903, 1.75);
        Theme::set_light_mode(false);
        i18n::set_active_language(AppLanguage::En);
        reopened.select_detail_for_test(&mut ui, Detail::Plugins);
        reopened.draw(&mut ui, &mut r);
        save(&r, "plugins-en");
        reopened.select_section_for_test(&mut ui, Section::General);
        reopened.draw(&mut ui, &mut r);
        save(&r, "general-en");
        assert_eq!(r.total_d2d_end_draw_errors(), 0);
        Theme::set_light_mode(light);
        i18n::set_active_language(old_language);
        drop(ui);
        drop(r);
        unsafe {
            let _ = DestroyWindow(hwnd);
            if com {
                CoUninitialize();
            }
        }
    }

    #[test]
    fn in_a_narrow_window_the_sections_and_their_page_take_turns() {
        let _sandbox = crate::paths::ScopedTestDataDir::temp_unique("settings-one-column");
        let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                windows::core::w!("STATIC"),
                windows::core::w!("Settings one column proof"),
                WS_POPUP,
                0,
                0,
                980,
                720,
                None,
                None,
                None,
                None,
            )
        }
        .unwrap();
        let mut r = D2DRenderer::new(hwnd, 980, 720, 1.).unwrap();
        let mut ui = AppUi::new(0);
        ui.settings.reduce_motion = true;
        ui.settings.playback_backend = PlaybackBackend::Local;
        let mut s = SettingsSurface::default();
        s.open(&mut ui);
        let draw = |s: &mut SettingsSurface, ui: &mut AppUi, r: &mut D2DRenderer, w: f32| {
            r.begin_draw(Color::rgb(0, 0, 0));
            for _ in 0..2 {
                s.draw_embedded(ui, r, w, 690., 1.0 / 60.0);
            }
            r.end_draw_and_present(false);
        };
        let sections = |s: &SettingsSurface| {
            let row = |(rect, link): &(RectF, Link)| match link {
                Link::Category(section) => Some((*rect, *section)),
                _ => None,
            };
            s.links.iter().filter_map(row).collect::<Vec<_>>()
        };
        let back = |s: &SettingsSurface| {
            let back = |h: &&HitRegion| matches!(h.action, UiAction::CloseSettingsDetail);
            s.hits.iter().find(back).map(|h| h.rect)
        };
        let click = |s: &mut SettingsSurface, ui: &mut AppUi, at: RectF| {
            s.motion(ui, at.center_x(), at.center_y());
            s.down(ui, at.center_x(), at.center_y());
            s.up(ui, at.center_x(), at.center_y());
        };

        // The list alone, over the whole width.
        draw(&mut s, &mut ui, &mut r, 388.);
        let rows = sections(&s);
        assert_eq!(rows.len(), Section::COUNT);
        assert!(rows.iter().all(|(rect, _)| rect.w > 340. && rect.h >= 32.));
        assert!(s.hits.is_empty(), "nothing of a page that is out of sight can be pressed");
        // A section opens its page, whose way back leads to the list again.
        let lyrics = rows.iter().find(|(_, section)| *section == Section::Lyrics).unwrap().0;
        click(&mut s, &mut ui, lyrics);
        draw(&mut s, &mut ui, &mut r, 388.);
        assert_eq!(ui.settings_nav.active_subpage, Some(Section::Lyrics));
        assert!(sections(&s).is_empty());
        let to_list = back(&s).expect("a page has a way back");
        click(&mut s, &mut ui, to_list);
        draw(&mut s, &mut ui, &mut r, 388.);
        assert_eq!(sections(&s).len(), Section::COUNT);
        assert!(back(&s).is_none());
        assert!(!s.escape(&mut ui), "Esc on the list closes the settings");

        // The keyboard: Tab to the list, down, open, Esc.
        for _ in 0..2 {
            assert!(s.key_down(&mut ui, 0x09, false, false).0);
            draw(&mut s, &mut ui, &mut r, 388.);
        }
        assert_eq!(s.key_focus, Some(KeyFocus::Sidebar));
        assert!(s.key_down(&mut ui, 0x28, false, false).0);
        draw(&mut s, &mut ui, &mut r, 388.);
        assert_eq!(sections(&s).len(), Section::COUNT, "the arrows only move the ring");
        s.text(&mut ui, '\r');
        draw(&mut s, &mut ui, &mut r, 388.);
        assert_eq!(ui.settings_nav.active_subpage, Some(Section::Advanced));
        assert!(back(&s).is_some() && s.key_focus == Some(KeyFocus::Back));
        assert!(s.escape(&mut ui));
        draw(&mut s, &mut ui, &mut r, 388.);
        assert_eq!(sections(&s).len(), Section::COUNT);

        // Searching from a page leads to the field above the list; a result opens its page.
        s.select(&mut ui, Section::About, None, None);
        draw(&mut s, &mut ui, &mut r, 388.);
        s.focus_search(&mut ui);
        s.paste(&mut ui, "歌词");
        draw(&mut s, &mut ui, &mut r, 388.);
        assert!(s.links.iter().any(|(_, link)| matches!(link, Link::Target(_))));
        s.text(&mut ui, '\r');
        draw(&mut s, &mut ui, &mut r, 388.);
        assert!(s.query.is_empty() && back(&s).is_some());

        // With room for both nothing has changed.
        draw(&mut s, &mut ui, &mut r, 960.);
        assert_eq!(sections(&s).len(), Section::COUNT);
        assert!(back(&s).is_none());

        // The sub-page in use stays when the window gets narrow.
        s.navigate(&mut ui, UiAction::OpenSettingsDetail(Detail::Proxy));
        draw(&mut s, &mut ui, &mut r, 960.);
        draw(&mut s, &mut ui, &mut r, 388.);
        assert!(sections(&s).is_empty() && back(&s).is_some());
        // From the list it is left behind: Esc closes the settings.
        s.focus_search(&mut ui);
        draw(&mut s, &mut ui, &mut r, 388.);
        assert_eq!(sections(&s).len(), Section::COUNT);
        s.escape(&mut ui);
        assert!(!s.escape(&mut ui));
        assert_eq!(r.total_d2d_end_draw_errors(), 0);
        drop(r);
        unsafe {
            DestroyWindow(hwnd).unwrap();
            if com {
                CoUninitialize();
            }
        }
    }

    #[test]
    fn window_mode_button_switches_overlay_and_detached_window_and_hides_on_lyrics() {
        let _sandbox = crate::paths::ScopedTestDataDir::temp_unique("settings-mode-toggle");
        let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                windows::core::w!("STATIC"),
                windows::core::w!("Settings mode toggle proof"),
                WS_POPUP,
                0,
                0,
                980,
                720,
                None,
                None,
                None,
                None,
            )
        }
        .unwrap();
        let mut r = D2DRenderer::new(hwnd, 980, 720, 1.).unwrap();
        let mut ui = AppUi::new(0);
        ui.settings.reduce_motion = true;
        ui.settings.playback_backend = PlaybackBackend::Local;
        ui.route = PageRoute::LibSongs;
        ui.show_lyrics_overlay = false;
        ui.lyrics_open_spring.snap(0.0);

        // Detached window: the toggle offers to return to the main-window overlay.
        let mut detached = SettingsSurface::detached();
        detached.open(&mut ui);
        detached.draw(&mut ui, &mut r);
        let attach = detached
            .links
            .iter()
            .find(|(_, link)| matches!(link, Link::WindowControl(SettingsWindowCmd::Attach)))
            .expect("standalone window must draw the return-to-overlay button")
            .0;
        assert!(detached.interactive(attach.center_x(), attach.center_y()));
        detached.motion(&mut ui, attach.center_x(), attach.center_y());
        detached.down(&mut ui, attach.center_x(), attach.center_y());
        detached.up(&mut ui, attach.center_x(), attach.center_y());
        assert_eq!(detached.take_window_cmd(), Some(SettingsWindowCmd::Attach));

        // Floating overlay: the toggle offers to detach into its own window.
        let mut overlay = SettingsSurface::default();
        overlay.open(&mut ui);
        r.begin_draw(Color::rgb(0, 0, 0));
        overlay.draw_embedded(&mut ui, &mut r, 980., 720., 1.0 / 60.0);
        r.end_draw_and_present(false);
        let detach = overlay
            .links
            .iter()
            .find(|(_, link)| matches!(link, Link::WindowControl(SettingsWindowCmd::Detach)))
            .expect("overlay must draw the detach-to-window button")
            .0;
        assert!(overlay.interactive(detach.center_x(), detach.center_y()));
        overlay.motion(&mut ui, detach.center_x(), detach.center_y());
        overlay.down(&mut ui, detach.center_x(), detach.center_y());
        overlay.up(&mut ui, detach.center_x(), detach.center_y());
        assert_eq!(overlay.take_window_cmd(), Some(SettingsWindowCmd::Detach));

        // Lyrics page open: neither surface offers the mode toggle.
        ui.show_lyrics_overlay = true;
        ui.lyrics_open_spring.snap(1.0);
        let mut lyrics_detached = SettingsSurface::detached();
        lyrics_detached.open(&mut ui);
        lyrics_detached.draw(&mut ui, &mut r);
        assert!(
            !lyrics_detached.links.iter().any(|(_, link)| matches!(
                link,
                Link::WindowControl(SettingsWindowCmd::Attach | SettingsWindowCmd::Detach)
            )),
            "settings opened over the lyrics page must not show the overlay/window toggle"
        );
        assert_eq!(r.total_d2d_end_draw_errors(), 0);
        drop(ui);
        drop(r);
        unsafe {
            let _ = DestroyWindow(hwnd);
            if com {
                CoUninitialize();
            }
        }
    }

    #[test]
    fn embedded_settings_omits_duplicate_banner_while_standalone_keeps_it() {
        let _sandbox = crate::paths::ScopedTestDataDir::temp_unique("settings-banner-dedup");
        let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                windows::core::w!("STATIC"),
                windows::core::w!("AMLightSettingsBannerDedupTest"),
                WS_POPUP,
                0,
                0,
                980,
                720,
                None,
                None,
                None,
                None,
            )
        }
        .unwrap();
        let mut r = D2DRenderer::new(hwnd, 980, 720, 1.).unwrap();
        let mut ui = AppUi::new(0);
        ui.settings.reduce_motion = true;
        ui.banner_text = None;
        let tmp = std::env::temp_dir();
        let pid = std::process::id();
        let p_emb_off = tmp.join(format!("am_sb_emb_off_{pid}.png"));
        let p_emb_on = tmp.join(format!("am_sb_emb_on_{pid}.png"));
        let p_det_off = tmp.join(format!("am_sb_det_off_{pid}.png"));
        let p_det_on = tmp.join(format!("am_sb_det_on_{pid}.png"));

        let mut overlay = SettingsSurface::default();
        overlay.open(&mut ui);
        r.begin_draw(Color::rgb(0, 0, 0));
        overlay.draw_embedded(&mut ui, &mut r, 980., 720., 1.0 / 60.0);
        r.end_draw_and_present(false);
        r.save_backbuffer_to_png(&p_emb_off).expect("save emb off");

        ui.set_banner("拉取音频流失败: m801.music.126.net 连接超时".to_string(), true);
        r.begin_draw(Color::rgb(0, 0, 0));
        overlay.draw_embedded(&mut ui, &mut r, 980., 720., 1.0 / 60.0);
        r.end_draw_and_present(false);
        r.save_backbuffer_to_png(&p_emb_on).expect("save emb on");

        let emb_off = std::fs::read(&p_emb_off).expect("read emb off");
        let emb_on = std::fs::read(&p_emb_on).expect("read emb on");
        assert_eq!(
            emb_off, emb_on,
            "embedded settings overlay must not draw a duplicate banner behind the main toast"
        );

        ui.banner_text = None;
        let mut detached = SettingsSurface::detached();
        detached.open(&mut ui);
        detached.draw(&mut ui, &mut r);
        r.save_backbuffer_to_png(&p_det_off).expect("save det off");

        ui.set_banner("拉取音频流失败: m801.music.126.net 连接超时".to_string(), true);
        detached.draw(&mut ui, &mut r);
        r.save_backbuffer_to_png(&p_det_on).expect("save det on");

        let det_off = std::fs::read(&p_det_off).expect("read det off");
        let det_on = std::fs::read(&p_det_on).expect("read det on");
        assert_ne!(
            det_off, det_on,
            "standalone settings window must keep rendering its own top banner"
        );

        for p in [p_emb_off, p_emb_on, p_det_off, p_det_on] {
            let _ = std::fs::remove_file(p);
        }
        drop(ui);
        drop(r);
        unsafe {
            let _ = DestroyWindow(hwnd);
            if com {
                CoUninitialize();
            }
        }
    }
}
