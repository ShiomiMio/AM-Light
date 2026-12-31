//! NetEase Cloud Music Home (`推荐`), Browse (`精选`), and Radio/Podcast (`播客`) layouts.
//!
//! Preserves AM-Light's dark & light theme tokens, continuous squircle corners, native Direct2D
//! rendering, and 5-locale translation keys via `i18n`.

use super::page_home::ShelfPage;
use super::shelf::{ShelfCard, ShelfItems};
use super::*;

pub(in crate::app_ui) const NE_BROWSE_TABS: [&str; 10] = [
    "精选", "歌单广场", "排行榜", "歌手", "VIP", "欧美", "电音", "情歌", "运动", "跑步",
];

const NE_RADIO_CHIPS: [&str; 7] = [
    "全部", "排行榜", "精品播客", "有声书", "情感", "脱口秀", "知识",
];

const FEATURE_TINTS: [Color; 5] = [
    Color::rgb(138, 30, 86),  // 每日推荐: muted berry
    Color::rgb(96, 72, 52),   // 私人雷达: warm umber
    Color::rgb(52, 68, 86),   // 心动模式: deep slate blue
    Color::rgb(46, 74, 62),   // 私人漫游: muted forest
    Color::rgb(122, 98, 66),  // 相似歌曲: warm bronze
];

const OFFICIAL_TINTS: [Color; 5] = [
    Color::rgb(106, 48, 82),
    Color::rgb(42, 76, 108),
    Color::rgb(68, 62, 76),
    Color::rgb(38, 88, 152),
    Color::rgb(126, 58, 72),
];

fn push_clipped(hits: &mut Vec<HitRegion>, clip: RectF, rect: RectF, action: UiAction) {
    if let Some(r) = intersect_rect(clip, rect) {
        hits.push(HitRegion { rect: r, action });
    }
}

/// Today's local day-of-month (1..=31) for the `每日推荐` calendar badge.
fn current_day_of_month() -> u32 {
    let secs = current_unix_sec() as i64 + 8 * 3600;
    let z = secs.div_euclid(86400) + 719_468;
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    (doy - (153 * mp + 2) / 5 + 1) as u32
}

/// Splits a NetEase toplist `PlatformCard` into `(update_label, top_3_tracks)`.
pub(in crate::app_ui) fn parse_toplist_preview(card: &PlatformCard) -> (String, Vec<String>) {
    let freq = card
        .subtitle
        .split(" · ")
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("官方榜单")
        .to_string();
    let tracks: Vec<String> = card
        .description
        .split(" · ")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .take(3)
        .map(|s| s.to_string())
        .collect();
    (freq, tracks)
}

const NE_GRID_GAP: f32 = 15.0;

/// Playlist covers side by side on a page `w` wide.
fn ne_grid_columns(w: f32) -> usize {
    if w >= 920.0 {
        6
    } else if w >= 720.0 {
        5
    } else if w >= 520.0 {
        4
    } else if w >= 380.0 {
        3
    } else {
        2
    }
}

/// Draws the top-left headphone icon + compact play-count pill on NetEase playlist/podcast covers.
fn draw_play_count_badge(r: &mut D2DRenderer, cover: RectF, play_count: u64) {
    let label = netease_api::format_compact_play_count(play_count);
    let label = i18n::ui_label(&label);
    if label.is_empty() || cover.w < 78.0 {
        return;
    }
    let tw = r.measure_single_line_text_width(&label, 10.6, 600).ceil();
    let pill_w = (tw + 24.0).min(cover.w - 14.0);
    let pill = RectF::new(cover.x + 7.0, cover.y + 7.0, pill_w, 19.0);
    r.fill_rounded_rect(pill, 9.5, Color::rgba(0, 0, 0, 0.46));
    r.draw_icon(
        SfIcon::Headphones,
        RectF::new(pill.x + 5.0, pill.y + 4.0, 11.0, 11.0),
        Color::rgba(255, 255, 255, 0.94),
    );
    r.draw_text_raw(
        &label,
        RectF::new(pill.x + 18.0, pill.y, pill_w - 22.0, pill.h),
        10.5,
        600,
        Color::rgba(255, 255, 255, 0.96),
        TextAlign::Left,
        true,
        false,
    );
}

/// Shades the top of a cover behind a white title, dark enough for a white cover.
fn shade_cover_top(r: &mut D2DRenderer, rect: RectF, text_h: f32) {
    let h = (text_h + 44.0).min(rect.h);
    r.fill_linear_gradient_rect(
        RectF::new(rect.x, rect.y, rect.w, h),
        0.0,
        rect.x,
        rect.y + text_h * 0.7,
        rect.x,
        rect.y + h,
        Color::rgba(0, 0, 0, 0.52),
        Color::rgba(0, 0, 0, 0.0),
    );
}

/// Draws a concise NetEase section heading (`推荐歌单 >`) with optional right-aligned refresh button.
fn draw_ne_heading(
    ui: &mut AppUi,
    r: &mut D2DRenderer,
    area: RectF,
    x0: f32,
    y: f32,
    w: f32,
    title: &str,
    on_click: Option<UiAction>,
    refresh_action: Option<UiAction>,
) -> f32 {
    let tr_title = i18n::ui_label(title);
    let tw = (r.measure_single_line_text_width(&tr_title, 20.0, 700).ceil() + 2.0)
        .min((w - 56.0).max(80.0));
    r.draw_text_raw(
        &tr_title,
        RectF::new(x0, y, tw, 28.0),
        20.0,
        700,
        Theme::text_primary(),
        TextAlign::Left,
        true,
        false,
    );
    if let Some(act) = on_click {
        let link = RectF::new(x0, y - 2.0, tw + 24.0, 32.0);
        let over = ui.mouse_pos.1 >= TOP_BAR_GUARD_H && link.contains(ui.mouse_pos.0, ui.mouse_pos.1);
        let t = ui.eval_hover_alpha(fnv1a_hover_key("ne_hdr", title), over);
        r.draw_icon(
            SfIcon::ChevronRight,
            RectF::new(x0 + tw + 4.0 + if ui.settings.reduce_motion { 0.0 } else { 2.5 * t }, y + 7.5, 14.0, 14.0),
            Theme::text_secondary().lerp(Theme::text_primary(), t),
        );
        push_clipped(&mut ui.hit_regions, area, link, act);
    }
    if let Some(act) = refresh_action {
        let btn = RectF::new(x0 + w - 28.0, y, 28.0, 28.0);
        let over = ui.mouse_pos.1 >= TOP_BAR_GUARD_H && btn.contains(ui.mouse_pos.0, ui.mouse_pos.1);
        let t = ui.eval_hover_alpha(fnv1a_hover_key("ne_ref", title), over);
        if t > 0.01 {
            r.fill_rounded_rect(btn, 14.0, Theme::row_hover().with_alpha(Theme::row_hover().a * t));
        }
        r.draw_icon(
            SfIcon::Refresh,
            btn.inset(6.5, 6.5),
            Theme::text_secondary().lerp(Theme::text_primary(), t),
        );
        push_clipped(&mut ui.hit_regions, area, btn, act);
    }
    y + 36.0
}

