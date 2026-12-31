//! Songs, albums and artists of the library: their order, their filter and the top of the page.

use super::empty_state::EmptyState;
use super::*;
use page_local::{alpha_sort_key, local_track_order, AlphaSortKey};
use std::sync::Arc;

const TOOL_H: f32 = 34.0;
const TOOL_GAP: f32 = 8.0;

/// A page of the library that can be filtered. All but the artists can be sorted, too.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(in crate::app_ui) enum LibraryPage {
    Songs,
    Albums,
    Artists,
}

/// The items a library page shows.
#[derive(Debug, Default, PartialEq)]
pub(in crate::app_ui) struct LibraryView {
    /// Positions in the library's own list, in the order shown.
    pub order: Vec<usize>,
    /// Letter and first row of every group. Empty unless the page is sorted by a name.
    pub letters: Vec<(usize, usize)>,
    pub total_sec: f64,
}

impl LibraryView {
    /// First row that belongs to each letter.
    pub fn letter_rows(&self) -> [Option<usize>; ALPHA_BUCKET_COUNT] {
        let mut rows = [None; ALPHA_BUCKET_COUNT];
        for &(letter, first) in &self.letters {
            rows[letter].get_or_insert(first);
        }
        rows
    }

    /// Number of rows in the group `letters[i]`.
    fn group_len(&self, i: usize) -> usize {
        self.letters.get(i + 1).map_or(self.order.len(), |l| l.1) - self.letters[i].1
    }
}

/// What sorting and filtering have to know about an item.
pub(in crate::app_ui) trait LibraryItem {
    fn sorted(items: &[Self], sort: DetailSortMode) -> Vec<usize>
    where
        Self: Sized;
    /// The name that `field` sorts by, if it is one.
    fn name_for(&self, field: DetailSortField) -> Option<&str>;
    fn search_text(&self) -> String;
    fn seconds(&self) -> f64;
}

impl LibraryItem for AgentTrackInput {
    fn sorted(items: &[Self], sort: DetailSortMode) -> Vec<usize> {
        let mut order = local_track_order(items, sort.track_order(), |_| 0);
        if sort.field == DetailSortField::Default && sort.descending {
            order.reverse();
        }
        order
    }

    fn name_for(&self, field: DetailSortField) -> Option<&str> {
        match field {
            DetailSortField::Title => Some(&self.name),
            DetailSortField::Artist => Some(&self.artist_name),
            DetailSortField::Album => Some(&self.album_name),
            _ => None,
        }
    }

    fn search_text(&self) -> String {
        local_search_text(self)
    }

    fn seconds(&self) -> f64 {
        if self.duration_sec.is_finite() { self.duration_sec.max(0.0) } else { 0.0 }
    }
}

impl LibraryItem for MediaCardItem {
    fn sorted(items: &[Self], sort: DetailSortMode) -> Vec<usize> {
        let mut order: Vec<usize> = (0..items.len()).collect();
        let desc = sort.descending;
        if sort.field == DetailSortField::Default {
            if desc {
                order.reverse();
            }
            return order;
        }
        let keys: Vec<(AlphaSortKey, AlphaSortKey, Option<u32>)> = items
            .iter()
            .map(|c| {
                (alpha_sort_key(&c.title), alpha_sort_key(&c.subtitle), extract_media_card_year(c))
            })
            .collect();
        let turn = |o: std::cmp::Ordering| if desc { o.reverse() } else { o };
        order.sort_by(|&a, &b| {
            let ((at, ar, ay), (bt, br, by)) = (&keys[a], &keys[b]);
            match sort.field {
                // Whatever has no artist or no year stays at the end in both directions.
                DetailSortField::Artist => ar
                    .is_empty()
                    .cmp(&br.is_empty())
                    .then_with(|| turn(ar.cmp(br)))
                    .then_with(|| at.cmp(bt)),
                DetailSortField::Year => ay
                    .is_none()
                    .cmp(&by.is_none())
                    .then_with(|| turn(ay.cmp(by)))
                    .then_with(|| at.cmp(bt)),
                _ => turn(at.cmp(bt)).then_with(|| ar.cmp(br)),
            }
        });
        order
    }

