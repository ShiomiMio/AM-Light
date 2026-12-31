//! The search field above the search page, and the completions below it while typing.

use super::detail_parts::widest_gap;
use super::*;

/// Height of the field at the top of the page. In the top bar it is as high as the buttons there.
const REST_H: f32 = 44.0;
const REST_DY: f32 = 6.0;
/// What the page leaves free for the field and the gap below it.
pub(in crate::app_ui) const FIELD_SPACE: f32 = REST_DY + REST_H + 18.0;

const MAX_ROWS: usize = 6;
const ROW_H: f32 = 36.0;
const PAD: f32 = 7.0;
const MAX_ANSWERS: usize = 64;

const VK_UP: u16 = 0x26;
const VK_DOWN: u16 = 0x28;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app_ui) struct Suggestion {
    pub text: String,
    /// Searched for before.
    pub recent: bool,
}

#[derive(Default)]
pub(in crate::app_ui) struct Suggestions {
    pub rows: Vec<Suggestion>,
    /// Row chosen with the arrow keys.
    pub chosen: Option<usize>,
    /// Put away with Enter or Esc until the text changes.
    dismissed: bool,
    /// Where they were drawn in the last frame.
    pub rect: RectF,
    /// The latest answer; it stands in while the one for the new text is on its way.
    last: Vec<String>,
    answers: HashMap<String, Vec<String>>,
    task: Option<tokio::task::AbortHandle>,
}

fn starts_with_icase(text: &str, start: &str) -> bool {
    text.get(..start.len()).is_some_and(|head| head.eq_ignore_ascii_case(start))
}

/// Up to two earlier searches, then what the service proposes, then names that begin like the
/// text. Never the text itself, and nothing twice.
fn pick_suggestions<'a>(
    query: &str,
    recent: &[String],
    proposed: &'a [String],
    names: impl Iterator<Item = &'a str>,
) -> Vec<Suggestion> {
    let query = query.trim();
    let mut rows: Vec<Suggestion> = Vec::new();
    if query.is_empty() {
        return rows;
    }
    let mut seen = vec![query.to_lowercase()];
    let mut add = |rows: &mut Vec<Suggestion>, text: &str, recent: bool| {
        let text = text.trim();
        let key = text.to_lowercase();
        if !text.is_empty() && !seen.contains(&key) {
            seen.push(key);
            rows.push(Suggestion { text: text.to_string(), recent });
        }
    };
    for text in recent.iter().filter(|t| starts_with_icase(t, query)) {
        if rows.len() < 2 {
            add(&mut rows, text, true);
        }
    }
    for text in proposed.iter().map(String::as_str).chain(names.filter(|n| starts_with_icase(n, query))) {
        if rows.len() >= MAX_ROWS {
            break;
        }
        add(&mut rows, text, false);
    }
    rows
}

/// Splits a completion into what was typed and what is new, as `(before, typed, after)`.
fn split_match<'a>(text: &'a str, query: &str) -> (&'a str, &'a str, &'a str) {
    let query = query.trim();
    let at = (0..text.len())
        .filter(|&i| text.is_char_boundary(i))
        .find(|&i| !query.is_empty() && starts_with_icase(&text[i..], query));
    match at {
        Some(i) => (&text[..i], &text[i..i + query.len()], &text[i + query.len()..]),
        None => (text, "", ""),
    }
}

/// `terms` of Apple's search hints.
fn parse_am_hints(json: &Value) -> Vec<String> {
    let terms = json.pointer("/results/terms").and_then(Value::as_array);
    terms.into_iter().flatten().filter_map(|t| t.as_str().map(str::to_string)).collect()
}