/// Derives a short display tag from NetEase `audio_traits` (`超清母带`, `Hi-Res`, `无损`).
fn ne_quality_badge(tr: &AgentTrackInput) -> Option<&'static str> {
    for raw in &tr.audio_traits {
        let low = raw.to_ascii_lowercase();
        if low.contains("jymaster") || raw.contains("母带") {
            return Some("超清母带");
        }
        if low.contains("hires") || low.contains("hi-res") {
            return Some("Hi-Res");
        }
        if low.contains("lossless") || raw.contains("无损") || low.contains("sq") {
            return Some("无损");
        }
    }
    None
}

impl AppUi {
    /// NetEase Cloud Music Home (`推荐`) page matching the official desktop hierarchy:
    /// 5 tall feature cards -> `推荐歌单` 6-col shelf -> `榜单精选` 2-col stacked cards -> remaining shelves.
    pub(in crate::app_ui) fn draw_netease_home_page(
        &mut self,
        r: &mut D2DRenderer,
        x0: f32,
        mut y: f32,
        w: f32,
        sections: &[HomeSection],
    ) -> f32 {
        let area = self.shelves.area;
        let win_h = r.logical_height();
        let revealing = self.begin_page_reveal(r, y);

        let find_sec = |id: &str| sections.iter().find(|s| s.id == id);

        // 1. Top 5 Feature Cards (`每日推荐`, `私人雷达`, `心动模式`, `私人漫游`, `相似歌曲`)
        if let Some(feat) = find_sec("ne-feature-cards") {
            if !feat.items.is_empty() {
                y = self.draw_ne_feature_row(r, win_h, x0, y, w, &feat.items);
                y += 22.0;
            }
        }

        // 2. `推荐歌单 >` 6-col square shelf with headphone play-count badges
        if let Some(pers) = find_sec("ne-personalized-playlists") {
            if !pers.items.is_empty() {
                if y + 28.0 >= 0.0 && y <= win_h {
                    draw_ne_heading(
                        self,
                        r,
                        area,
                        x0,
                        y,
                        w,
                        "推荐歌单",
                        Some(UiAction::Navigate(PageRoute::Browse)),
                        Some(UiAction::RefreshCurrentView),
                    );
                }
                y += 36.0;
                y = self.draw_ne_playlist_grid(r, win_h, x0, y, w, &pers.items, 12, true);
                y += 22.0;
            }
        }

        // 3. `榜单精选 >` 2-col × 3-row horizontal stacked-cover cards
        if let Some(charts) = find_sec("ne-official-charts") {
            if !charts.items.is_empty() {
                if y + 28.0 >= 0.0 && y <= win_h {
                    draw_ne_heading(
                        self,
                        r,
                        area,
                        x0,
                        y,
                        w,
                        "榜单精选",
                        Some(UiAction::SetBrowseCategoryFilter(2)),
                        Some(UiAction::RefreshCurrentView),
                    );
                }
                y += 36.0;
                y = self.draw_ne_toplist_grid(r, area, win_h, x0, y, w, &charts.items, 6);
                y += 28.0;
            }
        }

        // 4. Remaining sections (recent songs, week ranking, new songs, new albums, popular artists)
        // Preserve original indices in `self.home_sections` so `PlayShelfTrack` hits the right shelf.
        y = self.draw_home_sections_page_filtered(
            r,
            x0,
            y,
            w,
            "",
            sections,
            false,
            false,
            |s| {
                !matches!(
                    s.id.as_str(),
                    "ne-feature-cards"
                        | "ne-daily-playlists"
                        | "ne-personalized-playlists"
                        | "ne-official-charts"
                )
            },
        );

        if revealing {
            r.pop_layer();
        }
        y
    }