    fn name_for(&self, field: DetailSortField) -> Option<&str> {
        match field {
            DetailSortField::Title => Some(&self.title),
            DetailSortField::Artist => Some(&self.subtitle),
            _ => None,
        }
    }

    fn search_text(&self) -> String {
        format!("{}\0{}", self.title.to_lowercase(), self.subtitle.to_lowercase())
    }

    fn seconds(&self) -> f64 {
        0.0
    }
}

/// Everything the order of a page depends on: page, revision and length of its list, source, sort.
type ViewKey = (LibraryPage, u64, usize, u8, DetailSortMode);

/// The last view. Sorting happens once per list and order; typing in the filter only searches.
#[derive(Default)]
pub(in crate::app_ui) struct LibraryViewCache {
    key: Option<ViewKey>,
    order: Vec<usize>,
    /// Letter of each entry of `order`; empty when it isn't sorted by a name.
    letters: Vec<u8>,
    /// Text of each entry of `order` that the filter looks at; made for the first filter.
    search_texts: Vec<String>,
    query: String,
    shown: Arc<LibraryView>,
}

impl LibraryViewCache {
    /// `query` is trimmed and in lower case.
    pub fn view<T: LibraryItem>(&mut self, key: ViewKey, query: &str, items: &[T]) -> Arc<LibraryView> {
        if self.key != Some(key) {
            let sort = key.4;
            self.order = T::sorted(items, sort);
            self.letters = self
                .order
                .iter()
                .map_while(|&i| items[i].name_for(sort.field))
                .map(|name| alpha_bucket_for_label(name) as u8)
                .collect();
            self.search_texts.clear();
            self.key = Some(key);
        } else if self.query == query {
            return Arc::clone(&self.shown);
        }
        if !query.is_empty() && self.search_texts.is_empty() {
            self.search_texts = self.order.iter().map(|&i| items[i].search_text()).collect();
        }
        let mut view = LibraryView::default();
        for (at, &i) in self.order.iter().enumerate() {
            if !query.is_empty() && !self.search_texts[at].contains(query) {
                continue;
            }
            if let Some(letter) = self.letters.get(at).map(|&l| l as usize) {
                if view.letters.last().is_none_or(|&(l, _)| l != letter) {
                    view.letters.push((letter, view.order.len()));
                }
            }
            view.order.push(i);
            view.total_sec += items[i].seconds();
        }
        self.query.clear();
        self.query.push_str(query);
        self.shown = Arc::new(view);
        Arc::clone(&self.shown)
    }

    /// Follows a revision that brought only covers: neither order nor filter look at those.
    fn keep(&mut self, page: LibraryPage, was: u64, now: u64) {
        if let Some(key) = self.key.as_mut().filter(|key| (key.0, key.1) == (page, was)) {
            key.1 = now;
        }
    }
}

/// The filter of the library pages. It belongs to the page it was typed on, so it is still there
/// after a look at one of the results.
#[derive(Debug, Default)]
pub(in crate::app_ui) struct LibraryFilter {
    page: Option<LibraryPage>,
    pub query: String,
}

/// Where the tools of a page go: right of the title when `free` is enough, else below it.
fn tools_row(x0: f32, w: f32, title_right: f32, row_y: f32, below_y: f32, need: f32) -> (RectF, bool) {
    let beside = x0 + w - title_right >= need;
    let (x, y) = if beside { (title_right, row_y) } else { (x0, below_y) };
    (RectF::new(x, y, x0 + w - x, TOOL_H), beside)
}

impl AppUi {
    /// The filterable library page that is open.
    pub(in crate::app_ui) fn library_page(&self) -> Option<LibraryPage> {
        match self.route {
            PageRoute::LibSongs => Some(LibraryPage::Songs),
            PageRoute::LibAlbums if self.settings.playback_backend != PlaybackBackend::Bilibili => {
                Some(LibraryPage::Albums)
            }
            PageRoute::LibArtists => Some(LibraryPage::Artists),
            _ => None,
        }
    }