/// The field between its place on the page and the gap `(left, right)` in the top bar, which begins
/// at `top` and is `btn_h` high.
fn docked_field(rest: RectF, scroll: f32, gap: (f32, f32), top: f32, btn_h: f32) -> RectF {
    let scroll = scroll.max(0.0);
    let (from_y, to_y) = (rest.center_y(), top + btn_h * 0.5);
    let t = (scroll / (from_y - to_y).max(1.0)).min(1.0);
    let h = rest.h + (btn_h - rest.h) * t;
    // Narrow enough before it reaches the buttons.
    let s = (scroll / (rest.y - top - btn_h).max(1.0)).min(1.0);
    let room = (gap.1 - gap.0).max(120.0);
    let dock_w = rest.w.min(room);
    let dock_x = rest.x.max(gap.0).min(gap.0 + room - dock_w).max(gap.0);
    let w = rest.w + (dock_w - rest.w) * s;
    let x = rest.x + (dock_x - rest.x) * s;
    let y = from_y + (to_y - from_y) * t - h * 0.5;
    RectF::new(x, y, w, h)
}

/// The page a pasted share link stands for, as `(kind, id)`.
fn page_behind_link(text: &str, backend: PlaybackBackend) -> Option<(&'static str, String)> {
    let link = text[text.find("http")?..].split_whitespace().next()?;
    let link = url::Url::parse(link).ok()?;
    let host = link.host_str()?;
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if backend.is_apple_music() && host.ends_with("music.apple.com") {
        // /us/album/name/123, where the name may be missing.
        let parts: Vec<&str> = link.path_segments()?.filter(|s| !s.is_empty()).collect();
        let id = parts.last()?.to_string();
        return match *parts.iter().find(|p| matches!(**p, "album" | "artist" | "playlist"))? {
            "album" if digits(&id) => Some(("albums", id)),
            "artist" if digits(&id) => Some(("artists", id)),
            "playlist" if id.starts_with("pl.") => Some(("playlists", id)),
            _ => None,
        };
    }
    if backend == PlaybackBackend::NetEase && host.ends_with("music.163.com") {
        // The desktop site keeps the page behind a "#": /#/playlist?id=123.
        let inner = link.fragment().filter(|f| f.starts_with('/')).map(|f| format!("https://{host}{f}"));
        let link = match inner {
            Some(inner) => url::Url::parse(&inner).ok()?,
            None => link,
        };
        let mut parts = link.path_segments()?.skip_while(|p| matches!(*p, "" | "m"));
        let kind = match parts.next()? {
            "playlist" => "ne-playlist",
            "album" => "ne-album",
            "artist" => "ne-artist",
            _ => return None,
        };
        let id = link
            .query_pairs()
            .find(|(k, _)| k == "id")
            .map(|(_, v)| v.into_owned())
            .or_else(|| parts.next().map(str::to_string))?;
        return digits(&id).then_some((kind, id));
    }
    None
}

impl AppUi {
    /// The sidebar of the video pages brings a search field of its own.
    pub(in crate::app_ui) fn search_field_on_page(&self) -> bool {
        !(self.is_bili_video_mode() && self.last_sb_right_x > 1.0)
    }

    /// Draws the field of the search page: in the page at its top, and in the top bar once the
    /// page has scrolled, so that it can be typed into from everywhere. `first_hit` is where the
    /// hit regions of the top bar begin.
    pub(in crate::app_ui) fn draw_page_search_field(
        &mut self,
        r: &mut D2DRenderer,
        area: RectF,
        first_hit: usize,
    ) {
        if self.route != PageRoute::Search || !self.search_field_on_page() {
            return;
        }
        let buttons = self.hit_regions[first_hit..]
            .iter()
            .map(|h| h.rect)
            .filter(|b| b.bottom() <= TOP_BAR_GUARD_H + 4.0);
        let (gap_l, gap_r) = widest_gap(area.x + 6.0, area.right() - 6.0, buttons);
        let (_, top, btn_h) = self.concentric_top_bar_metrics();
        let w = (area.w - 64.0).clamp(200.0, 1440.0);
        let field_w = (w * 0.62).clamp(240.0, 640.0).min(w);
        let y = MAIN_CONTENT_TOP_Y + self.page_shift_y() + REST_DY;
        let rest = RectF::new(area.center_x() - field_w * 0.5, y, field_w, REST_H);
        let field = docked_field(rest, self.scroll_y, (gap_l + 14.0, gap_r - 14.0), top, btn_h);
        // It comes in with the page.
        let shown = if self.settings.reduce_motion { 1.0 } else { pace::settle(self.route_trans) };
        let fades = shown < 0.996 && r.push_opacity_layer(field.inset(-12.0, -12.0), shown);
        self.draw_music_search_box(r, field);
        if fades {
            r.pop_layer();
        }
    }

