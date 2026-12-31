//! NetEase Cloud Music Private Messages (`私信`), Comments (`评论`), Mentions (`@我`), and Notices (`通知`)
//! popover modal, plus lightweight `创建歌单` modal for the sidebar `+` button.
//!
//! Styled as a clean solid surface (zero Liquid Glass) matching AM-Light's Settings/What's New dialogs,
//! with full dark & light mode parity and continuous squircle corners.

use super::*;
use crate::netease_api::{
    NeMsgUnreadCounts, NeNoticeItem, NePrivateConversation, NePrivateMessageItem,
};

#[derive(Clone, Debug)]
pub struct NetEaseInboxUiState {
    /// Counts sign-ins and sign-outs, so that answers for the previous account are dropped.
    pub account: u64,
    pub open: bool,
    /// `0` = 私信, `1` = 评论, `2` = @我, `3` = 通知
    pub active_tab: u8,
    pub modal_rect: RectF,
    pub unread: NeMsgUnreadCounts,
    pub conversations: Vec<NePrivateConversation>,
    pub comments: Vec<NeNoticeItem>,
    pub mentions: Vec<NeNoticeItem>,
    pub notices: Vec<NeNoticeItem>,
    pub loading: bool,
    pub error: Option<String>,
    /// Active private chat thread `(peer_uid, nickname, avatar_url)`.
    pub active_thread: Option<(u64, String, Option<String>)>,
    pub thread_messages: Vec<NePrivateMessageItem>,
    pub thread_loading: bool,
    pub composer_text: String,
    pub composer_focused: bool,
    pub sending: bool,
    pub scroll_y: f32,
    pub max_scroll_y: f32,
    /// Shows the newest message once the conversation is laid out.
    pub stick_to_end: bool,
    /// Whom `composer_text` was typed for.
    pub composer_peer: u64,
    pub open_spring: lyrics::Spring1D,
    pub create_spring: lyrics::Spring1D,
    pub last_unread_poll: Option<Instant>,
    pub create_playlist_open: bool,
    pub create_playlist_name: String,
    pub create_playlist_busy: bool,
}

impl Default for NetEaseInboxUiState {
    fn default() -> Self {
        Self {
            account: 0,
            open: false,
            active_tab: 0,
            modal_rect: RectF::default(),
            unread: NeMsgUnreadCounts::default(),
            conversations: Vec::new(),
            comments: Vec::new(),
            mentions: Vec::new(),
            notices: Vec::new(),
            loading: false,
            error: None,
            active_thread: None,
            thread_messages: Vec::new(),
            thread_loading: false,
            composer_text: String::new(),
            composer_focused: false,
            sending: false,
            scroll_y: 0.0,
            max_scroll_y: 0.0,
            stick_to_end: false,
            composer_peer: 0,
            open_spring: lyrics::Spring1D::paced(0.0, pace::DIALOG_IN),
            create_spring: lyrics::Spring1D::paced(0.0, pace::DIALOG_IN),
            last_unread_poll: None,
            create_playlist_open: false,
            create_playlist_name: String::new(),
            create_playlist_busy: false,
        }
    }
}

impl NetEaseInboxUiState {
    /// Forgets everything of the account that was signed in.
    pub fn reset(&mut self) {
        *self = Self { account: self.account.wrapping_add(1), ..Self::default() };
    }

    pub fn open_thread(&mut self, peer_uid: u64, nickname: String, avatar_url: Option<String>) {
        self.active_thread = Some((peer_uid, nickname, avatar_url));
        self.thread_messages.clear();
        // What was typed stays with the person it was meant for.
        if self.composer_peer != peer_uid {
            self.composer_peer = peer_uid;
            self.composer_text.clear();
        }
        self.composer_focused = true;
        self.scroll_y = 0.0;
    }

    /// Takes the typed text to send it. The box is free for the next message at once.
    pub fn take_message(&mut self) -> Option<(u64, String)> {
        let peer_uid = self.active_thread.as_ref()?.0;
        let text = self.composer_text.trim().to_string();
        if text.is_empty() || self.sending {
            return None;
        }
        self.composer_text.clear();
        self.sending = true;
        Some((peer_uid, text))
    }

    /// Puts a message that was not sent back into the box it came from, unless a new one is there.
    /// The box keeps its text while the list is shown.
    pub fn give_back_message(&mut self, peer_uid: u64, text: String) {
        if self.composer_peer == peer_uid && self.composer_text.is_empty() {
            self.composer_text = text;
        }
    }

    pub fn is_open_thread(&self, peer_uid: u64) -> bool {
        self.active_thread.as_ref().is_some_and(|t| t.0 == peer_uid)
    }

    pub fn scroll_by(&mut self, delta_px: f32) {
        self.scroll_y = (self.scroll_y - delta_px).clamp(0.0, self.max_scroll_y);
    }

    /// Open, or still on its way out.
    pub(in crate::app_ui) fn is_visible(&self) -> bool {
        self.open
            || self.create_playlist_open
            || self.open_spring.value > 0.012
            || self.create_spring.value > 0.012
    }

    fn tab_is_empty(&self) -> bool {
        match self.active_tab {
            0 => self.conversations.is_empty(),
            1 => self.comments.is_empty(),
            2 => self.mentions.is_empty(),
            _ => self.notices.is_empty(),
        }
    }

    pub(in crate::app_ui) fn shows_spinner(&self) -> bool {
        (self.create_playlist_open && self.create_playlist_busy)
            || (self.open
                && if self.active_thread.is_some() {
                    self.sending || (self.thread_loading && self.thread_messages.is_empty())
                } else {
                    self.loading && self.tab_is_empty()
                })
    }