    pub(in crate::app_ui) fn library_sort(&self, page: LibraryPage) -> DetailSortMode {
        match page {
            LibraryPage::Songs => self.settings.library_songs_sort,
            LibraryPage::Albums => self.settings.library_albums_sort,
            LibraryPage::Artists => default_library_sort(),
        }
    }

    pub(in crate::app_ui) fn set_library_sort(&mut self, sort: DetailSortMode) {
        let kept = match self.library_page() {
            Some(LibraryPage::Songs) => &mut self.settings.library_songs_sort,
            Some(LibraryPage::Albums) => &mut self.settings.library_albums_sort,
            _ => return,
        };
        if *kept != sort {
            *kept = sort;
            self.save_settings();
            self.reveal_local_rows();
            self.jump_page_to_top();
        }
    }

    fn jump_page_to_top(&mut self) {
        self.scroll_y = 0.0;
        self.scroll_target_y = 0.0;
        self.scroll_vel_y = 0.0;
    }

    /// Whether the open page has a filter field that takes the keyboard now.
    pub(in crate::app_ui) fn filter_field_focused(&self) -> bool {
        self.local_filter_focused
            && !self.show_lyrics_overlay
            && (self.route == PageRoute::LocalMusic
                || (self.library_page().is_some() && self.local_filter_rect.w > 0.0))
    }

    /// Text of the open page's filter field.
    pub(in crate::app_ui) fn page_filter(&self) -> &str {
        match self.library_page() {
            Some(page) if self.lib_filter.page == Some(page) => &self.lib_filter.query,
            None if self.route == PageRoute::LocalMusic => &self.local_filter_query,
            _ => "",
        }
    }

    pub(in crate::app_ui) fn page_filter_mut(&mut self) -> &mut String {
        let Some(page) = self.library_page() else {
            return &mut self.local_filter_query;
        };
        if self.lib_filter.page != Some(page) {
            self.lib_filter = LibraryFilter { page: Some(page), query: String::new() };
        }
        &mut self.lib_filter.query
    }

    /// Shows the page for a changed filter text.
    pub(in crate::app_ui) fn page_filter_changed(&mut self) {
        if self.library_page().is_some() {
            self.jump_page_to_top();
        }
    }

    /// Ctrl+F: the list in view has its own filter. `false` when it doesn't, or has it already.
    pub(in crate::app_ui) fn focus_page_filter(&mut self) -> bool {
        if self.local_filter_rect.w <= 0.0
            || self.local_filter_focused
            || self.show_lyrics_overlay
            || self.show_settings_overlay
            || self.bili_video_stage.open
        {
            return false;
        }
        self.context_menu = None;
        if self.library_page().is_some() {
            // The field scrolls with the page.
            self.scroll_page_to_top();
        }
        self.execute_action(UiAction::FocusLocalFilter);
        true
    }