    /// The page with the field is left: what is typed from now on is not meant for it.
    pub(in crate::app_ui) fn leave_search_field(&mut self) {
        self.search_focused = false;
        self.search_sel_anchor = None;
    }

    /// The answer for the text in the field is not here yet.
    pub(in crate::app_ui) fn search_waits(&self) -> bool {
        self.route == PageRoute::Search
            && (self.search_loading || self.last_search_typed.is_some())
            && !self.search_query.trim().is_empty()
    }

    /// So late that the page should say so. Most answers come before this.
    pub(in crate::app_ui) fn search_is_slow(&self) -> bool {
        self.local_anim.search_wait_sec > 0.6 && self.search_waits()
    }

    pub(in crate::app_ui) fn search_suggestions_open(&self) -> bool {
        self.search_focused
            && self.route == PageRoute::Search
            // The drawer lies above the field.
            && !self.narrow_sidebar_overlay_open
            // The input method lists its candidates in the same place.
            && !text_edit::is_composing()
            && !self.search_suggest.dismissed
            && !self.search_suggest.rows.is_empty()
    }

    pub(in crate::app_ui) fn dismiss_search_suggestions(&mut self) {
        self.search_suggest.dismissed = true;
        self.search_suggest.chosen = None;
    }

    pub(in crate::app_ui) fn hash_search_suggestions(&self, h: &mut impl std::hash::Hasher) {
        use std::hash::Hash;
        self.search_suggestions_open().hash(h);
        self.search_suggest.chosen.hash(h);
        for row in &self.search_suggest.rows {
            (&row.text, row.recent).hash(h);
        }
    }

    /// The text has changed: completions for it show again.
    pub(in crate::app_ui) fn restart_search_suggestions(&mut self) {
        self.search_suggest.dismissed = false;
        self.search_suggest.chosen = None;
        self.refresh_search_suggestions();
    }