    /// The answer for a list. One for a list that is no longer in view leaves its state alone, and
    /// a failed refresh keeps the rows that are there.
    pub(in crate::app_ui) fn finish_tab_fetch(&mut self, tab: u8, err: Option<String>) {
        if tab != self.active_tab {
            return;
        }
        self.loading = false;
        self.error = err.filter(|_| self.tab_is_empty());
    }
}

/// When a message came, on the local clock and in the language of the app.
fn msg_time_label(now_sec: u64, time_ms: i64) -> String {
    i18n::ui_label(&netease_api::format_relative_msg_time(now_sec, time_ms)).into_owned()
}

/// Messages this far apart get a time above them; closer ones of one person stand together.
const TIME_GAP_MS: i64 = 5 * 60 * 1000;

fn push_clipped(hits: &mut Vec<HitRegion>, clip: RectF, rect: RectF, action: UiAction) {
    if let Some(r) = intersect_rect(clip, rect) {
        hits.push(HitRegion { rect: r, action });
    }
}

fn draw_verified_v_badge(r: &mut D2DRenderer, avatar: RectF, ring_bg: Color) {
    let cx = avatar.right() - 6.0;
    let cy = avatar.bottom() - 6.0;
    r.fill_circle(cx, cy, 8.2, ring_bg);
    r.fill_circle(cx, cy, 6.8, Color::rgb(236, 65, 65));
    r.draw_text_raw(
        "V",
        RectF::new(cx - 6.0, cy - 6.5, 12.0, 13.0),
        8.6,
        800,
        Color::rgb(255, 255, 255),
        TextAlign::Center,
        true,
        false,
    );
}

fn draw_unread_pill(r: &mut D2DRenderer, cx: f32, cy: f32, count: u32) {
    if count == 0 {
        return;
    }
    let text = if count > 99 {
        "99+".to_string()
    } else {
        count.to_string()
    };
    let h = 16.5f32;
    let w = if text.len() == 1 {
        h
    } else {
        (r.measure_single_line_text_width(&text, 10.0, 700).ceil() + 9.0).max(h)
    };
    let pill = RectF::new(cx - w * 0.5, cy - h * 0.5, w, h);
    r.fill_rounded_rect(pill, h * 0.5, Color::rgb(236, 65, 65));
    r.draw_text_raw(
        &text,
        pill,
        10.0,
        700,
        Color::rgb(255, 255, 255),
        TextAlign::Center,
        true,
        false,
    );
}

impl AppUi {
    /// Dispatches background polling for NetEase unread message counts (throttled every 60s).
    pub(in crate::app_ui) fn maybe_poll_netease_unread_counts(&mut self) {
        if self.settings.playback_backend != PlaybackBackend::NetEase
            || !self.netease_account.logged_in
            || !netease_api::has_music_u_cookie(&self.settings.netease_cookie)
        {
            return;
        }
        let due = self
            .ne_inbox
            .last_unread_poll
            .is_none_or(|t| t.elapsed() >= std::time::Duration::from_secs(60));
        if !due {
            return;
        }
        self.ne_inbox.last_unread_poll = Some(Instant::now());
        let account = self.ne_inbox.account;
        let ck = self.settings.netease_cookie.clone();
        let tx = self.tx.clone();
        let hwnd = self.wake_hwnd;
        self.rt.spawn(async move {
            if let Ok(counts) = netease_api::fetch_msg_unread_counts(&ck).await {
                let _ = tx.send(AsyncMsg::NetEaseInboxUnreadLoaded { account, counts });
                Self::post_ui_wake(hwnd);
            }
        });
    }

    pub(in crate::app_ui) fn dispatch_netease_inbox_tab_fetch(&mut self, tab: u8) {
        let ck = self.settings.netease_cookie.clone();
        if !netease_api::has_music_u_cookie(&ck) {
            self.ne_inbox.loading = false;
            self.ne_inbox.error = Some("请先登录网易云账号".to_string());
            return;
        }
        let uid = self.settings.netease_uid;
        let tx = self.tx.clone();
        let hwnd = self.wake_hwnd;
        let account = self.ne_inbox.account;
        self.ne_inbox.loading = true;
        self.ne_inbox.error = None;
        self.rt.spawn(async move {
            match tab {
                0 => {
                    let res = netease_api::fetch_private_conversations(&ck, 0, 30).await;
                    let _ = tx.send(AsyncMsg::NetEaseInboxConversationsLoaded { account, res });
                }
                1 => {
                    let res = netease_api::fetch_comment_notices(&ck, uid, 30).await;
                    let _ = tx.send(AsyncMsg::NetEaseInboxNoticesLoaded { account, tab: 1, res });
                }
                2 => {
                    let res = netease_api::fetch_at_mentions(&ck, 30).await;
                    let _ = tx.send(AsyncMsg::NetEaseInboxNoticesLoaded { account, tab: 2, res });
                }
                _ => {
                    let res = netease_api::fetch_system_notices(&ck, 30).await;
                    let _ = tx.send(AsyncMsg::NetEaseInboxNoticesLoaded { account, tab: 3, res });
                }
            }
            Self::post_ui_wake(hwnd);
            if let Ok(counts) = netease_api::fetch_msg_unread_counts(&ck).await {
                let _ = tx.send(AsyncMsg::NetEaseInboxUnreadLoaded { account, counts });
                Self::post_ui_wake(hwnd);
            }
        });
    }