    /// Play on the left and "•••" on the right at the lower edge of `foot`, as on every other
    /// shelf, and what clicks on the card do. A page opens from `cover`.
    #[allow(clippy::too_many_arguments)]
    fn draw_ne_card_buttons(
        &mut self,
        r: &mut D2DRenderer,
        page: &ShelfPage,
        card: &ShelfCard,
        whole: RectF,
        cover: RectF,
        radius: f32,
        foot: RectF,
        hov_t: f32,
    ) {
        let play = RectF::new(foot.x + 8.0, foot.bottom() - 40.0, 32.0, 32.0);
        let menu = card
            .has_menu()
            .then(|| RectF::new(foot.right() - 40.0, foot.bottom() - 40.0, 32.0, 32.0));
        let current = self.shelf_card_current(card);
        self.draw_card_play_button(r, play, current, hov_t);
        if let Some(menu) = menu {
            self.maybe_record_live_playlist_ctx_anchor(card.id, menu);
            self.draw_card_hover_action_circle(r, menu, SfIcon::MoreDots, 8.0, hov_t);
        }
        let open = card.open_action(cover, radius, None);
        self.push_card_hits(page, card, whole, open, Some(play), menu, current, hov_t);
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_ne_feature_row(
        &mut self,
        r: &mut D2DRenderer,
        win_h: f32,
        x0: f32,
        y: f32,
        w: f32,
        items: &[PlatformCard],
    ) -> f32 {
        let count = items.len().min(5);
        let gap = 14.0f32;
        let cols = if w >= 820.0 {
            count
        } else if w >= 540.0 {
            3
        } else {
            2
        };
        let card_w = (w - gap * (cols.saturating_sub(1) as f32)) / cols.max(1) as f32;
        let card_h = (card_w * 1.12).clamp(160.0, 214.0);
        let caption_h = 54.0f32;
        let radius = 14.0f32;
        let day = current_day_of_month();
        let page = self.shelf_page(r, x0, w, false, false);
        let hover_ok = self.mouse_pos.1 >= TOP_BAR_GUARD_H;

        for (i, card) in items.iter().take(count).enumerate() {
            // A last row with fewer cards shares the width among them.
            let (row, col) = (i / cols, i % cols);
            let in_row = cols.min(count - row * cols) as f32;
            let row_w = (w - gap * (in_row - 1.0)) / in_row;
            let rect = RectF::new(
                x0 + col as f32 * (row_w + gap),
                y + row as f32 * (card_h + 14.0),
                row_w,
                card_h,
            );
            if rect.bottom() < -200.0 || rect.y > win_h + 240.0 {
                continue;
            }
            if let Some(ref url) = card.artwork_url {
                if !url.is_empty() {
                    self.request_artwork_with_priority(r, url, true, rect.bottom() >= 0.0 && rect.y <= win_h);
                }
            }
            if rect.bottom() < 0.0 || rect.y > win_h {
                continue;
            }
            let over = hover_ok && rect.contains(self.mouse_pos.0, self.mouse_pos.1);
            let key = fnv1a_hover_key("ne_feat", &card.id) ^ (i as u64);
            let hov_t = self.eval_hover_alpha(key, over);
            let press = if self.settings.reduce_motion || hov_t <= 0.0 {
                0.0
            } else {
                self.eval_hover_alpha(key ^ 0x5052_4553, over && self.mouse_down)
            };
            let k = 0.012 * press;
            let draw_r = rect.inset(rect.w * k, rect.h * k);
            let tint = FEATURE_TINTS[i % FEATURE_TINTS.len()];
            let base_tint = if Theme::is_light() {
                tint
            } else {
                tint.lerp(Color::rgb(16, 18, 24), 0.25)
            };

            let pushed = r.push_rounded_clip(draw_r, radius);
            r.fill_rect(draw_r, base_tint);
            if let Some(ref url) = card.artwork_url {
                if !url.is_empty() {
                    let cover_r = RectF::new(draw_r.x, draw_r.y, draw_r.w, draw_r.h - caption_h + 8.0);
                    let _ = r.draw_rounded_artwork(url, true, cover_r, 0.0, 1.0)
                        || r.draw_rounded_artwork(url, false, cover_r, 0.0, 1.0);
                }
            }
            shade_cover_top(r, draw_r, 38.0);
            // The cover runs out into the colour behind the caption.
            let cap_r = RectF::new(draw_r.x, draw_r.bottom() - caption_h, draw_r.w, caption_h);
            let fade_y = cap_r.y - 40.0;
            r.fill_linear_gradient_rect(
                RectF::new(draw_r.x, fade_y, draw_r.w, draw_r.bottom() - fade_y),
                0.0,
                draw_r.x,
                fade_y,
                draw_r.x,
                cap_r.y + 6.0,
                base_tint.with_alpha(0.0),
                base_tint,
            );
            if hov_t > 0.01 {
                r.fill_rect(draw_r, Color::rgba(0, 0, 0, 0.14 * hov_t));
            }
            if pushed {
                r.pop_layer();
            }
            r.stroke_rounded_rect_inset(draw_r, radius, Theme::ink(0.10 + 0.10 * hov_t), 0.9);

            // Top badge + title
            let mut tx = draw_r.x + 12.0;
            let badge_kind = card.badge.as_deref().unwrap_or("");
            if badge_kind == "daily" {
                let cal = RectF::new(tx, draw_r.y + 13.0, 20.0, 20.0);
                r.fill_rounded_rect(cal, 5.0, Color::rgba(255, 255, 255, 0.96));
                r.fill_rounded_rect(
                    RectF::new(cal.x, cal.y, cal.w, 5.0),
                    2.0,
                    PlaybackBackend::NetEase.accent_color(),
                );
                r.draw_text_raw(
                    &day.to_string(),
                    RectF::new(cal.x, cal.y + 3.0, cal.w, cal.h - 3.0),
                    10.2,
                    700,
                    base_tint,
                    TextAlign::Center,
                    true,
                    false,
                );
                tx = cal.right() + 7.0;
            } else if badge_kind == "fm" {
                r.draw_icon(
                    SfIcon::Radio,
                    RectF::new(tx, draw_r.y + 14.0, 18.0, 18.0),
                    Color::rgba(255, 255, 255, 0.96),
                );
                tx += 24.0;
            } else if badge_kind == "heartbeat" {
                r.draw_icon(
                    SfIcon::Heartbeat,
                    RectF::new(tx, draw_r.y + 14.0, 18.0, 18.0),
                    Color::rgba(255, 255, 255, 0.96),
                );
                tx += 24.0;
            }
            r.draw_text(
                &card.title,
                RectF::new(tx, draw_r.y + 10.0, (draw_r.right() - tx - 10.0).max(40.0), 26.0),
                15.5,
                700,
                Color::rgba(255, 255, 255, 0.98),
                TextAlign::Left,
                true,
                false,
            );
            // Bottom 2-line subtitle caption
            r.draw_text_wrapped_ellipsis(
                &i18n::ui_label(&card.subtitle),
                RectF::new(draw_r.x + 12.0, cap_r.y + 8.0, draw_r.w - 24.0, 36.0),
                12.0,
                500,
                Color::rgba(255, 255, 255, 0.92),
                TextAlign::Left,
            );

            let foot = RectF::new(draw_r.x, draw_r.y, draw_r.w, draw_r.h - caption_h);
            let item = ShelfItems::Cards(items).get(i);
            self.draw_ne_card_buttons(r, &page, &item, rect, draw_r, radius, foot, hov_t);
        }

        let rows = count.div_ceil(cols.max(1));
        y + rows as f32 * card_h + rows.saturating_sub(1) as f32 * 14.0
    }

    /// Two rows of placeholders where `draw_ne_playlist_grid` will put its cards.
    fn draw_ne_grid_skeleton(&self, r: &mut D2DRenderer, x0: f32, y: f32, w: f32) -> f32 {
        let cols = ne_grid_columns(w);
        let card_w = (w - NE_GRID_GAP * (cols - 1) as f32) / cols as f32;
        let step = card_w + 46.0 + 16.0;
        for i in 0..cols * 2 {
            let (row, col) = (i / cols, i % cols);
            let a = self.skeleton_pulse_alpha(row as f32 * 0.48 + col as f32 * 0.24);
            let x = x0 + col as f32 * (card_w + NE_GRID_GAP);
            let rect = RectF::new(x, y + row as f32 * step, card_w, card_w + 46.0);
            Self::draw_skeleton_card(r, rect, a, row * 5 + col * 3);
        }
        y + 2.0 * step
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_ne_playlist_grid(
        &mut self,
        r: &mut D2DRenderer,
        win_h: f32,
        x0: f32,
        y: f32,
        w: f32,
        items: &[PlatformCard],
        max_items: usize,
        one_row: bool,
    ) -> f32 {
        let gap = NE_GRID_GAP;
        let cols = ne_grid_columns(w);
        let shown = if one_row {
            items.len().min(cols).min(max_items)
        } else {
            items.len().min(max_items)
        };
        let card_w = (w - gap * (cols.saturating_sub(1) as f32)) / cols.max(1) as f32;
        let card_h = card_w + 46.0;
        let radius = 12.0f32;
        let page = self.shelf_page(r, x0, w, false, false);
        let hover_ok = self.mouse_pos.1 >= TOP_BAR_GUARD_H;

        for (i, card) in items.iter().take(shown).enumerate() {
            let rect = RectF::new(
                x0 + (i % cols) as f32 * (card_w + gap),
                y + (i / cols) as f32 * (card_h + 16.0),
                card_w,
                card_h,
            );
            let cover = RectF::new(rect.x, rect.y, rect.w, rect.w);
            if rect.bottom() < -200.0 || rect.y > win_h + 240.0 {
                continue;
            }
            if let Some(ref url) = card.artwork_url {
                if !url.is_empty() {
                    self.request_artwork_with_priority(r, url, false, rect.bottom() >= 0.0 && rect.y <= win_h);
                }
            }
            if rect.bottom() < 0.0 || rect.y > win_h {
                continue;
            }
            let over = hover_ok && rect.contains(self.mouse_pos.0, self.mouse_pos.1);
            let key = fnv1a_hover_key("ne_pl", &card.id) ^ ((i as u64) << 20);
            let hov_t = self.eval_hover_alpha(key, over);
            let press = if self.settings.reduce_motion || hov_t <= 0.0 {
                0.0
            } else {
                self.eval_hover_alpha(key ^ 0x41, over && self.mouse_down)
            };
            let art = cover.inset(cover.w * 0.012 * press, cover.h * 0.012 * press);
            let drew = card
                .artwork_url
                .as_deref()
                .filter(|u| !u.is_empty())
                .is_some_and(|u| r.draw_rounded_artwork(u, false, art, radius, 1.0));
            if !drew {
                r.fill_rounded_rect(art, radius, Theme::bg_elevated());
                let s = art.w * 0.30;
                r.draw_icon(
                    SfIcon::MusicNote,
                    RectF::new(art.center_x() - s * 0.5, art.center_y() - s * 0.5, s, s),
                    Theme::text_muted(),
                );
            }
            if hov_t > 0.01 {
                r.fill_rounded_rect(art, radius, Color::rgba(0, 0, 0, 0.14 * hov_t));
            }
            r.stroke_rounded_rect_inset(art, radius, Theme::ink(0.08 + 0.08 * hov_t), 0.9);
            if let Some(pc) = card.play_count.filter(|&v| v > 0) {
                draw_play_count_badge(r, art, pc);
            }
            r.draw_text_wrapped_ellipsis(
                &card.title,
                RectF::new(cover.x, cover.bottom() + 7.0, cover.w, 38.0),
                12.6,
                500,
                Theme::text_primary(),
                TextAlign::Left,
            );
            let item = ShelfItems::Cards(items).get(i);
            self.draw_ne_card_buttons(r, &page, &item, rect, cover, radius, art, hov_t);
        }

        let rows = shown.div_ceil(cols.max(1));
        y + rows as f32 * card_h + rows.saturating_sub(1) as f32 * 16.0
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_ne_toplist_grid(
        &mut self,
        r: &mut D2DRenderer,
        area: RectF,
        win_h: f32,
        x0: f32,
        y: f32,
        w: f32,
        items: &[PlatformCard],
        max_items: usize,
    ) -> f32 {
        let gap = 16.0f32;
        let cols: usize = if w >= 720.0 { 2 } else { 1 };
        let card_w = (w - gap * (cols.saturating_sub(1) as f32)) / cols.max(1) as f32;
        let card_h = 148.0f32;
        let radius = 14.0f32;
        let hover_ok = self.mouse_pos.1 >= TOP_BAR_GUARD_H;
        let shown = items.len().min(max_items);

        for (i, card) in items.iter().take(shown).enumerate() {
            let rect = RectF::new(
                x0 + (i % cols) as f32 * (card_w + gap),
                y + (i / cols) as f32 * (card_h + 14.0),
                card_w,
                card_h,
            );
            if rect.bottom() < -120.0 || rect.y > win_h + 160.0 {
                continue;
            }
            if let Some(ref url) = card.artwork_url {
                if !url.is_empty() {
                    self.request_artwork_with_priority(r, url, false, rect.bottom() >= 0.0 && rect.y <= win_h);
                }
            }
            if rect.bottom() < 0.0 || rect.y > win_h {
                continue;
            }
            let over = hover_ok && rect.contains(self.mouse_pos.0, self.mouse_pos.1);
            let hov_t = self.eval_hover_alpha(fnv1a_hover_key("ne_top", &card.id) ^ (i as u64), over);
            let surface = Theme::bg_elevated().lerp(Theme::row_hover(), 0.55 * hov_t);
            r.fill_rounded_rect(rect, radius, surface);
            r.stroke_rounded_rect_inset(rect, radius, Theme::separator(), 0.9);

            let (freq, tracks) = parse_toplist_preview(card);
            let title_w = (rect.w * 0.62).max(100.0);
            let freq_w = (rect.w - 44.0 - title_w).max(104.0);
            r.draw_text(
                &card.title,
                RectF::new(rect.x + 18.0, rect.y + 13.0, title_w, 24.0),
                16.2,
                700,
                Theme::text_primary(),
                TextAlign::Left,
                true,
                false,
            );
            r.draw_text(
                &freq,
                RectF::new(rect.right() - 18.0 - freq_w, rect.y + 15.0, freq_w, 20.0),
                11.4,
                400,
                Theme::text_muted(),
                TextAlign::Right,
                true,
                false,
            );

            // Stacked cover art on the left (front cover + 2 offset backing layers)
            let cover_dim = 82.0f32;
            let cx = rect.x + 18.0;
            let cy = rect.y + 49.0;
            r.fill_rounded_rect(
                RectF::new(cx + 22.0, cy + 12.0, cover_dim - 14.0, cover_dim - 24.0),
                8.0,
                Theme::ink(if Theme::is_light() { 0.14 } else { 0.18 }),
            );
            r.fill_rounded_rect(
                RectF::new(cx + 12.0, cy + 6.0, cover_dim - 6.0, cover_dim - 12.0),
                9.0,
                Theme::ink(if Theme::is_light() { 0.22 } else { 0.26 }),
            );
            let art = RectF::new(cx, cy, cover_dim, cover_dim);
            let drew = card
                .artwork_url
                .as_deref()
                .filter(|u| !u.is_empty())
                .is_some_and(|u| r.draw_rounded_artwork(u, false, art, 10.0, 1.0));
            if !drew {
                r.fill_rounded_rect(art, 10.0, Theme::accent().with_alpha(0.24));
                r.draw_icon(SfIcon::Albums, art.inset(22.0, 22.0), Theme::accent());
            }
            r.stroke_rounded_rect_inset(art, 10.0, Theme::ink(0.10), 0.8);
            let play = RectF::new(art.center_x() - 16.0, art.center_y() - 16.0, 32.0, 32.0);
            self.draw_card_hover_action_circle(r, play, SfIcon::Play, 8.5, hov_t);

            // Top-3 numbered tracks
            let list_x = cx + cover_dim + 24.0;
            let list_w = (rect.right() - list_x - 18.0).max(80.0);
            for (ti, line) in tracks.iter().enumerate() {
                let ly = cy + 6.0 + ti as f32 * 26.0;
                let cleaned = line
                    .strip_prefix(&format!("{}. ", ti + 1))
                    .unwrap_or(line.as_str());
                let (song, artist) = cleaned.split_once(" - ").unwrap_or((cleaned, ""));
                r.draw_text_raw(
                    &(ti + 1).to_string(),
                    RectF::new(list_x, ly, 16.0, 20.0),
                    12.6,
                    700,
                    Theme::text_primary(),
                    TextAlign::Left,
                    true,
                    false,
                );
                let song_w = r.measure_single_line_text_width(song, 12.6, 500).ceil().min(list_w - 22.0);
                r.draw_text_raw(
                    song,
                    RectF::new(list_x + 18.0, ly, song_w, 20.0),
                    12.6,
                    500,
                    Theme::text_primary(),
                    TextAlign::Left,
                    true,
                    false,
                );
                if !artist.is_empty() && list_w - 22.0 - song_w > 26.0 {
                    r.draw_text_raw(
                        &format!(" - {artist}"),
                        RectF::new(list_x + 18.0 + song_w, ly, list_w - 18.0 - song_w, 20.0),
                        12.0,
                        400,
                        Theme::text_muted(),
                        TextAlign::Left,
                        true,
                        false,
                    );
                }
            }

            let open = UiAction::OpenContainerFromCard {
                kind: card.kind.clone(),
                id: card.id.clone(),
                title_hint: card.title.clone(),
                artwork_url: card.artwork_url.clone(),
                motion_video_url: None,
                card_rect: art,
                card_radius: 10.0,
            };
            push_clipped(&mut self.hit_regions, area, rect, open);
            push_clipped(
                &mut self.hit_regions,
                area,
                play,
                UiAction::PlayContainer {
                    kind: card.kind.clone(),
                    id: card.id.clone(),
                    shuffle: false,
                },
            );
        }

        let rows = shown.div_ceil(cols.max(1));
        y + rows as f32 * card_h + rows.saturating_sub(1) as f32 * 14.0
    }

    /// NetEase Browse (`精选`) page with category tabs, `官方歌单`, 2-col `最新音乐`, and podcasts.
    pub(in crate::app_ui) fn draw_netease_browse_page(
        &mut self,
        r: &mut D2DRenderer,
        x0: f32,
        mut y: f32,
        w: f32,
        sections: &[HomeSection],
    ) -> f32 {
        let area = self.shelves.area;
        let win_h = r.logical_height();
        let active_tab = (self.browse_category_filter as usize).min(NE_BROWSE_TABS.len() - 1);
        let hover_ok = self.mouse_pos.1 >= TOP_BAR_GUARD_H;

        // Horizontal category tab strip with accent underline
        let mut tx = x0;
        for (idx, lbl) in NE_BROWSE_TABS.iter().enumerate() {
            let tr = i18n::ui_label(lbl);
            let sel = idx == active_tab;
            let tw = (r.measure_single_line_text_width(&tr, 14.5, if sel { 700 } else { 500 }).ceil() + 18.0).max(46.0);
            if tx + tw > x0 + w && tx > x0 {
                tx = x0;
                y += 36.0;
            }
            let tab_r = RectF::new(tx, y, tw, 32.0);
            let over = hover_ok && tab_r.contains(self.mouse_pos.0, self.mouse_pos.1);
            let t = self.eval_hover_alpha(fnv1a_hover_key("ne_btab", lbl), over);
            r.draw_text_raw(
                &tr,
                tab_r,
                14.5,
                if sel { 700 } else { 500 },
                if sel {
                    Theme::text_primary()
                } else {
                    Theme::text_secondary().lerp(Theme::text_primary(), t)
                },
                TextAlign::Center,
                true,
                false,
            );
            if sel {
                let uw = 20.0f32.min(tw - 12.0);
                r.fill_rounded_rect(
                    RectF::new(tab_r.center_x() - uw * 0.5, tab_r.bottom() - 2.0, uw, 3.0),
                    1.5,
                    Theme::accent(),
                );
            }
            push_clipped(&mut self.hit_regions, area, tab_r, UiAction::SetBrowseCategoryFilter(idx as u8));
            tx += tw + 8.0;
        }
        y += 46.0;

        let revealing = self.begin_page_reveal(r, y);
        let find_sec = |id: &str| sections.iter().find(|s| s.id == id);
        let content_y = y;

        match active_tab {
            0 => {
                // `精选`: 官方歌单 -> 最新音乐 (2-col) -> 精选播客节目 -> 热门播客
                if let Some(off) = find_sec("ne-browse-official-playlists") {
                    if !off.items.is_empty() {
                        y = draw_ne_heading(self, r, area, x0, y, w, "官方歌单", Some(UiAction::SetBrowseCategoryFilter(1)), None);
                        y = self.draw_ne_official_row(r, win_h, x0, y, w, &off.items);
                        y += 28.0;
                    }
                }
                if let Some(ns) = find_sec("ne-browse-new-songs") {
                    if !ns.tracks.is_empty() {
                        y = draw_ne_heading(self, r, area, x0, y, w, "最新音乐", None, None);
                        y = self.draw_ne_two_col_tracks(r, area, win_h, x0, y, w, &ns.tracks, 6);
                        y += 28.0;
                    }
                }
                if let Some(dp) = find_sec("ne-browse-djprograms") {
                    if !dp.items.is_empty() {
                        let tracks: Vec<AgentTrackInput> = dp.items.iter().filter_map(|c| c.track_input.clone()).collect();
                        if !tracks.is_empty() {
                            y = draw_ne_heading(self, r, area, x0, y, w, "精选播客节目", Some(UiAction::Navigate(PageRoute::Radio)), None);
                            y = self.draw_ne_two_col_tracks(r, area, win_h, x0, y, w, &tracks, 6);
                            y += 28.0;
                        }
                    }
                }
                if let Some(pod) = find_sec("ne-browse-podcasts") {
                    if !pod.items.is_empty() {
                        y = draw_ne_heading(self, r, area, x0, y, w, "热门播客", Some(UiAction::Navigate(PageRoute::Radio)), None);
                        y = self.draw_ne_playlist_grid(r, win_h, x0, y, w, &pod.items, 12, false);
                        y += 24.0;
                    }
                }
            }
            1 => {
                // `歌单广场`
                for (id, title) in [
                    ("ne-browse-hq-playlists", "精品歌单"),
                    ("ne-browse-hot-playlists", "网友精选碟 · 歌单广场"),
                ] {
                    if let Some(sec) = find_sec(id) {
                        if !sec.items.is_empty() {
                            y = draw_ne_heading(self, r, area, x0, y, w, title, None, None);
                            y = self.draw_ne_playlist_grid(r, win_h, x0, y, w, &sec.items, 12, false);
                            y += 26.0;
                        }
                    }
                }
            }
            2 => {
                // `排行榜`
                if let Some(charts) = find_sec("ne-browse-all-charts") {
                    if !charts.items.is_empty() {
                        y = draw_ne_heading(self, r, area, x0, y, w, "官方榜单", None, None);
                        y = self.draw_ne_toplist_grid(r, area, win_h, x0, y, w, &charts.items, 6);
                        y += 28.0;
                        if charts.items.len() > 6 {
                            y = draw_ne_heading(self, r, area, x0, y, w, "全部排行榜", None, None);
                            y = self.draw_ne_playlist_grid(r, win_h, x0, y, w, &charts.items[6..], 24, false);
                            y += 24.0;
                        }
                    }
                }
            }
            3 => {
                // `歌手`
                y = self.draw_home_sections_page_filtered(
                    r,
                    x0,
                    y,
                    w,
                    "",
                    sections,
                    false,
                    true,
                    |s| s.id == "ne-browse-artists",
                );
            }
            _ => {
                // Category playlists (`VIP`, `欧美`, `电音`, `情歌`, `运动`, `跑步`)
                // An empty list is still loading; a category that failed has no entry.
                let cat = NE_BROWSE_TABS[active_tab];
                if let Some(cards) = self.ne_browse_cat_cards.get(cat).cloned() {
                    y = draw_ne_heading(self, r, area, x0, y, w, cat, None, None);
                    if cards.is_empty() {
                        y = self.draw_ne_grid_skeleton(r, x0, y, w);
                    } else {
                        y = self.draw_ne_playlist_grid(r, win_h, x0, y, w, &cards, 24, false);
                        y += 24.0;
                    }
                }
            }
        }
        if y <= content_y {
            let retry = if active_tab >= 4 {
                UiAction::SetBrowseCategoryFilter(active_tab as u8)
            } else {
                UiAction::RefreshCurrentView
            };
            y = self.draw_load_failed_notice(r, x0, y, w, retry);
        }

        if revealing {
            r.pop_layer();
        }
        y
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_ne_official_row(
        &mut self,
        r: &mut D2DRenderer,
        win_h: f32,
        x0: f32,
        y: f32,
        w: f32,
        items: &[PlatformCard],
    ) -> f32 {
        let gap = 14.0f32;
        let cols = if w >= 860.0 {
            5
        } else if w >= 600.0 {
            3
        } else {
            2
        };
        let shown = items.len().min(cols);
        let page = self.shelf_page(r, x0, w, false, false);
        let card_w = (w - gap * (cols.saturating_sub(1) as f32)) / cols.max(1) as f32;
        let card_h = (card_w * 1.12).clamp(160.0, 214.0);
        let radius = 14.0f32;
        let hover_ok = self.mouse_pos.1 >= TOP_BAR_GUARD_H;

        for (i, card) in items.iter().take(shown).enumerate() {
            let rect = RectF::new(x0 + i as f32 * (card_w + gap), y, card_w, card_h);
            if let Some(ref url) = card.artwork_url {
                if !url.is_empty() {
                    self.request_artwork_with_priority(r, url, true, rect.bottom() >= 0.0 && rect.y <= win_h);
                }
            }
            if rect.bottom() < 0.0 || rect.y > win_h {
                continue;
            }
            let over = hover_ok && rect.contains(self.mouse_pos.0, self.mouse_pos.1);
            let hov_t = self.eval_hover_alpha(fnv1a_hover_key("ne_off", &card.id) ^ (i as u64), over);
            let tint = OFFICIAL_TINTS[i % OFFICIAL_TINTS.len()];
            let pushed = r.push_rounded_clip(rect, radius);
            r.fill_rect(rect, tint);
            if let Some(ref url) = card.artwork_url {
                if !url.is_empty() {
                    let _ = r.draw_rounded_artwork(url, true, rect, 0.0, 1.0)
                        || r.draw_rounded_artwork(url, false, rect, 0.0, 1.0);
                }
            }
            // The shade is full where the title starts, so it reads on any cover.
            let scrim_top = rect.bottom() - 100.0;
            r.fill_linear_gradient_rect(
                RectF::new(rect.x, scrim_top, rect.w, rect.bottom() - scrim_top),
                0.0,
                rect.x,
                scrim_top,
                rect.x,
                rect.bottom() - 46.0,
                tint.with_alpha(0.0),
                tint.with_alpha(0.90),
            );
            if hov_t > 0.01 {
                r.fill_rect(rect, Color::rgba(0, 0, 0, 0.12 * hov_t));
            }
            if pushed {
                r.pop_layer();
            }
            r.stroke_rounded_rect_inset(rect, radius, Theme::ink(0.10 + 0.08 * hov_t), 0.9);
            if let Some(pc) = card.play_count.filter(|&v| v > 0) {
                draw_play_count_badge(r, rect, pc);
            }
            r.draw_text_wrapped_ellipsis(
                &card.title,
                RectF::new(rect.x + 12.0, rect.bottom() - 48.0, rect.w - 24.0, 38.0),
                12.6,
                600,
                Color::rgba(255, 255, 255, 0.96),
                TextAlign::Left,
            );
            let foot = RectF::new(rect.x, rect.y, rect.w, rect.h - 50.0);
            let item = ShelfItems::Cards(items).get(i);
            self.draw_ne_card_buttons(r, &page, &item, rect, rect, radius, foot, hov_t);
        }
        y + card_h
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_ne_two_col_tracks(
        &mut self,
        r: &mut D2DRenderer,
        area: RectF,
        win_h: f32,
        x0: f32,
        y: f32,
        w: f32,
        tracks: &[AgentTrackInput],
        max_items: usize,
    ) -> f32 {
        let gap = 18.0f32;
        let cols: usize = if w >= 660.0 { 2 } else { 1 };
        let col_w = (w - gap * (cols.saturating_sub(1) as f32)) / cols.max(1) as f32;
        let row_h = 64.0f32;
        let shown = tracks.len().min(max_items);
        let hover_ok = self.mouse_pos.1 >= TOP_BAR_GUARD_H;
        let accent = Theme::accent();

        for (i, tr) in tracks.iter().take(shown).enumerate() {
            let rect = RectF::new(
                x0 + (i % cols) as f32 * (col_w + gap),
                y + (i / cols) as f32 * (row_h + 6.0),
                col_w,
                row_h,
            );
            if rect.bottom() < -80.0 || rect.y > win_h + 120.0 {
                continue;
            }
            if let Some(ref url) = tr.artwork_url {
                if !url.is_empty() {
                    self.request_artwork_with_priority(r, url, false, rect.bottom() >= 0.0 && rect.y <= win_h);
                }
            }
            if rect.bottom() < 0.0 || rect.y > win_h {
                continue;
            }
            let over = hover_ok && rect.contains(self.mouse_pos.0, self.mouse_pos.1);
            let hov_t = self.eval_hover_alpha(fnv1a_hover_key("ne_ns", &tr.id) ^ (i as u64), over);
            if hov_t > 0.01 {
                r.fill_rounded_rect(rect, 10.0, Theme::row_hover().with_alpha(Theme::row_hover().a * hov_t));
            }
            let art = RectF::new(rect.x + 6.0, rect.y + 6.0, 52.0, 52.0);
            let current = self.current_track_state(tr);
            self.draw_row_cover(r, tr.artwork_url.as_deref().unwrap_or(""), art, current, hov_t);
            let tx = art.right() + 12.0;
            let tw = (rect.right() - tx - 38.0).max(60.0);
            r.draw_text_raw(
                &tr.name,
                RectF::new(tx, rect.y + 10.0, tw, 21.0),
                13.8,
                600,
                if current.is_some() { Theme::accent_ink() } else { Theme::text_primary() },
                TextAlign::Left,
                true,
                false,
            );
            let mut sub_x = tx;
            if let Some(qtag) = ne_quality_badge(tr) {
                let qw = r.measure_single_line_text_width(&i18n::ui_label(qtag), 10.0, 600).ceil() + 8.0;
                let pill = RectF::new(sub_x, rect.y + 34.0, qw, 16.0);
                let gold = if Theme::is_light() {
                    Color::rgb(176, 114, 18)
                } else {
                    Color::rgb(240, 194, 104)
                };
                r.stroke_rounded_rect_inset(pill, 4.0, gold.with_alpha(0.65), 0.8);
                r.draw_text(
                    qtag,
                    pill,
                    10.0,
                    600,
                    gold,
                    TextAlign::Center,
                    true,
                    false,
                );
                sub_x = pill.right() + 6.0;
            }
            r.draw_text_raw(
                &tr.artist_name,
                RectF::new(sub_x, rect.y + 33.0, (rect.right() - sub_x - 38.0).max(40.0), 18.0),
                12.0,
                400,
                Theme::text_secondary(),
                TextAlign::Left,
                true,
                false,
            );
            // The song stays below, where a right click looks for it.
            push_clipped(&mut self.hit_regions, area, rect, UiAction::PlaySingleTrack(tr.clone()));
            if current.is_some() {
                push_clipped(&mut self.hit_regions, area, rect, UiAction::TogglePlayPause);
            }
            self.draw_row_menu_button(r, area, rect, hov_t, accent, || Some((tr.id.as_str(), tr.clone())));
        }

        let rows = shown.div_ceil(cols.max(1));
        y + rows as f32 * (row_h + 6.0)
    }

    /// NetEase Radio/Podcast (`播客`) page: two shelves side by side, pill category chips and a
    /// `猜你喜欢` grid.
    pub(in crate::app_ui) fn draw_netease_radio_page(
        &mut self,
        r: &mut D2DRenderer,
        x0: f32,
        mut y: f32,
        w: f32,
        shelves: &[EditorialShelf],
    ) -> f32 {
        let area = self.shelves.area;
        let win_h = r.logical_height();
        let hover_ok = self.mouse_pos.1 >= TOP_BAR_GUARD_H;

        let to_platform = |items: &[am_api::EditorialItem]| -> Vec<PlatformCard> {
            items.iter().cloned().map(PlatformCard::from_editorial_item).collect()
        };
        let first_cards = shelves.first().map(|s| to_platform(&s.items)).unwrap_or_default();
        let second_cards = shelves.get(1).map(|s| to_platform(&s.items)).unwrap_or_default();

        // The first items of both shelves side by side, under their own names.
        const BOX_ITEMS: usize = 4;
        if !first_cards.is_empty() || !second_cards.is_empty() {
            let page = self.shelf_page(r, x0, w, false, false);
            let cols: usize = if w >= 780.0 { 2 } else { 1 };
            let gap = 16.0f32;
            let inner_gap = 12.0f32;
            let box_w = (w - gap * (cols.saturating_sub(1) as f32)) / cols.max(1) as f32;
            let mini_w = (box_w - 32.0 - inner_gap * (BOX_ITEMS - 1) as f32) / BOX_ITEMS as f32;
            let box_h = 44.0 + mini_w + 52.0;
            let boxes = shelves.iter().zip([&first_cards, &second_cards]).filter(|(_, c)| !c.is_empty());
            let mut slots = 0usize;
            for (bi, (shelf, items)) in boxes.enumerate() {
                slots = bi + 1;
                let br = RectF::new(
                    x0 + (bi % cols) as f32 * (box_w + gap),
                    y + (bi / cols) as f32 * (box_h + 14.0),
                    box_w,
                    box_h,
                );
                r.fill_rounded_rect(br, 14.0, Theme::bg_elevated());
                r.stroke_rounded_rect_inset(br, 14.0, Theme::separator(), 0.9);
                let text_w = br.w - 32.0;
                let title_w = (r
                    .measure_single_line_text_width(&i18n::translate_ui_text(&shelf.title), 15.0, 700)
                    .ceil()
                    + 2.0)
                    .min(text_w);
                r.draw_text(
                    &shelf.title,
                    RectF::new(br.x + 16.0, br.y + 11.0, title_w, 24.0),
                    15.0,
                    700,
                    Theme::text_primary(),
                    TextAlign::Left,
                    true,
                    false,
                );
                if text_w - title_w > 90.0 {
                    r.draw_text(
                        &shelf.subtitle,
                        RectF::new(br.x + 26.0 + title_w, br.y + 12.0, text_w - title_w - 10.0, 24.0),
                        12.0,
                        400,
                        Theme::text_secondary(),
                        TextAlign::Left,
                        true,
                        false,
                    );
                }
                for (mi, card) in items.iter().take(BOX_ITEMS).enumerate() {
                    let cover =
                        RectF::new(br.x + 16.0 + mi as f32 * (mini_w + inner_gap), br.y + 44.0, mini_w, mini_w);
                    let whole = RectF::new(cover.x, cover.y, cover.w, cover.h + 44.0);
                    let over = hover_ok && whole.contains(self.mouse_pos.0, self.mouse_pos.1);
                    let key = fnv1a_hover_key("ne_rbox", &card.id) ^ (bi as u64);
                    let hov_t = self.eval_hover_alpha(key, over);
                    let press = if self.settings.reduce_motion || hov_t <= 0.0 {
                        0.0
                    } else {
                        self.eval_hover_alpha(key ^ 0x41, over && self.mouse_down)
                    };
                    let art = cover.inset(cover.w * 0.012 * press, cover.h * 0.012 * press);
                    let url = card.artwork_url.as_deref().unwrap_or("");
                    if !url.is_empty() {
                        let in_view = cover.bottom() >= 0.0 && cover.y <= win_h;
                        self.request_artwork_with_priority(r, url, false, in_view);
                    }
                    if url.is_empty() || !r.draw_rounded_artwork(url, false, art, 10.0, 1.0) {
                        r.fill_rounded_rect(art, 10.0, Theme::control_fill());
                        r.draw_icon(SfIcon::MusicNote, art.inset(art.w * 0.35, art.h * 0.35), Theme::text_muted());
                    }
                    if hov_t > 0.01 {
                        r.fill_rounded_rect(art, 10.0, Color::rgba(0, 0, 0, 0.14 * hov_t));
                    }
                    r.stroke_rounded_rect_inset(art, 10.0, Theme::ink(0.08 + 0.08 * hov_t), 0.9);
                    let item = ShelfItems::Cards(items).get(mi);
                    let current = self.shelf_card_current(&item);
                    let name = RectF::new(cover.x, cover.bottom() + 6.0, cover.w, 32.0);
                    let color = if current.is_some() { Theme::accent_ink() } else { Theme::text_primary() };
                    let title = i18n::translate_ui_text(&card.title);
                    r.draw_text_wrapped_ellipsis(&title, name, 12.0, 500, color, TextAlign::Left);
                    self.draw_ne_card_buttons(r, &page, &item, whole, cover, 10.0, art, hov_t);
                }
            }
            let rows = slots.div_ceil(cols);
            y += rows as f32 * box_h + rows.saturating_sub(1) as f32 * 14.0 + 18.0;
        }

        // Category pill chips
        let mut px = x0;
        for (idx, chip) in NE_RADIO_CHIPS.iter().enumerate() {
            let tr = i18n::ui_label(chip);
            let pw = (r.measure_single_line_text_width(&tr, 12.6, 500).ceil() + 28.0).max(68.0);
            if px + pw > x0 + w && px > x0 {
                px = x0;
                y += 40.0;
            }
            let pill = RectF::new(px, y, pw, 32.0);
            let over = hover_ok && pill.contains(self.mouse_pos.0, self.mouse_pos.1);
            let t = self.eval_hover_alpha(fnv1a_hover_key("ne_rchip", chip), over);
            r.fill_rounded_rect(pill, 16.0, Theme::bg_elevated().lerp(Theme::control_fill_hover(), t));
            r.stroke_rounded_rect_inset(pill, 16.0, Theme::separator(), 0.8);
            r.draw_text_raw(
                &tr,
                pill,
                12.6,
                500,
                Theme::text_primary(),
                TextAlign::Center,
                true,
                false,
            );
            push_clipped(
                &mut self.hit_regions,
                area,
                pill,
                match idx {
                    0 => UiAction::SetBrowseCategoryFilter(0),
                    1 => UiAction::SetBrowseCategoryFilter(2),
                    _ => UiAction::RunSearchQuery(tr.into_owned()),
                },
            );
            px += pw + 10.0;
        }
        y += 48.0;

        // `猜你喜欢`: what the boxes above had no room for.
        let mut combined: Vec<PlatformCard> = Vec::new();
        for c in [second_cards, first_cards].into_iter().flat_map(|cards| cards.into_iter().skip(BOX_ITEMS)) {
            if !combined.iter().any(|x| x.id == c.id) {
                combined.push(c);
            }
        }
        if !combined.is_empty() {
            y = draw_ne_heading(self, r, area, x0, y, w, "猜你喜欢", None, Some(UiAction::RefreshCurrentView));
            y = self.draw_ne_playlist_grid(r, win_h, x0, y, w, &combined, 12, false);
            y += 24.0;
        }
        y
    }
}