    pub(in crate::app_ui) fn refresh_search_suggestions(&mut self) {
        let query = self.search_query.trim();
        let key = self.search_cache_key_for_page(query, 1);
        let s = &self.search_suggest;
        let lower = query.to_lowercase();
        let proposed: Vec<String> = match s.answers.get(&key) {
            Some(answer) => answer.clone(),
            None => s.last.iter().filter(|t| t.to_lowercase().contains(&lower)).cloned().collect(),
        };
        let cards = |list: &'_ [MediaCardItem]| -> Vec<String> {
            let named = list.iter().filter(|c| starts_with_icase(&c.title, query));
            named.take(MAX_ROWS).map(|c| c.title.clone()).collect()
        };
        let songs = |list: &'_ [AgentTrackInput]| -> Vec<String> {
            let mut out: Vec<String> = Vec::new();
            for name in list.iter().flat_map(|t| [&t.artist_name, &t.name]) {
                if starts_with_icase(name, query) && !out.contains(name) {
                    out.push(name.clone());
                    if out.len() >= MAX_ROWS {
                        break;
                    }
                }
            }
            out
        };
        let mut names = Vec::new();
        if !query.is_empty() && proposed.len() < MAX_ROWS {
            for list in [&self.search_local_cards, &self.search_artists] {
                names.extend(cards(list));
            }
            names.extend(songs(&self.search_local_songs));
            names.extend(songs(&self.search_songs));
            names.extend(cards(&self.search_albums));
        }
        let rows = pick_suggestions(
            query,
            &self.search_recent_queries,
            &proposed,
            names.iter().map(String::as_str),
        );
        let s = &mut self.search_suggest;
        let chosen = s.chosen.and_then(|i| s.rows.get(i));
        s.chosen = chosen.and_then(|old| rows.iter().position(|row| row.text == old.text));
        s.rows = rows;
    }

    /// Asks the service for completions. Services without such a request do with names from the
    /// results and the library.
    pub(in crate::app_ui) fn fetch_search_suggestions(&mut self, query: &str) {
        let q = query.trim().to_string();
        let key = self.search_cache_key_for_page(&q, 1);
        let backend = self.settings.playback_backend;
        if q.is_empty()
            || q.contains("://")
            || self.wake_hwnd == 0
            || self.search_suggest.answers.contains_key(&key)
        {
            return;
        }
        let ncm = non_empty_opt(&self.settings.netease_cookie);
        let qq = non_empty_opt(&self.settings.qq_cookie);
        let bili = non_empty_opt(&self.settings.bili_cookie);
        let user_token = non_empty_opt(&self.settings.user_token);
        let sf = self.settings.storefront.clone();
        let (tx, hwnd) = (self.tx.clone(), self.wake_hwnd);
        let job = async move {
            let found = match backend {
                PlaybackBackend::NetEase => netease_api::fetch_search_suggest(&q, ncm.as_deref()).await,
                PlaybackBackend::QQMusic => qq_api::fetch_search_suggest(&q, qq.as_deref()).await,
                PlaybackBackend::Bilibili => {
                    bilibili_api::fetch_search_suggestions(&q, bili.as_deref()).await
                }
                b if b.is_apple_music() => {
                    let term: String = url::form_urlencoded::byte_serialize(q.as_bytes()).collect();
                    let path = format!("v1/catalog/{sf}/search/hints?term={term}&limit=8");
                    am_api::fetch_am_api(path, user_token, None, Some(sf))
                        .await
                        .map(|json| parse_am_hints(&json))
                }
                _ => return,
            };
            if let Ok(terms) = found {
                let _ = tx.send(AsyncMsg::SearchSuggestions { key, terms });
                Self::post_ui_wake(hwnd);
            }
        };
        if let Some(old) = self.search_suggest.task.replace(self.rt.spawn(job).abort_handle()) {
            old.abort();
        }
    }

    pub(in crate::app_ui) fn on_search_suggestions(&mut self, key: String, terms: Vec<String>) {
        let current = key == self.search_cache_key_for_page(&self.search_query, 1);
        let s = &mut self.search_suggest;
        if s.answers.len() >= MAX_ANSWERS {
            s.answers.clear();
        }
        if current {
            s.last.clone_from(&terms);
        }
        s.answers.insert(key, terms);
        if current {
            self.refresh_search_suggestions();
        }
    }

    /// Up and Down in the field walk the completions. `false` when the key is not for them, and
    /// below the last one, where the results begin.
    pub(in crate::app_ui) fn on_suggestion_key(&mut self, vk: u16) -> bool {
        if !self.search_suggestions_open() || !matches!(vk, VK_UP | VK_DOWN) {
            return false;
        }
        let s = &mut self.search_suggest;
        if vk == VK_UP {
            s.chosen = s.chosen.and_then(|i| i.checked_sub(1));
            return true;
        }
        let next = s.chosen.map_or(0, |i| i + 1);
        if next >= s.rows.len() {
            self.dismiss_search_suggestions();
            return false;
        }
        s.chosen = Some(next);
        true
    }

    pub(in crate::app_ui) fn chosen_suggestion(&self) -> Option<String> {
        let row = self.search_suggest.chosen.filter(|_| self.search_suggestions_open())?;
        self.search_suggest.rows.get(row).map(|s| s.text.clone())
    }

    /// A pasted share link opens its page, as if it had been picked from the results.
    pub(in crate::app_ui) fn open_pasted_link(&mut self, text: &str) -> bool {
        let Some((kind, id)) = page_behind_link(text, self.settings.playback_backend) else {
            return false;
        };
        self.execute_action(UiAction::ClearSearch);
        self.search_focused = false;
        self.navigate_to(PageRoute::ContainerDetail {
            kind: kind.to_string(),
            id,
            title_hint: String::new(),
        });
        true
    }

    /// The completions hang below the field and cover the page. There is no motion: they change
    /// with every key.
    pub(in crate::app_ui) fn draw_search_suggestions(&mut self, r: &mut D2DRenderer, win: RectF) {
        self.search_suggest.rect = RectF::default();
        let field = self.search_box_rect;
        if !self.search_suggestions_open() || field.w < 1.0 {
            return;
        }
        let top = field.bottom() + 6.0;
        let room = ((win.bottom() - 104.0 - top - PAD * 2.0) / ROW_H).max(1.0) as usize;
        let rows: Vec<Suggestion> = self.search_suggest.rows.iter().take(room).cloned().collect();
        let w = field.w.max(240.0).min(win.right() - field.x - 8.0);
        let panel = RectF::new(field.x, top, w, rows.len() as f32 * ROW_H + PAD * 2.0);
        self.search_suggest.rect = panel;
        let radius = r.menu_radius(22.0);
        r.draw_liquid_glass_more_popover(panel, radius, 1.0, 1.0, 0.0, self.glass_off());
        self.hit_regions.push(HitRegion { rect: panel, action: UiAction::SwallowClick });

        let query = self.search_query.trim().to_string();
        let mouse = self.mouse_pos;
        for (i, row) in rows.iter().enumerate() {
            let rect = RectF::new(panel.x + PAD, panel.y + PAD + i as f32 * ROW_H, w - PAD * 2.0, ROW_H);
            let hot = self.search_suggest.chosen == Some(i);
            let hov = rect.contains(mouse.0, mouse.1);
            let hov_t = self.eval_hover_alpha(fnv1a_hover_key("srch_sug", &row.text), hov);
            let ink = if hot { 0.14 } else { 0.08 * hov_t };
            if ink > 0.003 {
                r.fill_menu_row(rect.inset(0.0, 1.0), Theme::ink(ink));
            }
            let icon = if row.recent { SfIcon::Clock } else { SfIcon::Search };
            let icon_rect = RectF::new(field.x + 12.5, rect.center_y() - 7.5, 15.0, 15.0);
            r.draw_icon(icon, icon_rect, Theme::text_muted());
            // Under the text of the field. What was typed steps back, what is new stands out.
            let (mut x, right) = (field.x + 36.0, rect.right() - 12.0);
            let (before, typed, after) = split_match(&row.text, &query);
            for (text, weight, color) in [
                (before, 600, Theme::text_primary()),
                (typed, 400, Theme::text_secondary()),
                (after, 600, Theme::text_primary()),
            ] {
                if text.is_empty() || x >= right {
                    continue;
                }
                let text_w = r.measure_single_line_text_width(text, 13.5, weight);
                let part = RectF::new(x, rect.y, (text_w + 2.0).min(right - x), rect.h);
                r.draw_text_raw(text, part, 13.5, weight, color, TextAlign::Left, true, false);
                x += text_w;
            }
            self.hit_regions.push(HitRegion {
                rect,
                action: UiAction::RunSearchQuery(row.text.clone()),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn suggestions_begin_with_earlier_searches_and_repeat_nothing() {
        let recent = strings(&["Night Drive", "night", "nightcore", "Nights", "blue"]);
        let proposed = strings(&["night", "NIGHTCORE", "good night", "夜曲"]);
        let rows = pick_suggestions("Night ", &recent, &proposed, ["Nightwish", "Night Drive", "Red"].into_iter());
        let texts: Vec<(&str, bool)> = rows.iter().map(|s| (s.text.as_str(), s.recent)).collect();
        assert_eq!(
            texts,
            [
                ("Night Drive", true),
                ("nightcore", true),
                ("good night", false),
                ("夜曲", false),
                ("Nightwish", false),
            ]
        );
        assert!(pick_suggestions("  ", &recent, &proposed, std::iter::empty()).is_empty());
        let many: Vec<String> = (0..20).map(|i| format!("a{i}")).collect();
        assert_eq!(pick_suggestions("a", &many, &many, std::iter::empty()).len(), MAX_ROWS);
    }

    #[test]
    fn the_typed_part_of_a_suggestion_is_found_in_any_script() {
        assert_eq!(split_match("Good Night", "night"), ("Good ", "Night", ""));
        assert_eq!(split_match("晴れた日に", "晴れ"), ("", "晴れ", "た日に"));
        assert_eq!(split_match("周杰伦 晴天", "晴天"), ("周杰伦 ", "晴天", ""));
        assert_eq!(split_match("夜曲", "yequ"), ("夜曲", "", ""));
        assert_eq!(split_match("é", "e"), ("é", "", ""));
        assert_eq!(split_match("abc", ""), ("abc", "", ""));
    }

    #[test]
    fn the_field_moves_into_the_gap_of_the_top_bar() {
        let rest = RectF::new(120.0, 68.0, 430.0, 44.0);
        let gap = (110.0, 470.0);
        assert_eq!(docked_field(rest, 0.0, gap, 10.0, 34.0), rest);
        assert_eq!(docked_field(rest, -30.0, gap, 10.0, 34.0), rest);
        let end = docked_field(rest, 900.0, gap, 10.0, 34.0);
        assert_eq!(end, RectF::new(110.0, 10.0, 360.0, 34.0));
        let mut last = rest.y;
        for s in 0..80 {
            let f = docked_field(rest, s as f32, gap, 10.0, 34.0);
            assert!(f.y <= last + 0.01, "it only moves up");
            last = f.y;
            // Level with the buttons it stays between them.
            assert!(f.y >= 44.0 || (f.x >= gap.0 - 0.01 && f.right() <= gap.1 + 0.01), "{s}: {f:?}");
        }
    }

    #[test]
    fn share_links_lead_to_their_page() {
        use PlaybackBackend::*;
        let am = |t: &str| page_behind_link(t, AppleMusicWeb);
        let ne = |t: &str| page_behind_link(t, NetEase);
        assert_eq!(
            am("https://music.apple.com/us/album/midnight-harbor/1440857781?i=1440857912"),
            Some(("albums", "1440857781".into()))
        );
        assert_eq!(
            am("听听 https://music.apple.com/cn/playlist/chill/pl.2b0e6e33 好听"),
            Some(("playlists", "pl.2b0e6e33".into()))
        );
        assert_eq!(am("https://music.apple.com/jp/artist/159260351"), Some(("artists", "159260351".into())));
        assert_eq!(am("https://music.apple.com/us/browse"), None);
        assert_eq!(am("https://music.163.com/#/album?id=32311"), None, "another service");
        assert_eq!(ne("https://music.163.com/#/album?id=32311"), Some(("ne-album", "32311".into())));
        assert_eq!(
            ne("分享歌单 https://y.music.163.com/m/playlist?id=2829&userid=7 (来自网易云音乐)"),
            Some(("ne-playlist", "2829".into()))
        );
        assert_eq!(ne("https://music.163.com/artist/6452/"), Some(("ne-artist", "6452".into())));
        assert_eq!(ne("https://music.163.com/#/song?id=186016"), None);
        assert_eq!(ne("http"), None);
    }

    #[test]
    fn leaving_the_page_leaves_the_field() {
        let _sandbox = crate::paths::ScopedTestDataDir::temp_unique("search_leave");
        let mut ui = AppUi::new(0);
        let back = KeyPress { vk: 0x25, alt: true, ..Default::default() };
        ui.navigate_to(PageRoute::Browse);
        ui.execute_action(UiAction::FocusSearch);
        ui.on_char_input('n');
        assert!(ui.search_focused && ui.route == PageRoute::Search);
        assert!(ui.on_key_press(back, || None).used);
        assert_eq!(ui.route, PageRoute::Browse);
        assert!(!ui.search_focused);
        ui.on_char_input('x');
        assert_eq!(ui.search_query, "n", "nobody sees the field here");
        ui.execute_action(UiAction::FocusSearch);
        assert!(ui.search_focused);
        ui.navigate_to(PageRoute::LibAlbums);
        assert!(!ui.search_focused);
    }

    #[test]
    fn another_source_is_asked_for_the_text_in_the_field() {
        let _sandbox = crate::paths::ScopedTestDataDir::temp_unique("search_source");
        let mut ui = AppUi::new(0);
        ui.route = PageRoute::Search;
        assert!(!ui.search_needs_answer(), "nothing typed");
        ui.search_query = "night".to_string();
        ui.last_dispatched_query = "night".to_string();
        assert!(!ui.search_needs_answer());
        let next = match ui.settings.playback_backend {
            PlaybackBackend::Local => PlaybackBackend::NetEase,
            _ => PlaybackBackend::Local,
        };
        ui.switch_playback_backend(next);
        assert!(ui.route == PageRoute::Search && ui.search_needs_answer());
        ui.route = PageRoute::Home;
        assert!(!ui.search_needs_answer(), "not before the page shows");
    }

    #[test]
    fn arrows_walk_the_suggestions_and_enter_takes_one() {
        let _sandbox = crate::paths::ScopedTestDataDir::temp_unique("search_suggest");
        let mut ui = AppUi::new(0);
        ui.route = PageRoute::Search;
        ui.search_focused = true;
        ui.search_recent_queries = strings(&["night drive", "nightcore"]);
        for ch in "nigh".chars() {
            ui.on_char_input(ch);
        }
        assert!(ui.search_suggestions_open());
        text_edit::set_composing("ye", 2);
        assert!(!ui.search_suggestions_open(), "the candidates of the input method are there");
        text_edit::set_composing("", 0);
        assert!(ui.search_suggestions_open());
        let key = ui.search_cache_key_for_page("nigh", 1);
        ui.on_search_suggestions(key, strings(&["nightmare"]));
        assert_eq!(ui.search_suggest.rows.len(), 3);

        assert!(ui.on_focus_key(VK_DOWN, false, false, false, false));
        assert!(ui.on_focus_key(VK_DOWN, false, false, false, false));
        assert_eq!(ui.chosen_suggestion().as_deref(), Some("nightcore"));
        ui.on_focus_key(VK_UP, false, false, false, false);
        ui.on_focus_key(VK_UP, false, false, false, false);
        assert_eq!(ui.chosen_suggestion(), None, "back in the text");
        assert!(ui.search_focused);

        // Esc puts them away before it empties the field; typing brings them back.
        assert!(ui.handle_escape_key());
        assert!(!ui.search_suggestions_open() && ui.search_query == "nigh");
        ui.on_char_input('t');
        assert!(ui.search_suggestions_open());
        assert_eq!(ui.search_suggest.rows.len(), 3, "the last answer stands in for the next");

        ui.on_focus_key(VK_DOWN, false, false, false, false);
        ui.on_char_input('\r');
        assert_eq!(ui.search_query, "night drive");
        assert!(!ui.search_suggestions_open() && !ui.search_focused);
    }
}