    pub(in crate::app_ui) fn dispatch_netease_inbox_thread_fetch(&mut self, peer_uid: u64) {
        let ck = self.settings.netease_cookie.clone();
        let self_uid = self.settings.netease_uid;
        let tx = self.tx.clone();
        let hwnd = self.wake_hwnd;
        let account = self.ne_inbox.account;
        self.ne_inbox.thread_loading = true;
        self.rt.spawn(async move {
            let res = netease_api::fetch_private_history(&ck, peer_uid, self_uid, 40).await;
            let _ = tx.send(AsyncMsg::NetEaseInboxThreadLoaded { account, peer_uid, res });
            Self::post_ui_wake(hwnd);
        });
    }

    pub(in crate::app_ui) fn draw_netease_inbox_modal(&mut self, r: &mut D2DRenderer, win_rect: RectF) {
        let is_closing = !self.ne_inbox.open;
        let open_t = if self.settings.reduce_motion {
            if is_closing { 0.0 } else { 1.0 }
        } else {
            self.ne_inbox.open_spring.value.clamp(0.0, 1.0)
        };
        if open_t <= 0.012 {
            self.ne_inbox.modal_rect = RectF::default();
            return;
        }
        let ease = smoothstep(0.0, 0.7, open_t);
        let hit_mark = self.hit_regions.len();
        let is_light = Theme::is_light();
        let accent = PlaybackBackend::NetEase.accent_color();
        let name_blue = if is_light {
            Color::rgb(82, 122, 178)
        } else {
            Color::rgb(138, 180, 248)
        };
        let panel_bg = if is_light {
            Color::rgb(255, 255, 255)
        } else {
            // Brighter than the page below it, like every other surface that floats.
            Theme::popover_surface().with_alpha(1.0)
        };

        // Light scrim so clicking outside cleanly closes the popover
        r.fill_rect(win_rect, Theme::scrim(if is_light { 0.14 } else { 0.34 } * ease));
        self.hit_regions.push(HitRegion {
            rect: win_rect,
            action: UiAction::CloseNetEaseInbox,
        });

        let pw = 392.0f32.min((win_rect.w - 28.0).max(280.0));
        let ph = 548.0f32.min((win_rect.h - 80.0).max(320.0));
        let anchor = self.ne_inbox_btn_anchor;
        let (mx, my) = if anchor.w > 1.0 && win_rect.w >= 520.0 {
            let x = (anchor.right() - pw + 8.0)
                .clamp(win_rect.x + 14.0, (win_rect.right() - pw - 14.0).max(win_rect.x + 14.0));
            let y = (anchor.bottom() + 8.0)
                .clamp(win_rect.y + 44.0, (win_rect.bottom() - ph - 14.0).max(win_rect.y + 44.0));
            (x, y)
        } else {
            (win_rect.center_x() - pw * 0.5, win_rect.center_y() - ph * 0.5)
        };
        // Comes down from the button that opened it.
        let modal = RectF::new(mx, my - (1.0 - open_t) * 12.0, pw, ph);
        self.ne_inbox.modal_rect = modal;
        self.hit_regions.push(HitRegion {
            rect: modal,
            action: UiAction::SwallowClick,
        });

        let radius = 16.0f32;
        let fades = ease < 0.995 && r.push_opacity_layer(modal.inset(-40.0, -40.0), ease);
        let black = Color::rgb(0, 0, 0);
        r.draw_ambient_shadow(modal, radius, black, if is_light { 0.12 } else { 0.40 }, 4.0, 9.0);
        let pushed_clip = r.push_rounded_clip(modal, radius);
        r.fill_rect(modal, panel_bg);

        let inner_x = modal.x + 18.0;
        let inner_w = modal.w - 36.0;
        let header_h = 52.0f32;

        let mut inbox = std::mem::take(&mut self.ne_inbox);
        if let Some((peer_uid, ref peer_name, ref peer_av)) = inbox.active_thread.clone() {
            // ================= THREAD DETAIL VIEW =================
            let back_r = RectF::new(modal.x + 12.0, modal.y + 11.0, 30.0, 30.0);
            let back_hov = back_r.contains(self.mouse_pos.0, self.mouse_pos.1);
            if back_hov {
                r.fill_rounded_rect(back_r, 8.0, Theme::row_hover());
            }
            r.draw_icon(SfIcon::ChevronLeft, back_r.inset(7.5, 7.5), Theme::text_primary());
            self.hit_regions.push(HitRegion {
                rect: back_r,
                action: UiAction::NetEaseInboxBackToList,
            });
            let av_r = RectF::new(back_r.right() + 6.0, modal.y + 11.0, 30.0, 30.0);
            let drew_av = peer_av
                .as_deref()
                .filter(|u| !u.is_empty())
                .is_some_and(|u| {
                    self.request_artwork_sized(r, u, false, 160);
                    r.draw_rounded_artwork(u, false, av_r, 15.0, 1.0)
                });
            if !drew_av {
                r.fill_rounded_rect(av_r, 15.0, accent.with_alpha(0.32));
            }
            r.draw_text_raw(
                peer_name,
                RectF::new(av_r.right() + 10.0, modal.y + 12.0, modal.right() - av_r.right() - 62.0, 28.0),
                14.5,
                600,
                Theme::text_primary(),
                TextAlign::Left,
                true,
                false,
            );
            let close_r = RectF::new(modal.right() - 42.0, modal.y + 12.0, 28.0, 28.0);
            self.draw_inbox_close_btn(r, close_r);
            r.draw_line(modal.x, modal.y + header_h, modal.right(), modal.y + header_h, Theme::separator(), 1.0);

            let composer_h = 56.0f32;
            let body_r = RectF::new(modal.x, modal.y + header_h, modal.w, modal.h - header_h - composer_h);
            let now_sec = current_unix_sec();
            let bubble_max_w = (inner_w * 0.74).max(160.0);
            // (gap above, height of the text) of every message.
            let mut last: Option<(bool, i64)> = None;
            let mut content_h = 24.0f32;
            let layout: Vec<(f32, f32)> = inbox
                .thread_messages
                .iter()
                .map(|msg| {
                    let timed = last.is_none_or(|(_, at)| msg.time_ms - at >= TIME_GAP_MS);
                    let gap = match last {
                        _ if timed => 30.0,
                        Some((is_self, _)) if is_self == msg.is_self => 3.0,
                        _ => 10.0,
                    };
                    last = Some((msg.is_self, msg.time_ms));
                    let text_h = r
                        .measure_wrapped_text_height(&msg.text, bubble_max_w - 24.0, 13.0, 400)
                        .ceil()
                        .max(18.0);
                    let invite_h = if msg.invite_room_id.is_some() { 38.0 } else { 0.0 };
                    content_h += gap + text_h + 16.0 + invite_h;
                    (gap, text_h)
                })
                .collect();
            inbox.max_scroll_y = (content_h - body_r.h).max(0.0);
            if std::mem::take(&mut inbox.stick_to_end) {
                inbox.scroll_y = inbox.max_scroll_y;
            }
            inbox.scroll_y = inbox.scroll_y.clamp(0.0, inbox.max_scroll_y);
            let mut cy = body_r.y + 4.0 - inbox.scroll_y;

            r.push_clip(body_r);
            if inbox.thread_messages.is_empty() {
                self.draw_inbox_placeholder(
                    r,
                    body_r,
                    inbox.thread_loading,
                    SfIcon::Comment,
                    "暂无私信记录，发条消息打个招呼吧",
                );
            }
            for (msg, &(gap, text_h)) in inbox.thread_messages.iter().zip(&layout) {
                if gap >= 30.0 && cy + gap >= body_r.y && cy <= body_r.bottom() {
                    r.draw_text_raw(
                        &msg_time_label(now_sec, msg.time_ms),
                        RectF::new(inner_x, cy + 9.0, inner_w, 16.0),
                        11.0,
                        500,
                        Theme::text_secondary(),
                        TextAlign::Center,
                        true,
                        false,
                    );
                }
                cy += gap;
                let has_invite = msg.invite_room_id.is_some();
                let bh = text_h + 16.0 + if has_invite { 38.0 } else { 0.0 };
                let bubble_y = cy;
                cy += bh;
                if cy < body_r.y || bubble_y > body_r.bottom() {
                    continue;
                }
                let bw = (r.measure_single_line_text_width(&msg.text, 13.0, 400).ceil() + 26.0)
                    .clamp(if has_invite { 164.0 } else { 40.0 }, bubble_max_w);
                let bx = if msg.is_self { inner_x + inner_w - bw } else { inner_x };
                let bubble = RectF::new(bx, bubble_y, bw, bh);
                let (fill, fg) = if msg.is_self {
                    (accent, Theme::on_accent(accent))
                } else if is_light {
                    (Color::rgb(236, 238, 242), Theme::text_primary())
                } else {
                    (Color::rgba(255, 255, 255, 0.12), Theme::text_primary())
                };
                r.fill_rounded_rect(bubble, 16.0, fill);
                r.draw_text_raw(
                    &msg.text,
                    RectF::new(bubble.x + 12.0, bubble.y + 8.0, bubble.w - 24.0, text_h + 2.0),
                    13.0,
                    400,
                    fg,
                    TextAlign::Left,
                    false,
                    true,
                );
                if let Some(ref room_id) = msg.invite_room_id {
                    let jbtn = RectF::new(bubble.x + 10.0, bubble.bottom() - 38.0, bubble.w - 20.0, 28.0);
                    let jhov = body_r.contains(self.mouse_pos.0, self.mouse_pos.1)
                        && jbtn.contains(self.mouse_pos.0, self.mouse_pos.1);
                    let press = if jhov && self.mouse_down { 0.10 } else { 0.0 };
                    r.fill_rounded_rect(
                        jbtn,
                        10.0,
                        if msg.is_self {
                            Color::rgba(255, 255, 255, if jhov { 0.30 } else { 0.22 } + press)
                        } else {
                            accent.lerp(Color::rgb(0, 0, 0), if jhov { 0.08 } else { 0.0 } + press)
                        },
                    );
                    r.draw_text(
                        "加入一起听",
                        jbtn,
                        12.0,
                        600,
                        Color::rgb(255, 255, 255),
                        TextAlign::Center,
                        true,
                        false,
                    );
                    push_clipped(
                        &mut self.hit_regions,
                        body_r,
                        jbtn,
                        UiAction::LtJoinInvite {
                            room_id: room_id.clone(),
                            inviter_id: (!msg.is_self).then_some(peer_uid),
                        },
                    );
                }
            }
            r.pop_clip();

            // Bottom composer bar
            let comp_y = modal.bottom() - composer_h;
            r.draw_line(modal.x, comp_y, modal.right(), comp_y, Theme::separator(), 1.0);
            let send_w = 62.0f32;
            let input_r = RectF::new(inner_x, comp_y + 11.0, inner_w - send_w - 8.0, 34.0);
            r.fill_rounded_rect(
                input_r,
                9.0,
                if is_light {
                    Color::rgb(244, 245, 248)
                } else {
                    Color::rgba(255, 255, 255, 0.08)
                },
            );
            if inbox.composer_focused {
                r.stroke_rounded_rect_inset(input_r, 9.0, accent.with_alpha(0.65), 1.0);
            }
            let field = input_r.inset(12.0, 0.0);
            if inbox.composer_text.is_empty() && !(inbox.composer_focused && is_composing()) {
                r.draw_text(
                    "输入私信内容，Enter 发送",
                    field,
                    13.0,
                    400,
                    Theme::text_muted(),
                    TextAlign::Left,
                    true,
                    false,
                );
            }
            if inbox.composer_focused && !is_closing {
                let style = FieldTextStyle {
                    size: 13.0,
                    weight: 400,
                    color: Theme::text_primary(),
                    accent,
                    mono: false,
                };
                self.field_edit.draw(r, TextFieldId::NetEaseMessage, &inbox.composer_text, field, style);
            } else if !inbox.composer_text.is_empty() {
                r.draw_text_raw(
                    &inbox.composer_text,
                    field,
                    13.0,
                    400,
                    Theme::text_primary(),
                    TextAlign::Left,
                    true,
                    false,
                );
            }
            self.hit_regions.push(HitRegion {
                rect: input_r,
                action: UiAction::NetEaseInboxFocusComposer,
            });
            let send_r = RectF::new(input_r.right() + 8.0, comp_y + 11.0, send_w, 34.0);
            let can_send = !inbox.sending && !inbox.composer_text.trim().is_empty();
            let (fill, label) = if can_send {
                (accent, Theme::on_accent(accent))
            } else {
                (Theme::control_fill(), Theme::text_muted())
            };
            let text = if inbox.sending { "".into() } else { i18n::ui_label("发送") };
            let action = can_send.then_some(UiAction::NetEaseInboxSend);
            self.draw_modal_rect_button(r, send_r, 9.0, Some(fill), &text, 12.6, 600, label, action);
            if inbox.sending {
                r.draw_loading_spinner(send_r.center_x(), send_r.center_y(), 7.0, self.spinner_phase, label);
            }
        } else {
            // ================= 4-TAB LIST VIEW (`私信` | `评论` | `@我` | `通知` + `一键全读`) =================
            let tabs = [
                (0u8, "私信", inbox.unread.private_msg),
                (1u8, "评论", inbox.unread.comment),
                (2u8, "@我", inbox.unread.forward),
                (3u8, "通知", inbox.unread.notice),
            ];
            // Long names get smaller tabs, and "mark all read" turns into a tick where it does not fit.
            let read_all_w = r
                .measure_single_line_text_width(&i18n::ui_label("一键全读"), 12.0, 500)
                .ceil()
                + 16.0;
            let mut tabs_w = |size: f32, pad: f32| -> f32 {
                tabs.iter()
                    .map(|(_, lbl, _)| {
                        r.measure_single_line_text_width(&i18n::ui_label(lbl), size, 700).ceil() + pad
                    })
                    .sum()
            };
            let room = modal.right() - 12.0 - inner_x;
            let (size, pad, read_all_text) = if tabs_w(15.0, 24.0) + read_all_w <= room {
                (15.0, 14.0, true)
            } else if tabs_w(13.5, 16.0) + read_all_w <= room {
                (13.5, 10.0, true)
            } else {
                (13.5, 10.0, false)
            };
            let tab_gap = if size > 14.0 { 10.0 } else { 6.0 };
            let mut tx = inner_x - pad * 0.5;
            for (ti, lbl, badge_n) in tabs {
                let sel = inbox.active_tab == ti;
                let tw = r.measure_single_line_text_width(&i18n::ui_label(lbl), size, 700).ceil() + pad;
                let tab_r = RectF::new(tx, modal.y + 10.0, tw, 34.0);
                let thov = tab_r.contains(self.mouse_pos.0, self.mouse_pos.1);
                r.draw_text(
                    lbl,
                    tab_r,
                    size,
                    if sel { 700 } else { 500 },
                    if sel || thov { Theme::text_primary() } else { Theme::text_secondary() },
                    TextAlign::Center,
                    true,
                    false,
                );
                if ti == 0 && badge_n > 0 {
                    draw_unread_pill(r, tab_r.right() - 1.0, tab_r.y + 6.0, badge_n);
                } else if badge_n > 0 {
                    r.fill_circle(tab_r.right() - 2.0, tab_r.y + 8.0, 3.6, Color::rgb(236, 65, 65));
                }
                if sel {
                    r.fill_rounded_rect(
                        RectF::new(tab_r.center_x() - 10.0, modal.y + header_h - 4.0, 20.0, 2.8),
                        1.4,
                        accent,
                    );
                }
                self.hit_regions.push(HitRegion {
                    rect: tab_r,
                    action: UiAction::NetEaseInboxSetTab(ti),
                });
                tx += tw + tab_gap;
            }
            // Right-aligned `一键全读`, dimmed while there is nothing unread.
            let any_unread = inbox.unread.total() > 0
                || inbox.conversations.iter().any(|c| c.new_msg_count > 0);
            let read_all_w = if read_all_text { read_all_w } else { 32.0 };
            let read_all_r = RectF::new(modal.right() - 12.0 - read_all_w, modal.y + 12.0, read_all_w, 30.0);
            let rhov = any_unread && read_all_r.contains(self.mouse_pos.0, self.mouse_pos.1);
            if rhov {
                r.fill_rounded_rect(read_all_r, 8.0, Theme::row_hover());
            }
            let color = match (any_unread, rhov) {
                (false, _) => Theme::text_muted(),
                (_, true) => Theme::text_primary(),
                _ => Theme::text_secondary(),
            };
            if read_all_text {
                r.draw_text("一键全读", read_all_r, 12.0, 500, color, TextAlign::Center, true, false);
            } else {
                r.draw_icon(SfIcon::Check, read_all_r.inset(8.5, 7.5), color);
            }
            if any_unread {
                self.hit_regions.push(HitRegion {
                    rect: read_all_r,
                    action: UiAction::NetEaseInboxMarkAllRead,
                });
            }
            r.draw_line(modal.x, modal.y + header_h, modal.right(), modal.y + header_h, Theme::separator(), 1.0);

            let body_r = RectF::new(modal.x, modal.y + header_h, modal.w, modal.h - header_h);
            let start_y = body_r.y - inbox.scroll_y;
            let mut cy = start_y;
            let now_sec = current_unix_sec();

            r.push_clip(body_r);
            if let Some(ref err) = inbox.error {
                let signed_out = err.starts_with("请先登录");
                let (title, detail) = if signed_out {
                    (err.as_str(), "")
                } else {
                    ("无法载入内容", "请检查网络连接，然后重试。")
                };
                let y = body_r.y + body_r.h * 0.42 - 64.0;
                r.draw_text(title, RectF::new(inner_x, y, inner_w, 24.0), 16.0, 600, Theme::text_primary(), TextAlign::Center, true, false);
                r.draw_text(detail, RectF::new(inner_x, y + 26.0, inner_w, 36.0), 13.0, 400, Theme::text_secondary(), TextAlign::Center, false, true);
                if !signed_out {
                    let bw = (r.measure_single_line_text_width(&i18n::ui_label("重试"), 13.0, 600).ceil() + 36.0).max(96.0);
                    let retry_r = RectF::new(modal.center_x() - bw * 0.5, y + 72.0, bw, 34.0);
                    self.draw_modal_rect_button(r, retry_r, 9.0, Some(accent), "重试", 13.0, 600, Theme::on_accent(accent), Some(UiAction::NetEaseInboxRefresh));
                }
            } else if inbox.active_tab == 0 {
                if inbox.conversations.is_empty() {
                    self.draw_inbox_placeholder(r, body_r, inbox.loading, SfIcon::Mail, "暂无私信");
                } else {
                    const ROW_H: f32 = 68.0;
                    for conv in &inbox.conversations {
                        let row = RectF::new(modal.x, cy, modal.w, ROW_H);
                        if row.bottom() >= body_r.y && row.y <= body_r.bottom() {
                            let hov = body_r.contains(self.mouse_pos.0, self.mouse_pos.1)
                                && row.contains(self.mouse_pos.0, self.mouse_pos.1);
                            if hov {
                                let hover = Theme::row_hover();
                                let a = if self.mouse_down { 1.6 } else { 1.0 };
                                r.fill_rect(row, hover.with_alpha((hover.a * a).min(1.0)));
                            }
                            let av_r = RectF::new(inner_x, row.y + 12.0, 44.0, 44.0);
                            let drew_av = conv
                                .avatar_url
                                .as_deref()
                                .filter(|u| !u.is_empty())
                                .is_some_and(|u| {
                                    self.request_artwork_sized(r, u, false, 160);
                                    r.draw_rounded_artwork(u, false, av_r, 22.0, 1.0)
                                });
                            if !drew_av {
                                r.fill_rounded_rect(av_r, 22.0, accent.with_alpha(0.28));
                                r.draw_icon(SfIcon::PersonSquare, av_r.inset(12.0, 12.0), accent);
                            }
                            if conv.is_verified {
                                draw_verified_v_badge(r, av_r, panel_bg);
                            }
                            let time_s = msg_time_label(now_sec, conv.last_msg_time_ms);
                            let time_w = r.measure_single_line_text_width(&time_s, 11.2, 400).ceil() + 2.0;
                            let tx = av_r.right() + 12.0;
                            let name_w = (modal.right() - 18.0 - tx - time_w - 6.0).max(80.0);
                            r.draw_text_raw(
                                &conv.nickname,
                                RectF::new(tx, row.y + 12.0, name_w, 20.0),
                                13.8,
                                500,
                                name_blue,
                                TextAlign::Left,
                                true,
                                false,
                            );
                            r.draw_text_raw(
                                &time_s,
                                RectF::new(modal.right() - 18.0 - time_w, row.y + 13.0, time_w, 18.0),
                                11.2,
                                400,
                                Theme::text_muted(),
                                TextAlign::Right,
                                true,
                                false,
                            );
                            let prev_w = (modal.right() - 18.0 - tx - if conv.new_msg_count > 0 { 28.0 } else { 0.0 }).max(80.0);
                            r.draw_text_raw(
                                &conv.last_msg_preview,
                                RectF::new(tx, row.y + 36.0, prev_w, 18.0),
                                12.2,
                                400,
                                Theme::text_secondary(),
                                TextAlign::Left,
                                true,
                                false,
                            );
                            if conv.new_msg_count > 0 {
                                draw_unread_pill(r, modal.right() - 26.0, row.y + 45.0, conv.new_msg_count);
                            }
                            r.draw_line(tx, row.bottom(), modal.right() - 18.0, row.bottom(), Theme::separator(), 0.7);
                            push_clipped(
                                &mut self.hit_regions,
                                body_r,
                                row,
                                UiAction::NetEaseInboxOpenThread {
                                    peer_uid: conv.user_id,
                                    nickname: conv.nickname.clone(),
                                    avatar_url: conv.avatar_url.clone(),
                                },
                            );
                        }
                        cy += ROW_H;
                    }
                }
            } else {
                let items = match inbox.active_tab {
                    1 => &inbox.comments,
                    2 => &inbox.mentions,
                    _ => &inbox.notices,
                };
                if items.is_empty() {
                    let (icon, empty_lbl) = match inbox.active_tab {
                        1 => (SfIcon::Comment, "暂无评论消息"),
                        2 => (SfIcon::Comment, "暂无 @我 消息"),
                        _ => (SfIcon::Bell, "暂无通知"),
                    };
                    self.draw_inbox_placeholder(r, body_r, inbox.loading, icon, empty_lbl);
                } else {
                    for it in items {
                        let ctx_h = if it.context.is_empty() { 0.0 } else { 20.0 };
                        let row_h = 66.0 + ctx_h;
                        let row = RectF::new(modal.x, cy, modal.w, row_h);
                        if row.bottom() >= body_r.y && row.y <= body_r.bottom() {
                            let av_r = RectF::new(inner_x, row.y + 12.0, 40.0, 40.0);
                            let drew_av = it
                                .avatar_url
                                .as_deref()
                                .filter(|u| !u.is_empty())
                                .is_some_and(|u| {
                                    self.request_artwork_sized(r, u, false, 160);
                                    r.draw_rounded_artwork(u, false, av_r, 20.0, 1.0)
                                });
                            if !drew_av {
                                r.fill_rounded_rect(av_r, 20.0, accent.with_alpha(0.28));
                                r.draw_icon(SfIcon::PersonSquare, av_r.inset(11.0, 11.0), accent);
                            }
                            if it.is_verified {
                                draw_verified_v_badge(r, av_r, panel_bg);
                            }
                            let tx = av_r.right() + 12.0;
                            let time_s = msg_time_label(now_sec, it.time_ms);
                            let time_w = r.measure_single_line_text_width(&time_s, 11.0, 400).ceil() + 2.0;
                            r.draw_text_raw(
                                &it.user_name,
                                RectF::new(tx, row.y + 11.0, (modal.right() - 26.0 - time_w - tx).max(70.0), 19.0),
                                13.4,
                                600,
                                name_blue,
                                TextAlign::Left,
                                true,
                                false,
                            );
                            r.draw_text_raw(
                                &time_s,
                                RectF::new(modal.right() - 18.0 - time_w, row.y + 12.0, time_w, 17.0),
                                11.0,
                                400,
                                Theme::text_muted(),
                                TextAlign::Right,
                                true,
                                false,
                            );
                            r.draw_text_raw(
                                &it.content,
                                RectF::new(tx, row.y + 34.0, modal.right() - 18.0 - tx, 20.0),
                                12.4,
                                400,
                                Theme::text_primary(),
                                TextAlign::Left,
                                true,
                                false,
                            );
                            if !it.context.is_empty() {
                                r.draw_text_raw(
                                    &it.context,
                                    RectF::new(tx, row.y + 56.0, modal.right() - 18.0 - tx, 18.0),
                                    11.4,
                                    400,
                                    Theme::text_muted(),
                                    TextAlign::Left,
                                    true,
                                    false,
                                );
                            }
                            r.draw_line(tx, row.bottom(), modal.right() - 18.0, row.bottom(), Theme::separator(), 0.7);
                        }
                        cy += row_h;
                    }
                }
            }
            r.pop_clip();
            let total_h = (cy - start_y).max(0.0);
            inbox.max_scroll_y = (total_h - body_r.h).max(0.0);
            inbox.scroll_y = inbox.scroll_y.clamp(0.0, inbox.max_scroll_y);
        }

        if pushed_clip {
            r.pop_layer();
        }
        r.stroke_rounded_rect_inset(modal, radius, Theme::separator(), 1.0);
        if fades {
            r.pop_layer();
        }
        if is_closing {
            self.hit_regions.truncate(hit_mark);
        }
        self.ne_inbox = inbox;
    }