    fn library_songs_rev(&self, songs: &[AgentTrackInput]) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        track_slice_o1_sig(songs, self.lib_songs_rev).hash(&mut h);
        pending_sync_o1_sig(&self.am_pending_sync).hash(&mut h);
        h.finish()
    }

    /// What `LibrarySongs` shows now.
    pub(in crate::app_ui) fn library_songs_view(&self, songs: &[AgentTrackInput]) -> Arc<LibraryView> {
        self.library_view(LibraryPage::Songs, self.library_songs_rev(songs), songs)
    }

    /// Songs or cards of the library got covers. They arrive a few at a time while the page
    /// scrolls, and sorting a large library again for each few would hold up the scrolling.
    pub(in crate::app_ui) fn library_covers_changed(&mut self, songs: bool, cards: bool) {
        if songs {
            let on_page = self.library_page() == Some(LibraryPage::Songs);
            let was = on_page.then(|| self.library_songs_rev(&self.lib_songs_with_hybrid_arc()));
            self.lib_songs_rev = self.lib_songs_rev.wrapping_add(1);
            if let Some(was) = was {
                let now = self.library_songs_rev(&self.lib_songs_with_hybrid_arc());
                self.cached_library_view.borrow_mut().keep(LibraryPage::Songs, was, now);
            }
        }
        if cards {
            let was = self.lib_cards_rev;
            self.lib_cards_rev = was.wrapping_add(1);
            let mut cache = self.cached_library_view.borrow_mut();
            for page in [LibraryPage::Albums, LibraryPage::Artists] {
                cache.keep(page, was, self.lib_cards_rev);
            }
        }
    }

    fn library_view<T: LibraryItem>(&self, page: LibraryPage, rev: u64, items: &[T]) -> Arc<LibraryView> {
        let key = (
            page,
            rev,
            items.len(),
            backend_to_u8(self.settings.playback_backend),
            self.library_sort(page),
        );
        let query = if self.lib_filter.page == Some(page) { self.lib_filter.query.trim() } else { "" };
        self.cached_library_view.borrow_mut().view(key, &query.to_lowercase(), items)
    }

    /// The songs in the order of the songs page, which is also the order they play in.
    pub(in crate::app_ui) fn library_songs_shown(&self) -> Vec<AgentTrackInput> {
        let songs = self.lib_songs_with_hybrid_arc();
        self.library_songs_view(&songs).order.iter().map(|&i| songs[i].clone()).collect()
    }

    pub(in crate::app_ui) fn hash_library_view(&self, h: &mut impl std::hash::Hasher) {
        use std::hash::Hash;
        let Some(page) = self.library_page() else { return };
        self.library_sort(page).hash(h);
        self.page_filter().hash(h);
        self.local_filter_focused.hash(h);
        self.field_edit.hash_view(h);
        self.local_anim.sort_reveal_t.to_bits().hash(h);
        self.local_anim.search_focus_t.to_bits().hash(h);
        self.local_anim.search_w.to_bits().hash(h);
    }

    /// Filter field and sort button at the right end of `row`.
    fn draw_library_tools(&mut self, r: &mut D2DRenderer, row: RectF, page: LibraryPage) {
        let allow_hov = self.mouse_pos.1 >= TOP_BAR_GUARD_H;
        let mut right = row.right();
        if page != LibraryPage::Artists {
            let sort = self.library_sort(page);
            let label = sort_field_label(sort.field);
            let label_w = Self::fitted_w(r, label, 12.6, 500, 0.0, 0.0);
            // The current order is named when there is room for it.
            let full_w = 14.0 + 15.0 + 7.0 + label_w + 6.0 + 9.0 + 12.0;
            let full = row.w >= full_w + TOOL_GAP + LOCAL_SEARCH_ACTIVE_MIN_W;
            let bw = if full { full_w } else { TOOL_H };
            let btn = RectF::new(right - bw, row.y, bw, TOOL_H);
            right = btn.x - TOOL_GAP;
            let open = matches!(
                self.context_menu.as_ref().map(|cm| &cm.target),
                Some(ContextMenuTarget::LibrarySort)
            );
            let hov = allow_hov && btn.contains(self.mouse_pos.0, self.mouse_pos.1);
            r.draw_liquid_glass_button(
                btn,
                TOOL_H * 0.5,
                GlassBtnVariant::Regular,
                hov || open,
                self.mouse_down && hov,
                self.mouse_pos,
                self.glass_off(),
            );
            let ink = if hov || open { Theme::text_primary() } else { Theme::text_secondary() };
            let icon_x = if full { btn.x + 14.0 } else { btn.center_x() - 7.5 };
            r.draw_icon(SfIcon::Sort, RectF::new(icon_x, btn.center_y() - 7.5, 15.0, 15.0), ink);
            if full {
                r.draw_text(
                    label,
                    RectF::new(btn.x + 36.0, btn.y, label_w + 2.0, btn.h),
                    12.6,
                    500,
                    Theme::text_primary(),
                    TextAlign::Left,
                    true,
                    false,
                );
                r.draw_icon(
                    if sort.descending { SfIcon::ChevronDown } else { SfIcon::ChevronUp },
                    RectF::new(btn.right() - 21.0, btn.center_y() - 4.5, 9.0, 9.0),
                    ink,
                );
            }
            self.last_library_sort_btn = btn;
            self.hit_regions.push(HitRegion {
                rect: btn,
                action: UiAction::OpenLibrarySortMenu { anchor: btn },
            });
        }

        let hint = match page {
            LibraryPage::Songs => "在歌曲中查找",
            LibraryPage::Albums => "在专辑中查找",
            LibraryPage::Artists => "在艺人中查找",
        };
        let max_w = (right - row.x).max(96.0);
        let query = self.page_filter().to_string();
        let target = if query.is_empty() && !self.local_filter_focused {
            Self::fitted_w(r, hint, 12.4, 400, 44.0, LOCAL_SEARCH_IDLE_W).min(max_w)
        } else {
            let text_w = r.measure_single_line_text_width(&query, 12.4, 500);
            let focused = self.local_filter_focused;
            compute_local_search_target_width(focused, !query.is_empty(), text_w, max_w)
        };
        self.local_anim.search_w_target = target;
        if !self.local_anim.search_w_init || self.settings.reduce_motion {
            self.local_anim.search_w = target;
            self.local_anim.search_w_init = true;
        }
        let fw = self.local_anim.search_w.clamp(96.0f32.min(max_w), max_w);
        self.draw_page_filter_field(r, RectF::new(right - fw, row.y, fw, TOOL_H), hint, allow_hov);
    }

    /// Title and tools of the albums or artists page. Returns where the content starts.
    fn draw_library_cards_head(
        &mut self,
        r: &mut D2DRenderer,
        x0: f32,
        y: f32,
        w: f32,
        title: &str,
        page: LibraryPage,
        shown: usize,
    ) -> f32 {
        let count = match page {
            _ if self.settings.playback_backend == PlaybackBackend::Bilibili => String::new(),
            LibraryPage::Albums => format!("{shown} 张专辑"),
            _ => format!("{shown} 位艺人"),
        };
        let title_w = Self::fitted_w(r, title, 28.0, 700, 6.0, 0.0);
        let need = 24.0 + LOCAL_SEARCH_IDLE_W + TOOL_GAP + TOOL_H;
        let count_w = Self::fitted_w(r, &count, 12.8, 500, 12.0 + 4.0, 0.0);
        let count_w = if title_w + count_w + need <= w { count_w } else { 0.0 };
        let (row, beside) =
            tools_row(x0, w, x0 + title_w + count_w + 24.0, y + 2.0, y + 48.0, need - 24.0);
        self.draw_page_header(r, x0, y, if beside { row.x - x0 } else { w }, title, &count, Vec::new());
        self.draw_library_tools(r, row, page);
        row.bottom() + if beside { 14.0 } else { 16.0 }
    }

    /// Play and Shuffle, filter and sort above the songs. Returns where the content starts.
    pub(in crate::app_ui) fn draw_library_songs_tools(
        &mut self,
        r: &mut D2DRenderer,
        x0: f32,
        y: f32,
        w: f32,
        any: bool,
    ) -> f32 {
        let play = UiAction::PlayTrackList { source: TrackListSource::LibraryView, index: 0 };
        let right = self.draw_play_buttons(
            r,
            (x0, y),
            w >= 620.0,
            any,
            [("播放", play), ("随机播放", UiAction::PlayLibraryShuffled)],
        );
        let need = LOCAL_SEARCH_IDLE_W + TOOL_GAP + TOOL_H;
        let (row, _) = tools_row(x0, w, right + 16.0, y, y + TOOL_H + TOOL_GAP, need);
        self.draw_library_tools(r, row, LibraryPage::Songs);
        row.bottom() + 12.0
    }

    /// A filter that finds nothing.
    pub(in crate::app_ui) fn draw_library_no_match(
        &mut self,
        r: &mut D2DRenderer,
        x0: f32,
        y: f32,
        w: f32,
        title: &str,
    ) -> f32 {
        self.draw_empty_state(
            r,
            x0,
            y,
            w,
            EmptyState {
                icon: SfIcon::Search,
                title,
                body: "请检查拼写，或换个关键词。",
                actions: vec![("清除筛选", UiAction::ClearLocalFilter)],
                accent: Theme::accent(),
            },
        )
    }

    /// Remembers where each letter starts, for the A–Z index. It only shows when it saves
    /// scrolling: from A to Z, and on a page that is longer than the window.
    fn set_alpha_offsets(
        &mut self,
        r: &D2DRenderer,
        page: LibraryPage,
        view: &LibraryView,
        bottom: f32,
        y_of_row: impl Fn(usize) -> f32,
    ) {
        let top = MAIN_CONTENT_TOP_Y - self.scroll_y;
        self.alpha_index.section_offsets =
            view.letter_rows().map(|row| row.map(|row| (y_of_row(row) - top).max(0.0)));
        self.alpha_index.visible = view.letters.len() > 1
            && !self.library_sort(page).descending
            && bottom + self.scroll_y + PAGE_BOTTOM_ROOM > r.logical_height();
    }

    /// Library artists or albums: one grid from A to Z, without gaps between the letters.
    pub(in crate::app_ui) fn draw_library_cards_page(
        &mut self,
        r: &mut D2DRenderer,
        x0: f32,
        y: f32,
        w: f32,
        heading: &str,
        cards: &[MediaCardItem],
        page: LibraryPage,
    ) -> f32 {
        let signed_out =
            self.settings.playback_backend.is_apple_music() && self.settings.user_token.is_empty();
        if signed_out || cards.is_empty() {
            let y = self.draw_page_header(r, x0, y, w, heading, "", Vec::new());
            if signed_out {
                return self.draw_connect_account_prompt(r, x0, y, w);
            }
            if self.is_showing_loading_skeleton() || self.local_scanning {
                return self.draw_skeleton_card_grid(r, x0, y, w, 2);
            }
            if self.settings.playback_backend == PlaybackBackend::Local
                && self.settings.local_sources.is_empty()
            {
                return self.draw_local_nas_empty_prompt(r, x0, y, w);
            }
            if self.settings.playback_backend == PlaybackBackend::Spotify
                && self.settings.spotify_token.trim().is_empty()
                && !spotify_api::has_saved_session()
            {
                return self.draw_spotify_empty_prompt(r, x0, y, w);
            }
            let (icon, title) = match page {
                LibraryPage::Artists => (SfIcon::Mic, "暂无艺人"),
                _ => (SfIcon::Albums, "暂无专辑"),
            };
            return self.draw_library_empty_state(r, x0, y, w, icon, title);
        }

        let view = self.library_view(page, self.lib_cards_rev, cards);
        let y = self.draw_library_cards_head(r, x0, y, w, heading, page, view.order.len());
        if view.order.is_empty() {
            let title = if page == LibraryPage::Artists { "没有匹配的艺人" } else { "没有匹配的专辑" };
            return self.draw_library_no_match(r, x0, y, w, title);
        }
        let revealing = self.begin_page_reveal(r, y);
        let sorting = self.begin_sort_reveal(r, x0, y, w);
        let bottom = self.draw_square_card_grid(r, x0, y, w, cards, Some(&view.order));
        if sorting {
            r.pop_layer();
        }
        if revealing {
            r.pop_layer();
        }
        let (cols, _, _, _, row_pitch) = card_grid_metrics(w);
        self.set_alpha_offsets(r, page, &view, bottom, |row| y + (row / cols) as f32 * row_pitch);
        bottom
    }

    /// Fades the list in after its order has changed.
    fn begin_sort_reveal(&self, r: &D2DRenderer, x0: f32, top: f32, w: f32) -> bool {
        let t = self.local_anim.sort_reveal_t.clamp(0.0, 1.0);
        let top = top.max(0.0);
        t < 1.0
            && r.push_opacity_layer(
                RectF::new(x0 - 14.0, top, w + 28.0, (r.logical_height() - top).max(1.0)),
                0.2 + 0.8 * t,
            )
    }

    /// Column titles and the songs, with a heading per letter while they are sorted by a name.
    pub(in crate::app_ui) fn draw_library_songs_list(
        &mut self,
        r: &mut D2DRenderer,
        x0: f32,
        y: f32,
        w: f32,
        songs: &[AgentTrackInput],
        view: &LibraryView,
    ) -> f32 {
        let style = TrackRowStyle { has_albums: true, ..Default::default() };
        let reserve_button = self.lists_quick_button(songs);
        let badges = self.settings.playback_backend.is_apple_music();
        let row_h = style.row_height();
        let sort = self.library_sort(LibraryPage::Songs);
        let cols = style.columns(w, reserve_button);
        let top = self.draw_sort_header(r, x0, y, w, &cols, sort, UiAction::CycleLibrarySort);
        let sorting = self.begin_sort_reveal(r, x0, top + 1.0, w);

        let win_h = r.logical_height();
        let ahead = |towards: bool| if towards { 1080.0 } else { 460.0 };
        let (from, to) = (-ahead(self.scroll_vel_y < -40.0), win_h + ahead(self.scroll_vel_y > 40.0));
        let whole = [(ALPHA_BUCKET_COUNT, 0)];
        let groups: &[(usize, usize)] = if view.letters.is_empty() { &whole } else { &view.letters };
        let mut starts = Vec::with_capacity(groups.len());
        // Songs in view ask for their covers first, the ones ahead of the scrolling after them.
        let mut later: Vec<usize> = Vec::new();
        let mut gy = top;
        for (g, &(letter, first)) in groups.iter().enumerate() {
            starts.push(gy);
            let head_h = if letter < ALPHA_BUCKET_COUNT { ALPHA_SONG_SECTION_HDR_H } else { 0.0 };
            let len = if view.letters.is_empty() { view.order.len() } else { view.group_len(g) };
            let rows_y = gy + head_h;
            let end_y = rows_y + len as f32 * row_h;
            if end_y >= from && gy <= to {
                if head_h > 0.0 {
                    Self::draw_alpha_section_header(r, x0, gy, w, head_h, letter, win_h);
                }
                let at = |edge: f32| ((edge - rows_y) / row_h).clamp(0.0, len as f32);
                for row in at(from).floor() as usize..at(to).ceil() as usize {
                    let ry = rows_y + row as f32 * row_h;
                    let song = view.order[first + row];
                    if ry + row_h < 0.0 || ry > win_h {
                        later.push(song);
                        continue;
                    }
                    let tr = &songs[song];
                    match tr.artwork_url {
                        Some(ref u) => self.request_artwork_sized_ex(r, u, false, 160, true),
                        None => self.enqueue_viewport_coverless_local_track(tr),
                    }
                    let source = TrackListSource::LibraryView;
                    self.draw_track_row(
                        r, x0, ry, w, tr, first + row, source, &style, badges, reserve_button,
                    );
                }
            }
            gy = end_y + if head_h > 0.0 { ALPHA_SONG_SECTION_GAP_H } else { 0.0 };
        }
        for song in later {
            if let Some(ref u) = songs[song].artwork_url {
                self.request_artwork_sized_ex(r, u, false, 160, false);
            }
        }
        if sorting {
            r.pop_layer();
        }
        let group_y = |row: usize| {
            let g = view.letters.iter().position(|l| l.1 == row).unwrap_or(0);
            starts[g]
        };
        self.set_alpha_offsets(r, LibraryPage::Songs, view, gy, group_y);
        gy
    }
}

/// Name of an order in the sort menu and on its button.
pub(in crate::app_ui) fn sort_field_label(field: DetailSortField) -> &'static str {
    match field {
        DetailSortField::Default => "默认排序",
        DetailSortField::Title => "标题",
        _ => sort_column_title(field, i18n::active_resolved_language()),
    }
}