    /// The middle of an empty list: a spinner while it loads, else what is missing.
    fn draw_inbox_placeholder(&self, r: &mut D2DRenderer, body: RectF, loading: bool, icon: SfIcon, text: &str) {
        let (cx, cy) = (body.center_x(), body.y + body.h * 0.42);
        if loading {
            r.draw_loading_spinner(cx, cy, 11.0, self.spinner_phase, Theme::text_secondary());
            return;
        }
        r.draw_icon(icon, RectF::new(cx - 18.0, cy - 40.0, 36.0, 36.0), Theme::text_muted());
        r.draw_text(
            text,
            RectF::new(body.x + 24.0, cy + 8.0, body.w - 48.0, 40.0),
            13.5,
            500,
            Theme::text_secondary(),
            TextAlign::Center,
            false,
            true,
        );
    }

    fn draw_inbox_close_btn(&mut self, r: &mut D2DRenderer, btn: RectF) {
        let hov = btn.contains(self.mouse_pos.0, self.mouse_pos.1);
        if hov {
            r.fill_rounded_rect(btn, 8.0, Theme::row_hover());
        }
        r.draw_icon(SfIcon::WinClose, btn.inset(7.5, 7.5), Theme::text_secondary());
        self.hit_regions.push(HitRegion {
            rect: btn,
            action: UiAction::CloseNetEaseInbox,
        });
    }

    /// Compact solid dialog to create a new NetEase playlist from the sidebar `+` button.
    pub(in crate::app_ui) fn draw_ne_create_playlist_modal(&mut self, r: &mut D2DRenderer, win_rect: RectF) {
        let is_closing = !self.ne_inbox.create_playlist_open;
        let open_t = if self.settings.reduce_motion {
            if is_closing { 0.0 } else { 1.0 }
        } else {
            self.ne_inbox.create_spring.value
        };
        let is_light = Theme::is_light();
        let accent = PlaybackBackend::NetEase.accent_color();
        let mw = 380.0f32.min(win_rect.w - 32.0);
        let submit = UiAction::SubmitNetEaseCreatePlaylist;
        let widths = button_widths(
            r,
            &[
                DialogButton::new("取消", UiAction::CloseNetEaseCreatePlaylist),
                DialogButton::new("创建", submit.clone()),
            ],
        );
        let mh = 142.0 + dialog_buttons_height(&widths, mw - 44.0, DIALOG_BUTTON_H);
        let modal = RectF::new(win_rect.center_x() - mw * 0.5, win_rect.center_y() - mh * 0.5, mw, mh);
        let hit_mark = self.hit_regions.len();
        let Some((modal, ease, fades, clips)) = self.begin_settings_style_modal_shell(
            r,
            win_rect,
            modal,
            open_t,
            is_closing,
            // A click beside the dialog must not throw away a name being typed.
            UiAction::SwallowClick,
            false,
            16.0,
        ) else {
            return;
        };
        r.draw_text(
            "新建网易云歌单",
            RectF::new(modal.x + 22.0, modal.y + 18.0, modal.w - 44.0, 26.0),
            16.5,
            700,
            Theme::text_primary(),
            TextAlign::Left,
            true,
            false,
        );
        let input_r = RectF::new(modal.x + 22.0, modal.y + 58.0, modal.w - 44.0, 38.0);
        r.fill_rounded_rect(
            input_r,
            9.0,
            if is_light { Color::rgb(244, 245, 248) } else { Color::rgba(255, 255, 255, 0.08) },
        );
        let typing = !self.key_focus.left_field;
        if typing {
            r.stroke_rounded_rect_inset(input_r, 9.0, accent.with_alpha(0.65), 1.0);
        }
        let field = input_r.inset(12.0, 0.0);
        if self.ne_inbox.create_playlist_name.is_empty() && !is_closing && !is_composing() {
            r.draw_text("输入歌单名称", field, 14.0, 400, Theme::text_muted(), TextAlign::Left, true, false);
        }
        if !is_closing {
            let style = FieldTextStyle {
                size: 14.0,
                weight: 400,
                color: Theme::text_primary(),
                accent,
                mono: false,
            };
            if typing {
                self.draw_focused_text_field(r, TextFieldId::NetEasePlaylistName, field, style);
            } else {
                let name = &self.ne_inbox.create_playlist_name;
                r.draw_text_raw(name, field, style.size, 400, style.color, TextAlign::Left, true, false);
            }
        }
        let busy = self.ne_inbox.create_playlist_busy;
        let can_ok = !busy && !self.ne_inbox.create_playlist_name.trim().is_empty();
        let bottom = modal.bottom() - 20.0;
        let rects =
            layout_dialog_buttons(&widths, modal.x + 22.0, modal.w - 44.0, bottom, DIALOG_BUTTON_H, false);
        let ok_r = rects[1];
        let buttons = vec![
            DialogButton::new("取消", UiAction::CloseNetEaseCreatePlaylist),
            DialogButton::new(if busy { "" } else { "创建" }, submit.clone()).enabled(can_ok),
        ];
        self.draw_dialog_buttons(r, &rects, buttons, Some(&submit), accent);
        if busy {
            let ink = Theme::text_muted();
            r.draw_loading_spinner(ok_r.center_x(), ok_r.center_y(), 7.0, self.spinner_phase, ink);
        }
        Self::finish_settings_style_modal_shell(r, modal, ease, fades, clips, 16.0);
        if is_closing {
            self.hit_regions.truncate(hit_mark);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_only_goes_to_the_person_it_was_typed_for() {
        let mut inbox = NetEaseInboxUiState::default();
        let write = |inbox: &mut NetEaseInboxUiState, text: &str| {
            inbox.composer_text.push_str(text);
        };
        inbox.open_thread(1, "A".to_string(), None);
        write(&mut inbox, "for A");
        inbox.open_thread(2, "B".to_string(), None);
        assert_eq!(inbox.take_message(), None, "the draft for A is not in B's box");

        write(&mut inbox, "hello");
        assert_eq!(inbox.take_message(), Some((2, "hello".to_string())));
        write(&mut inbox, "next");
        assert_eq!(inbox.take_message(), None, "one at a time");
        inbox.sending = false;
        inbox.give_back_message(2, "hello".to_string());
        assert_eq!(inbox.composer_text, "next", "a failed message does not replace a newer one");

        inbox.composer_text.clear();
        inbox.give_back_message(1, "for A".to_string());
        assert_eq!(inbox.composer_text, "");
        inbox.active_thread = None;
        inbox.give_back_message(2, "hello".to_string());
        inbox.open_thread(2, "B".to_string(), None);
        assert_eq!(inbox.composer_text, "hello", "it failed while the list was open");
    }

    #[test]
    fn an_answer_belongs_to_its_tab_and_account() {
        let mut inbox = NetEaseInboxUiState { active_tab: 2, loading: true, ..Default::default() };
        inbox.finish_tab_fetch(1, Some("offline".to_string()));
        assert!(inbox.loading && inbox.error.is_none());
        inbox.finish_tab_fetch(2, Some("offline".to_string()));
        assert!(!inbox.loading && inbox.error.is_some());

        inbox.conversations.push(NePrivateConversation::default());
        inbox.reset();
        assert_eq!(inbox.account, 1);
        assert!(inbox.conversations.is_empty());
    }
}
