//! Parts of the album, playlist and artist pages around the song list.
use super::*;

pub(in crate::app_ui) const DISC_HEADER_H: f32 = 40.0;

/// Whether an album column would say anything. The first rows are enough to tell.
pub(in crate::app_ui) fn lists_albums(tracks: &[AgentTrackInput]) -> bool {
    tracks.iter().take(40).any(|t| {
        let album = t.album_name.trim();
        !album.is_empty() && album != t.name.trim()
    })
}

/// `(row, disc number)` where each disc begins; empty for an album on a single disc.
pub(in crate::app_ui) fn disc_starts(tracks: &[AgentTrackInput]) -> Vec<(usize, usize)> {
    let mut out: Vec<(usize, usize)> = Vec::new();
    for (idx, tr) in tracks.iter().enumerate() {
        // Without a number on every song the headers would be guesswork.
        let Some(disc) = track_disc(tr) else {
            return Vec::new();
        };
        match out.last() {
            Some(&(_, last)) if last == disc => {}
            Some(&(_, last)) if last > disc => return Vec::new(),
            _ => out.push((idx, disc)),
        }
    }
    if out.len() < 2 {
        out.clear();
    }
    out
}

/// Album artist a row is compared with, so the name isn't repeated on every song.
pub(in crate::app_ui) fn album_artist_of(detail: &ContainerDetailData) -> &str {
    let named = album_subtitle_artist_segment(&detail.subtitle);
    if !named.is_empty() {
        return named;
    }
    // No artist in the header: leave it out of the rows only if all songs share it.
    match detail.tracks.split_first() {
        Some((first, rest)) if rest.iter().all(|t| t.artist_name == first.artist_name) => {
            &first.artist_name
        }
        _ => "",
    }
}

pub(in crate::app_ui) fn all_hires(tracks: &[AgentTrackInput]) -> bool {
    !tracks.is_empty()
        && tracks
            .iter()
            .all(|t| t.audio_traits.iter().any(|a| a == "hi-res-lossless"))
}

/// Whether the header may carry the Hi-Res mark: an album with such songs, or a list of nothing else.
/// On an artist it would say nothing.
fn page_is_hires(detail: &ContainerDetailData) -> bool {
    let is_hires = |t: &AgentTrackInput| t.audio_traits.iter().any(|a| a == "hi-res-lossless");
    if is_artist_media_kind(&detail.kind) {
        false
    } else if detail.kind.contains("album") {
        detail.tracks.iter().any(is_hires)
    } else {
        all_hires(&detail.tracks)
    }
}

/// Adds what Apple Music says about a song on this page but no other list needs.
pub(in crate::app_ui) fn with_am_marks(
    mut tr: AgentTrackInput,
    item: &Value,
    in_album: bool,
) -> AgentTrackInput {
    let attr = |key: &str| item.pointer(&format!("/attributes/{key}"));
    let rating = attr("contentRating")
        .or_else(|| item.pointer("/relationships/catalog/data/0/attributes/contentRating"))
        .and_then(Value::as_str);
    if rating == Some("explicit") {
        tr.audio_traits.push(TRAIT_EXPLICIT.to_string());
    }
    if in_album {
        tr.audio_traits.extend(album_position_traits(
            attr("discNumber").and_then(Value::as_u64),
            attr("trackNumber").and_then(Value::as_u64),
        ));
    }
    tr
}

/// The artist's other albums that came with a catalog album.
pub(in crate::app_ui) fn more_by_artist_cards(album: Option<&Value>) -> Vec<MediaCardItem> {
    let Some(album) = album else { return Vec::new() };
    let items = album.pointer("/views/more-by-artist/data").and_then(Value::as_array);
    let mut cards = items.map_or_else(Vec::new, |a| parse_artist_release_cards_slice(a));
    cards.retain(|c| album.get("id").and_then(Value::as_str) != Some(c.id.as_str()));
    cards
}

/// Title of the artist's other albums below an album. `None` where the cards are something else.
pub(in crate::app_ui) fn more_by_artist_title(detail: &ContainerDetailData) -> Option<String> {
    let artist = album_artist_of(detail);
    let album = matches!(detail.kind.as_str(), "albums" | "library-albums");
    (album && !artist.is_empty()).then(|| format!("更多 {artist} 的作品"))
}

pub(in crate::app_ui) const SORT_HEADER_H: f32 = 34.0;

/// Facts about an album that aren't part of the track list.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DetailAbout {
    pub genre: Option<String>,
    /// `2003-07-31`, or just the year.
    pub release_date: Option<String>,
    pub copyright: Option<String>,
}

impl DetailAbout {
    pub(in crate::app_ui) fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Reads a catalog album, or a library album that includes its catalog entry.
    pub(in crate::app_ui) fn from_am_album(root: &Value) -> Self {
        let text = |key: &str| {
            ["/attributes/", "/relationships/catalog/data/0/attributes/"]
                .iter()
                .filter_map(|base| root.pointer(&format!("{base}{key}"))?.as_str())
                .map(|s| s.trim().to_string())
                .find(|s| !s.is_empty())
        };
        Self {
            genre: text("genreNames/0"),
            release_date: text("releaseDate"),
            copyright: text("copyright"),
        }
    }
}

/// What is unfolded on the page. Every page starts folded, but Back finds it as it was left.
#[derive(Clone, Debug)]
pub struct DetailPageUi {
    pub about: DetailAbout,
    page: String,
    left: Vec<(String, bool, bool, String)>,
    pub desc_open: bool,
    /// `0` = three lines, `1` = the whole description.
    pub desc_spring: lyrics::Spring1D,
    pub all_top_songs: bool,
    /// What the songs of a playlist are narrowed down to. Empty = all of them.
    pub filter: String,
    pub filter_focused: bool,
    pub filter_rect: RectF,
    /// Top of the filter field at scroll position 0.
    pub filter_y: f32,
    /// Bottom of the title in the header, measured from the top of the page.
    pub title_end: f32,
    /// Top of the first row at scroll position 0, and the width of the list.
    pub rows: (f32, f32),
}

impl Default for DetailPageUi {
    fn default() -> Self {
        Self {
            about: DetailAbout::default(),
            page: String::new(),
            left: Vec::new(),
            desc_open: false,
            desc_spring: lyrics::Spring1D::paced(0.0, pace::PANEL),
            all_top_songs: false,
            filter: String::new(),
            filter_focused: false,
            filter_rect: RectF::default(),
            filter_y: 0.0,
            title_end: 60.0,
            rows: (0.0, 0.0),
        }
    }
}

impl DetailPageUi {
    /// Called on every frame with the page on show; does something only when it changes.
    pub(in crate::app_ui) fn show_page(&mut self, id: &str) {
        if self.page == id {
            return;
        }
        let old = std::mem::replace(&mut self.page, id.to_string());
        self.left.retain(|(p, ..)| *p != old);
        let filter = std::mem::take(&mut self.filter);
        self.filter_focused = false;
        if self.desc_open || self.all_top_songs || !filter.is_empty() {
            self.left.push((old, self.desc_open, self.all_top_songs, filter));
            if self.left.len() > 8 {
                self.left.remove(0);
            }
        }
        let kept = self.left.iter().find(|(p, ..)| p == id);
        (self.desc_open, self.all_top_songs, self.filter) =
            kept.map_or_else(Default::default, |(_, d, s, f)| (*d, *s, f.clone()));
        self.desc_spring.snap(if self.desc_open { 1.0 } else { 0.0 });
    }

    /// The page is opened anew instead of gone back to: it starts with all songs.
    pub(in crate::app_ui) fn forget_filter(&mut self, id: &str) {
        if self.page == id {
            self.filter.clear();
        }
        if let Some((.., filter)) = self.left.iter_mut().find(|(p, ..)| p == id) {
            filter.clear();
        }
    }

    pub(in crate::app_ui) fn step(&mut self, dt: f32, reduce_motion: bool) {
        let target = if self.desc_open { 1.0 } else { 0.0 };
        self.desc_spring.target = target;
        if !reduce_motion && !self.desc_spring.is_settled_norm() {
            self.desc_spring.step(dt);
        }
        if reduce_motion || self.desc_spring.is_settled_norm() {
            self.desc_spring.snap(target);
        }
    }

    pub(in crate::app_ui) fn is_animating(&self) -> bool {
        self.desc_spring.value != if self.desc_open { 1.0 } else { 0.0 }
    }

    pub(in crate::app_ui) fn hash_view<H: std::hash::Hasher>(&self, h: &mut H) {
        use std::hash::Hash;
        self.desc_spring.value.to_bits().hash(h);
        self.all_top_songs.hash(h);
        self.filter_focused.hash(h);
    }
}

/// Release date of an album: some platforms give it on its own, others in the subtitle.
fn release_date<'a>(detail: &'a ContainerDetailData, about: &'a DetailAbout) -> Option<&'a str> {
    if !detail.kind.contains("album") {
        return None;
    }
    about
        .release_date
        .as_deref()
        .or_else(|| detail.subtitle.split(" · ").map(str::trim).find(|s| is_release_date_or_year(s)))
}

/// `流行 · 2003 · 无损` under the artist of an album.
pub(in crate::app_ui) fn hero_facts(detail: &ContainerDetailData, about: &DetailAbout) -> String {
    if !detail.kind.contains("album") {
        return String::new();
    }
    let mut parts: Vec<String> = Vec::new();
    parts.extend(about.genre.clone());
    parts.extend(release_date(detail, about).and_then(|d| d.get(..4)).map(str::to_string));
    if !album_subtitle_artist_segment(&detail.subtitle).is_empty() {
        for seg in detail.subtitle.split(" · ").skip(1) {
            let seg = seg.trim();
            // The full date and the number of songs are in the footer.
            let in_footer = is_release_date_or_year(seg) || is_track_count_subtitle_label(seg);
            if !seg.is_empty() && !in_footer {
                parts.push(i18n::translate_ui_text(seg).into_owned());
            }
        }
    }
    let has = |t: &AgentTrackInput, name: &str| t.audio_traits.iter().any(|a| a == name);
    let lossless = |t: &AgentTrackInput| has(t, "lossless") || has(t, "hi-res-lossless");
    if !detail.tracks.is_empty() {
        if detail.tracks.iter().all(lossless) && !all_hires(&detail.tracks) {
            parts.push(i18n::translate_ui_text("无损").into_owned());
        }
        if detail.tracks.iter().any(|t| has(t, "atmos") || has(t, "spatial")) {
            parts.push(i18n::translate_ui_text("杜比全景声").into_owned());
        }
    }
    parts.join(" · ")
}

/// Where each name stands in the credit line, so that every artist is a link of its own.
/// `None` if a name can't be found in order.
pub(in crate::app_ui) fn name_spans(
    line: &str,
    names: &[String],
) -> Option<Vec<std::ops::Range<usize>>> {
    let mut from = 0;
    let mut out = Vec::with_capacity(names.len());
    for name in names {
        let at = from + line[from..].find(name.as_str())?;
        from = at + name.len();
        out.push(at..from);
    }
    (!out.is_empty()).then_some(out)
}

/// `12 首歌曲 · 1 小时 4 分钟`, translated when drawn.
pub(in crate::app_ui) fn songs_and_length(count: usize, total_sec: f64) -> String {
    let minutes = (total_sec / 60.0).round() as u64;
    match (minutes / 60, minutes % 60) {
        (0, 0) => format!("{count} 首歌曲"),
        (0, m) => format!("{count} 首歌曲 · {m} 分钟"),
        (h, 0) => format!("{count} 首歌曲 · {h} 小时"),
        (h, m) => format!("{count} 首歌曲 · {h} 小时 {m} 分钟"),
    }
}

/// `2003-07-31` in the way the interface language writes a date. `None` unless the day is known.
pub(in crate::app_ui) fn long_date(date: &str, lang: i18n::ResolvedLang) -> Option<String> {
    use i18n::ResolvedLang::*;
    let mut it = date.split('T').next()?.split(['-', '/', '.']);
    let mut num = || it.next()?.parse::<usize>().ok();
    let (y, m @ 1..=12, d @ 1..=31) = (num()?, num()?, num()?) else {
        return None;
    };
    const MONTHS: [&str; 12] = [
        "January", "February", "March", "April", "May", "June", "July", "August", "September",
        "October", "November", "December",
    ];
    Some(match lang {
        ZhCn | ZhTw | Ja => format!("{y}年{m}月{d}日"),
        En => format!("{} {d}, {y}", MONTHS[m - 1]),
        Ko => format!("{y}년 {m}월 {d}일"),
    })
}

/// Column titles are singular ("Song"), unlike the same words as section names ("Songs").
pub(in crate::app_ui) fn sort_column_title(
    field: DetailSortField,
    lang: i18n::ResolvedLang,
) -> &'static str {
    let row: [&'static str; 5] = match field {
        DetailSortField::Artist => ["艺人", "藝人", "Artist", "アーティスト", "아티스트"],
        DetailSortField::Album => ["专辑", "專輯", "Album", "アルバム", "앨범"],
        DetailSortField::Duration => ["时长", "時長", "Time", "時間", "시간"],
        _ => ["歌曲", "歌曲", "Song", "曲", "노래"],
    };
    row[lang as usize]
}

/// The widest free stretch between `left` and `right` that no button covers.
pub(in crate::app_ui) fn widest_gap(
    left: f32,
    right: f32,
    buttons: impl Iterator<Item = RectF> + Clone,
) -> (f32, f32) {
    let mut best = (left, left);
    let mut from = left;
    while from < right {
        // The next button that ends beyond `from`, nearest first.
        let next = buttons
            .clone()
            .filter(|b| b.right() > from)
            .min_by(|a, b| a.x.total_cmp(&b.x));
        let to = next.map_or(right, |b| b.x.clamp(from, right));
        if to - from > best.1 - best.0 {
            best = (from, to);
        }
        match next {
            Some(b) => from = b.right(),
            None => break,
        }
    }
    best
}

/// Between the line below the header and the first row, so that its highlight stays clear of the line.
pub(in crate::app_ui) const HERO_LIST_GAP: f32 = 6.0;

/// Below this width the cover stands above the text instead of beside it.
const HERO_STACK_W: f32 = 540.0;

/// Where the words and buttons of the header go: beside the cover, or centred below it.
#[derive(Clone, Copy, Debug)]
pub(in crate::app_ui) struct HeroColumn {
    pub x: f32,
    pub w: f32,
    /// The title is placed from here.
    pub top: f32,
    pub centred: bool,
}

impl HeroColumn {
    /// Cover and column for a page `w` wide. `wide_art` is a video still instead of a square cover.
    pub fn layout(x0: f32, y: f32, w: f32, win_h: f32, wide_art: bool) -> (RectF, Self) {
        let centred = w < HERO_STACK_W;
        let (art_w, art_h) = match (wide_art, centred) {
            (true, false) => {
                let aw = 288.0f32.min(w * 0.40).max(210.0);
                (aw, (aw * 9.0 / 16.0).round())
            }
            (true, true) => {
                let aw = (w * 0.84).min(360.0).round();
                (aw, (aw * 9.0 / 16.0).round())
            }
            (false, false) => {
                let side = 228.0f32.min(w * 0.34).max(164.0);
                (side, side)
            }
            (false, true) => {
                let side = (win_h * 0.31).min(w * 0.60).clamp(148.0, 260.0).round();
                (side, side)
            }
        };
        if centred {
            let art = RectF::new((x0 + (w - art_w) * 0.5).round(), y, art_w, art_h);
            return (art, Self { x: x0, w, top: art.bottom() - 8.0, centred });
        }
        let art = RectF::new(x0, y, art_w, art_h);
        let x = art.right() + 28.0;
        (art, Self { x, w: (x0 + w - x).max(140.0), top: y, centred })
    }

    /// The buttons end here when there is little text. Nothing holds them down below a cover.
    pub fn floor(&self, art: RectF) -> f32 {
        if self.centred {
            art.bottom()
        } else {
            art.bottom().max(art.y + 188.0)
        }
    }

    /// Left edge of something `w` wide in this column.
    pub fn place(&self, w: f32) -> f32 {
        if self.centred {
            self.x + ((self.w - w) * 0.5).max(0.0)
        } else {
            self.x
        }
    }

    fn align(&self) -> TextAlign {
        if self.centred {
            TextAlign::Center
        } else {
            TextAlign::Left
        }
    }
}

/// Title in one line if it fits, else a little smaller in two. Returns its bottom edge.
pub(in crate::app_ui) fn draw_hero_title(
    r: &mut D2DRenderer,
    title: &str,
    col: &HeroColumn,
) -> f32 {
    let ink = Theme::text_primary();
    let (x, y, w) = (col.x, col.top, col.w);
    let (one, two) = if col.centred { (22.0, [20.0, 17.0]) } else { (26.0, [23.0, 19.0]) };
    if r.measure_single_line_text_width(title, one, 700) <= w {
        let rect = RectF::new(x, y + 24.0, w, 36.0);
        r.draw_text_raw(title, rect, one, 700, ink, col.align(), false, false);
        return y + 60.0;
    }
    let mut size = two[0];
    let mut two_lines = 0.0;
    let mut h = 0.0;
    for s in two {
        size = s;
        // Lines are as tall as this title's own letters, so that no third one shows.
        two_lines = r.measure_wrapped_text_height_raw(title, 9000.0, s, 700) * 2.0;
        h = r.measure_wrapped_text_height_raw(title, w, s, 700);
        if h <= two_lines + 1.0 {
            break;
        }
    }
    let h = h.min(two_lines);
    let top = y + if col.centred { 24.0 } else { 8.0 };
    let rect = RectF::new(x, top, w, h + 1.0);
    r.push_clip(rect);
    r.draw_text_wrapped_ellipsis(title, rect, size, 700, ink, col.align());
    r.pop_clip();
    top + h + if col.centred { 8.0 } else { 4.0 }
}

/// Where a title of width `w` starts: in the middle, or as close to it as the gap allows. A cut title
/// fills the gap, and then rounding may put `right - w` a hair before `left`.
pub(in crate::app_ui) fn title_x(center: f32, w: f32, left: f32, right: f32) -> f32 {
    (center - w * 0.5).min(right - w).max(left)
}

impl AppUi {
    /// `0` while the title in the header is in view, `1` once it has gone under the top bar.
    /// Follows the scroll position, so it needs no animation of its own.
    pub(in crate::app_ui) fn detail_title_collapse_t(&self) -> f32 {
        if matches!(self.route, PageRoute::ContainerDetail { .. }) {
            let end = self.detail_ui.title_end;
            smoothstep(end, end + 44.0, self.scroll_y)
        } else if self.page_title.is_empty() {
            0.0
        } else {
            1.0 - smoothstep(30.0, 56.0, self.page_title_y)
        }
    }

    /// Every page with a large title calls this where it draws it at `y`: the top bar shows the
    /// title once the large one has scrolled away.
    pub(in crate::app_ui) fn note_page_title(&mut self, title: &str, y: f32) {
        self.page_title.clear();
        self.page_title.push_str(title);
        self.page_title_y = y + 20.0;
    }

    /// Content that has scrolled below the floating buttons fades out instead of running through
    /// them. At the top of a page there is nothing to separate, and nothing is drawn.
    pub(in crate::app_ui) fn draw_scroll_edge(&self, r: &mut D2DRenderer, area: RectF) {
        let t = smoothstep(2.0, 40.0, self.scroll_y);
        if t <= 0.004 {
            return;
        }
        let white = Color::rgb(255, 255, 255);
        let base = match self.album_bg_expand.as_ref().filter(|ab| !ab.is_closing) {
            Some(ab) => {
                let tinted = if Theme::is_light() {
                    white.lerp(ab.derived.pal0, 0.12)
                } else {
                    ab.derived.velvet_top.lerp(Color::rgb(0, 0, 0), 0.22)
                };
                Theme::bg_primary().lerp(tinted, smoothstep(0.0, 1.0, ab.strength))
            }
            None if self.route == PageRoute::Settings => Theme::settings_canvas_bg(),
            None => Theme::bg_primary(),
        };
        // Eased at both ends, so that no edge shows. Steps of 12 DIP end on whole pixels.
        const FADE: [f32; 6] = [1.0, 0.9, 0.65, 0.35, 0.1, 0.0];
        const STEP: f32 = 12.0;
        let a = 0.94 * t;
        let mut y = SCROLL_EDGE_H - STEP * (FADE.len() - 1) as f32;
        r.fill_rect(RectF::new(area.x, 0.0, area.w, y), base.with_alpha(a));
        for ends in FADE.windows(2) {
            let part = RectF::new(area.x, y, area.w, STEP);
            y += STEP;
            let (from, to) = (base.with_alpha(a * ends[0]), base.with_alpha(a * ends[1]));
            r.fill_linear_gradient_rect(part, 0.0, part.x, part.y, part.x, y, from, to);
        }
    }

    /// Small title (with the cover, for an album or playlist) in the top bar once the large one has
    /// scrolled away. `first_hit` is where the hit regions of the top bar begin; the title goes into
    /// the widest gap between them.
    pub(in crate::app_ui) fn draw_collapsed_detail_title(
        &mut self,
        r: &mut D2DRenderer,
        area: RectF,
        first_hit: usize,
    ) {
        let t = self.detail_title_collapse_t();
        if t <= 0.01 {
            return;
        }
        let is_detail = matches!(self.route, PageRoute::ContainerDetail { .. });
        let detail = self.detail_data.take_if(|_| is_detail);
        if is_detail && detail.is_none() {
            return;
        }
        let buttons = self.hit_regions[first_hit..]
            .iter()
            .map(|h| h.rect)
            .filter(|b| b.bottom() <= TOP_BAR_GUARD_H + 4.0);
        let (gap_l, gap_r) = widest_gap(area.x + 6.0, area.right() - 6.0, buttons);
        let (left, right) = (gap_l + 14.0, gap_r - 14.0);
        if right - left >= 96.0 {
            let (_, top, btn_h) = self.concentric_top_bar_metrics();
            let name = match &detail {
                Some(d) if d.kind.contains("album") => std::borrow::Cow::Borrowed(d.title.as_str()),
                Some(d) => i18n::translate_ui_text(&d.title),
                None => i18n::translate_ui_text(&self.page_title),
            };
            let art_of = detail.as_ref().filter(|d| d.artwork_url.is_some());
            let has_art = art_of.is_some();
            let art_w = if has_art { 34.0 } else { 0.0 };
            let text_w = r.measure_single_line_text_width(&name, 14.5, 650) + 2.0;
            let w = (art_w + text_w).min(right - left);
            let x = title_x(area.center_x(), w, left, right);
            let y = top + (1.0 - t) * 7.0;
            if let Some(detail) = art_of {
                let art = RectF::new(x, y + (btn_h - 26.0) * 0.5, 26.0, 26.0);
                let rad = if is_artist_media_kind(&detail.kind) { 13.0 } else { 5.0 };
                let url = detail.artwork_url.as_deref();
                if r.draw_rounded_artwork_with_underlay(url, None, true, art, rad, t) {
                    r.stroke_rounded_rect(art, rad, Theme::ink(0.14 * t), 1.0);
                }
            }
            let ink = Theme::text_primary();
            r.draw_text_raw(
                &name,
                RectF::new(x + art_w, y, w - art_w, btn_h),
                14.5,
                650,
                ink.with_alpha(ink.a * t),
                TextAlign::Left,
                true,
                false,
            );
        }
        if detail.is_some() {
            self.detail_data = detail;
        }
    }

    /// Whether this page has an add and a refresh button. Known before the songs are.
    pub(in crate::app_ui) fn hero_buttons(&self, kind: &str, id: &str) -> (bool, bool) {
        let is_artist = is_artist_media_kind(kind);
        let is_virtual = kind == "am-virtual-playlist" || am_import::is_virtual_playlist_id(id);
        let add = !kind.starts_with("library-")
            && !is_virtual
            && !is_artist
            && kind != bilibili_api::BILI_HIRES_KIND;
        let is_cloud_backend = matches!(
            self.settings.playback_backend,
            PlaybackBackend::AppleMusicNative
                | PlaybackBackend::AppleMusicWeb
                | PlaybackBackend::NetEase
                | PlaybackBackend::QQMusic
                | PlaybackBackend::KuGou
                | PlaybackBackend::Bilibili
                | PlaybackBackend::Spotify
        );
        let is_local = ["local-", "webdav-", "subsonic-"].iter().any(|p| kind.starts_with(p));
        (add, is_cloud_backend && !is_artist && !is_virtual && !is_local)
    }

    /// Grey shapes where the credits and buttons will be. Returns where the separator goes.
    pub(in crate::app_ui) fn draw_hero_placeholder(
        &self,
        r: &mut D2DRenderer,
        col: &HeroColumn,
        art: RectF,
        title_bottom: f32,
        (add, refresh): (bool, bool),
    ) -> f32 {
        let a1 = self.skeleton_pulse_alpha(0.25);
        let a2 = self.skeleton_pulse_alpha(0.50);
        let bar = |r: &mut D2DRenderer, dy: f32, w: f32, h: f32, a: f32| {
            r.fill_rounded_rect(
                RectF::new(col.place(w), title_bottom + dy, w, h),
                h * 0.4,
                Theme::ink(a),
            );
        };
        bar(r, 6.0, (col.w * 0.34).clamp(110.0, 220.0), 16.0, a1 * 1.2);
        bar(r, 34.0, (col.w * 0.26).clamp(90.0, 160.0), 12.0, a2);
        if !col.centred {
            bar(r, 58.0, (col.w * 0.62).clamp(160.0, 400.0), 12.0, a2 * 0.9);
        }
        let row_y = (col.floor(art) - 42.0).max(title_bottom + 62.0);
        let circles = 1 + add as usize + refresh as usize;
        let play_w = 138.0f32.min(col.w - 108.0 - 52.0 * (circles - 1) as f32).max(80.0);
        let mut x = col.place(play_w + 108.0 + 52.0 * (circles - 1) as f32);
        let mut pill = |r: &mut D2DRenderer, w: f32, gap: f32, a: f32| {
            r.fill_rounded_rect(RectF::new(x, row_y, w, 42.0), 21.0, Theme::ink(a));
            x += w + gap;
        };
        pill(r, 42.0, 12.0, a1 * 1.15);
        pill(r, play_w, 12.0, a1 * 1.35);
        for _ in 0..circles {
            pill(r, 42.0, 10.0, a1 * 1.15);
        }
        art.bottom().max(row_y + 42.0) + if col.centred { 16.0 } else { 26.0 }
    }

    /// Artist (or playlist owner) line of the header. Names are links, the rest is plain text.
    pub(in crate::app_ui) fn draw_hero_credit(
        &mut self,
        r: &mut D2DRenderer,
        detail: &ContainerDetailData,
        col: &HeroColumn,
        y: f32,
    ) {
        let size = if col.centred { 16.5 } else { 18.5 };
        let is_album = detail.kind.contains("album") && !is_artist_media_kind(&detail.kind);
        let artist = if is_album { album_subtitle_artist_segment(&detail.subtitle) } else { "" };
        let line = if artist.is_empty() {
            i18n::translate_ui_text(&detail.subtitle)
        } else {
            std::borrow::Cow::Borrowed(artist)
        };
        let whole = 0..line.len();
        let mut links: Vec<(std::ops::Range<usize>, UiAction)> = Vec::new();
        if let Some((name, kind, id)) = self.detail_creator.clone() {
            let span = line.find(&name).map_or(whole, |at| at..at + name.len());
            let route = PageRoute::ContainerDetail { kind, id, title_hint: name };
            links.push((span, UiAction::Navigate(route)));
        } else {
            let names = backends::split_artist_names(artist, None);
            match name_spans(&line, &names) {
                Some(spans) => links.extend(
                    spans.into_iter().zip(names).map(|(s, n)| (s, UiAction::GoToArtistExact(n))),
                ),
                None if !names.is_empty() => links.push((
                    whole,
                    UiAction::OpenArtistPicker {
                        artists: names,
                        source_title: detail.title.clone(),
                    },
                )),
                None => {}
            }
        }

        let plain = if links.is_empty() {
            Theme::text_primary().with_alpha(0.90)
        } else if artist.is_empty() {
            Theme::text_secondary()
        } else {
            Theme::accent()
        };
        let (mx, my) = self.mouse_pos;
        let mut px = if col.centred {
            col.place(r.measure_single_line_text_width(&line, size, 500))
        } else {
            col.x
        };
        let right = col.x + col.w;
        let mut at = 0;
        let mut links = links.into_iter().peekable();
        while at < line.len() && px + 6.0 < right {
            let (end, action) = match links.next_if(|(s, _)| s.start <= at) {
                Some((s, act)) => (s.end, Some(act)),
                None => (links.peek().map_or(line.len(), |(s, _)| s.start), None),
            };
            let mut text = std::borrow::Cow::Borrowed(&line[at..end]);
            let mut tw = r.measure_single_line_text_width(&text, size, 500);
            // No room for the next name: say that there is more.
            let last = end < line.len() && px + tw + 26.0 > right;
            if last {
                text = format!("{text}…").into();
                tw = r.measure_single_line_text_width(&text, size, 500);
            }
            let rect = RectF::new(px, y, (tw + 2.0).min(right - px), 26.0);
            let hit = RectF::new(px, y - 1.0, rect.w, 28.0);
            let hov = action.is_some() && my >= TOP_BAR_GUARD_H && hit.contains(mx, my);
            let color = if action.is_some() { Theme::accent() } else { plain };
            r.draw_text_raw(&text, rect, size, 500, color, TextAlign::Left, false, false);
            if hov {
                let ly = y + 23.5;
                r.draw_line(px, ly, px + tw.min(rect.w), ly, color.with_alpha(0.6), 1.0);
            }
            if let Some(action) = action {
                self.hit_regions.push(HitRegion { rect: hit, action });
            }
            if last {
                break;
            }
            px += tw;
            at = end;
        }
    }

    /// Genre, year and quality, then the Hi-Res mark and the platform's own tags. Returns the bottom.
    pub(in crate::app_ui) fn draw_hero_facts(
        &mut self,
        r: &mut D2DRenderer,
        detail: &ContainerDetailData,
        col: &HeroColumn,
        y: f32,
    ) -> f32 {
        const HIRES_W: f32 = 66.0;
        let facts = hero_facts(detail, &self.detail_ui.about);
        let is_hires_tag = |t: &str| t.trim().eq_ignore_ascii_case("Hi-Res");
        let hires = page_is_hires(detail) || self.detail_extra_tags.iter().any(|t| is_hires_tag(t));
        let max_w = col.w.min(560.0);
        // Widths first: a centred line has to know how long it gets.
        let mut used = 0.0;
        let mut facts_w = 0.0;
        if !facts.is_empty() {
            let room = if hires { col.w - HIRES_W - 10.0 } else { col.w };
            facts_w = (r.measure_single_line_text_width(&facts, 12.8, 500) + 2.0).min(room);
            used = facts_w + 8.0;
        }
        if hires {
            used += HIRES_W + 8.0;
        }
        let mut chips: Vec<(&str, f32)> = Vec::new();
        for tag in self.detail_extra_tags.iter().take(4) {
            let t = tag.trim();
            if t.is_empty() || is_hires_tag(t) {
                continue;
            }
            let tw = (r.measure_single_line_text_width(&i18n::translate_ui_text(t), 11.0, 500) + 18.0)
                .clamp(40.0, 180.0);
            if used + tw > max_w && used > 0.0 {
                break;
            }
            chips.push((t, tw));
            used += tw + 6.0;
        }
        if used <= 0.0 {
            return y;
        }
        let ink = Theme::text_secondary();
        let mut px = col.place(used - if chips.is_empty() { 8.0 } else { 6.0 });
        if facts_w > 0.0 {
            let rect = RectF::new(px, y, facts_w, 20.0);
            r.draw_text_raw(&facts, rect, 12.8, 500, ink, TextAlign::Left, true, false);
            px = rect.right() + 8.0;
        }
        if hires {
            let badge = RectF::new(px, y + 1.5, HIRES_W, 17.0);
            r.draw_hires_badge(badge, false, ink);
            px = badge.right() + 8.0;
        }
        for (t, tw) in chips {
            let chip = RectF::new(px, y, tw, 20.0);
            r.fill_rounded_rect(chip, 10.0, Theme::control_fill());
            if !Theme::is_light() {
                r.stroke_rounded_rect(chip, 10.0, Theme::control_border(), 1.0);
            }
            r.draw_text(t, chip.inset(6.0, 0.0), 11.0, 500, ink, TextAlign::Center, true, false);
            px += tw + 6.0;
        }
        y + 20.0
    }

    /// Three lines of the description that scroll in place; “更多” opens all of it. Returns the bottom.
    pub(in crate::app_ui) fn draw_hero_description(
        &mut self,
        r: &mut D2DRenderer,
        text: &str,
        x: f32,
        y: f32,
        w: f32,
        room: f32,
    ) -> f32 {
        const SIZE: f32 = 13.5;
        let ink = Theme::text_secondary();
        let w = w.min(560.0);
        // Whole lines only, so that none is cut in half.
        let line_h = r.measure_wrapped_text_height("国g", w, SIZE, 400).clamp(12.0, 30.0);
        let folded_h = line_h * ((room.min(62.0) + 1.0) / line_h).floor().max(1.0);
        let short_h = r.measure_wrapped_text_height(text, w, SIZE, 400);
        if short_h <= folded_h + 1.0 {
            self.detail_desc_scroll_y = 0.0;
            self.detail_desc_scroll_target_y = 0.0;
            self.detail_desc_scroll_vel_y = 0.0;
            let rect = RectF::new(x, y, w, folded_h);
            r.draw_text(text, rect, SIZE, 400, ink, TextAlign::Left, false, true);
            return y + short_h;
        }
        let label = i18n::ui_label(if self.detail_ui.desc_open { "收起" } else { "更多" });
        let label_w = r.measure_single_line_text_width(&label, 12.8, 600) + 4.0;
        let text_w = (w - label_w - 12.0).max(80.0);
        let full_h = r.measure_wrapped_text_height(text, text_w, SIZE, 400);
        let open_t = self.detail_ui.desc_spring.value.clamp(0.0, 1.0);
        let box_h = folded_h + (full_h - folded_h).max(0.0) * open_t;
        let rect = RectF::new(x, y, text_w, box_h);

        let max_sc = (full_h - box_h + 2.0).max(0.0) * (1.0 - open_t);
        self.detail_desc_max_scroll_y = max_sc;
        self.detail_desc_scroll_target_y = self.detail_desc_scroll_target_y.clamp(0.0, max_sc);
        self.detail_desc_scroll_y = self.detail_desc_scroll_y.clamp(0.0, max_sc);
        if !self.detail_ui.desc_open {
            self.detail_desc_rect = rect;
        }
        let sc = self.detail_desc_scroll_y;
        if sc < 0.5 && open_t <= 0.0 {
            // At rest the text ends in "…" instead of a line that is half faded.
            let shown = i18n::translate_ui_text(text);
            r.push_clip(rect);
            r.draw_text_wrapped_ellipsis(&shown, rect, SIZE, 400, ink, TextAlign::Left);
            r.pop_clip();
        } else {
            let top_fade = (sc * 1.1).clamp(0.0, 13.0);
            let bot_fade = ((max_sc - sc) * 1.1).clamp(0.0, (folded_h * 0.3).min(15.0));
            r.push_clip(rect);
            let faded = (top_fade > 0.2 || bot_fade > 0.2)
                && r.push_scroll_box_fade_layer(rect, top_fade, bot_fade);
            let body = RectF::new(x, y - sc, text_w, full_h + 8.0);
            r.draw_text(text, body, SIZE, 400, ink, TextAlign::Left, false, true);
            if faded {
                r.pop_layer();
            }
            r.pop_clip();
        }

        let link = RectF::new(x + w - label_w, rect.bottom() - 19.0, label_w, 18.0);
        let hit = RectF::new(link.x - 8.0, link.y - 5.0, link.w + 16.0, 28.0);
        let hov = self.mouse_pos.1 >= TOP_BAR_GUARD_H
            && hit.contains(self.mouse_pos.0, self.mouse_pos.1);
        let color = if hov { Theme::accent() } else { Theme::text_primary() };
        r.draw_text_raw(&label, link, 12.8, 600, color, TextAlign::Right, true, false);
        self.hit_regions.push(HitRegion {
            rect: hit,
            action: UiAction::ToggleDetailDescription,
        });
        rect.bottom()
    }

    pub(in crate::app_ui) fn detail_filter_focused(&self) -> bool {
        self.detail_ui.filter_focused
            && matches!(self.route, PageRoute::ContainerDetail { .. })
            && !self.show_lyrics_overlay
            && !self.show_settings_overlay
    }

    /// Long playlists have a field to find a song in them. Bilibili folders load page by page, so it
    /// would miss some there.
    pub(in crate::app_ui) fn has_detail_filter(&self, detail: &ContainerDetailData) -> bool {
        !self.detail_ui.filter.is_empty()
            || (detail.tracks.len() > 12
                && !detail.kind.contains("album")
                && !is_artist_media_kind(&detail.kind)
                && self.settings.playback_backend != PlaybackBackend::Bilibili)
    }

    /// Typing brings the field back when it has scrolled away, as on the library pages.
    pub(in crate::app_ui) fn reveal_detail_filter(&mut self) {
        let view = self.scroll_state(key_focus::Scroller::Page).0;
        let h = self.detail_ui.filter_rect.h.max(32.0);
        let shown = |scroll: f32| {
            let y = self.detail_ui.filter_y - scroll;
            y >= view.y && y + h <= view.bottom()
        };
        if shown(self.scroll_y) && shown(self.scroll_target_y) {
            return;
        }
        let to = if shown(0.0) { 0.0 } else { (self.detail_ui.filter_y - view.y - 12.0).max(0.0) };
        self.scroll_restore = None;
        self.scroll_y = to;
        self.scroll_target_y = to;
        self.scroll_vel_y = 0.0;
    }

    pub(in crate::app_ui) fn draw_detail_filter(&mut self, r: &mut D2DRenderer, rect: RectF) {
        self.detail_ui.filter_rect = rect;
        self.detail_ui.filter_y = rect.y + self.scroll_y;
        let focused = self.detail_ui.filter_focused;
        let has_text = !self.detail_ui.filter.is_empty();
        let hov = self.mouse_pos.1 >= TOP_BAR_GUARD_H
            && rect.contains(self.mouse_pos.0, self.mouse_pos.1);
        let flat = self.glass_off() || !self.settings.search_bar_glass_enabled;
        let focus_t = if focused { 1.0 } else { 0.0 };
        r.draw_liquid_glass_input_field(
            rect,
            rect.h * 0.5,
            GlassBtnVariant::Subtle,
            hov,
            self.mouse_pos,
            flat,
            focus_t,
            1.0 + 0.35 * focus_t,
        );
        // White on a white page.
        if !focused && Theme::is_light() {
            r.stroke_rounded_rect(rect, rect.h * 0.5, Theme::separator(), 1.0);
        }
        let icon = RectF::new(rect.x + 12.0, rect.center_y() - 6.5, 13.0, 13.0);
        let ink = if focused { Theme::text_primary() } else { Theme::text_secondary() };
        r.draw_icon(SfIcon::Search, icon, ink);
        let text_w = rect.w - if has_text { 62.0 } else { 44.0 };
        let text_r = RectF::new(rect.x + 31.0, rect.y, text_w.max(24.0), rect.h);
        if !has_text && !focused {
            let ink = Theme::text_secondary();
            r.draw_text("在播放列表中查找", text_r, 12.8, 400, ink, TextAlign::Left, true, false);
        }
        self.hit_regions.push(HitRegion { rect, action: UiAction::FocusDetailFilter });
        if focused {
            let style = FieldTextStyle {
                size: 12.8,
                weight: 500,
                color: Theme::text_primary(),
                accent: Theme::accent(),
                mono: false,
            };
            self.draw_focused_text_field(r, TextFieldId::DetailFilter, text_r, style);
        } else if has_text {
            let ink = Theme::text_primary();
            r.draw_text_raw(&self.detail_ui.filter, text_r, 12.8, 500, ink, TextAlign::Left, true, false);
        }
        if has_text {
            let hit = RectF::new(rect.right() - 30.0, rect.y, 30.0, rect.h);
            let over = hov && hit.contains(self.mouse_pos.0, self.mouse_pos.1);
            let ink = if over { Theme::text_primary() } else { Theme::text_secondary() };
            r.draw_icon(
                SfIcon::WinClose,
                RectF::new(hit.center_x() - 6.5, hit.center_y() - 5.0, 10.0, 10.0),
                ink,
            );
            self.hit_regions.push(HitRegion { rect: hit, action: UiAction::ClearDetailFilter });
        }
    }

    /// Clickable column titles above a list of songs. Returns the top of the first row.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::app_ui) fn draw_sort_header(
        &mut self,
        r: &mut D2DRenderer,
        x0: f32,
        y: f32,
        w: f32,
        cols: &TrackRowColumns,
        mode: DetailSortMode,
        on_click: fn(DetailSortField) -> UiAction,
    ) -> f32 {
        let lang = i18n::active_resolved_language();
        let (mx, my) = self.mouse_pos;
        let columns = [
            (DetailSortField::Title, Some((cols.title_x, cols.title_right - cols.title_x))),
            (DetailSortField::Artist, cols.artist),
            (DetailSortField::Album, cols.album),
            (DetailSortField::Duration, Some((cols.dur_x, 58.0))),
        ];
        for (field, place) in columns {
            let Some((cx, cw)) = place else { continue };
            let label = sort_column_title(field, lang);
            let on = mode.field == field;
            let tw = r.measure_single_line_text_width(label, 11.8, 600);
            let right = field == DetailSortField::Duration;
            let left = if right { x0 + cx + cw - tw } else { x0 + cx };
            let hit = if right {
                RectF::new(left - 22.0, y, tw + 28.0, SORT_HEADER_H)
            } else {
                RectF::new(left - 8.0, y, (tw + 34.0).min(cw + 8.0), SORT_HEADER_H)
            };
            let hov = my >= TOP_BAR_GUARD_H && hit.contains(mx, my);
            let ink = if on || hov { Theme::text_primary() } else { Theme::text_secondary() };
            let text = RectF::new(left, y, tw + 2.0, SORT_HEADER_H);
            r.draw_text_raw(label, text, 11.8, 600, ink, TextAlign::Left, true, false);
            if on {
                let gx = if right { left - 15.0 } else { left + tw + 5.0 };
                let glyph = RectF::new(gx, y + (SORT_HEADER_H - 10.0) * 0.5, 10.0, 10.0);
                let icon = if mode.descending { SfIcon::ChevronDown } else { SfIcon::ChevronUp };
                r.draw_icon(icon, glyph, ink);
            }
            self.hit_regions.push(HitRegion {
                rect: hit,
                action: on_click(field),
            });
        }
        let bottom = y + SORT_HEADER_H;
        r.draw_line(x0, bottom, x0 + w, bottom, Theme::separator(), 1.0);
        bottom
    }

    /// Date, number of songs, running time and copyright below the list. Returns the bottom.
    pub(in crate::app_ui) fn draw_detail_footer(
        &mut self,
        r: &mut D2DRenderer,
        detail: &ContainerDetailData,
        tracks: &[AgentTrackInput],
        x0: f32,
        y: f32,
        w: f32,
    ) -> f32 {
        const LINE: f32 = 19.0;
        if tracks.is_empty() {
            return y;
        }
        let about = &self.detail_ui.about;
        let date = release_date(detail, about)
            .and_then(|d| long_date(d, i18n::active_resolved_language()));
        let rights = about.copyright.as_deref().filter(|c| !c.is_empty());
        let lines = 1 + date.is_some() as usize + rights.is_some() as usize;
        let top = y + 16.0;
        let bottom = top + lines as f32 * LINE;
        if top > r.logical_height() || bottom < 0.0 {
            return bottom;
        }
        let ink = Theme::text_secondary();
        let mut ly = top;
        let mut line = |r: &mut D2DRenderer, text: &str| {
            let rect = RectF::new(x0, ly, w, LINE);
            r.draw_text_raw(text, rect, 12.4, 400, ink, TextAlign::Left, true, false);
            ly += LINE;
        };
        if let Some(d) = date {
            line(r, &d);
        }
        let total: f64 = tracks.iter().map(|t| t.duration_sec.max(0.0)).sum();
        line(r, &i18n::translate_ui_text(&songs_and_length(tracks.len(), total)));
        if let Some(c) = rights {
            line(r, c);
        }
        bottom
    }

    /// What the page says when there is nothing to list. Returns the bottom.
    pub(in crate::app_ui) fn draw_empty_tracks(
        &mut self,
        r: &mut D2DRenderer,
        detail: &ContainerDetailData,
        x0: f32,
        y: f32,
        w: f32,
    ) -> f32 {
        let filtered = !self.detail_ui.filter.is_empty() && !detail.tracks.is_empty();
        let (icon, title, body) = if filtered {
            (SfIcon::Search, "没有匹配的歌曲", "请检查拼写，或换个关键词。")
        } else if detail.kind.contains("playlist") {
            (SfIcon::MusicNote, "没有歌曲", "添加到此播放列表的歌曲会显示在这里。")
        } else {
            (SfIcon::MusicNote, "没有歌曲", "这里暂时没有可以播放的歌曲。")
        };
        let actions =
            if filtered { vec![("清除筛选", UiAction::ClearDetailFilter)] } else { Vec::new() };
        let state = EmptyState { icon, title, body, actions, accent: Theme::accent() };
        self.draw_empty_state(r, x0, y + 20.0, w, state) + 20.0
    }

    /// Text button at the right end of a section heading.
    pub(in crate::app_ui) fn draw_heading_link(
        &mut self,
        r: &mut D2DRenderer,
        label: &str,
        right: f32,
        y: f32,
        max_w: f32,
        action: UiAction,
    ) -> f32 {
        let label = i18n::translate_ui_text(label);
        let tw = r.measure_single_line_text_width(&label, 12.6, 500);
        let lw = (tw + 6.0).min(max_w);
        let hit = RectF::new(right - lw - 8.0, y, lw + 16.0, 28.0);
        let hov = self.mouse_pos.1 >= TOP_BAR_GUARD_H
            && hit.contains(self.mouse_pos.0, self.mouse_pos.1);
        let ink = if hov { Theme::text_primary() } else { Theme::accent() };
        let rect = RectF::new(right - lw, y, lw, 28.0);
        r.draw_text_raw(&label, rect, 12.6, 500, ink, TextAlign::Right, true, false);
        self.hit_regions.push(HitRegion { rect: hit, action });
        lw
    }

    /// Top songs of an artist in two or three columns, read downwards. Returns the bottom.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::app_ui) fn draw_top_songs(
        &mut self,
        r: &mut D2DRenderer,
        tracks: &[AgentTrackInput],
        x0: f32,
        y: f32,
        w: f32,
        style: &TrackRowStyle<'_>,
    ) -> f32 {
        const GAP: f32 = 30.0;
        let cols = top_song_columns(w);
        let folded = top_songs_shown(tracks.len(), cols, false);
        let shown = top_songs_shown(tracks.len(), cols, self.detail_ui.all_top_songs);
        let mut heading_w = w;
        if folded < tracks.len() {
            let label = if self.detail_ui.all_top_songs {
                "收起".to_string()
            } else {
                format!("查看全部 ({}) ›", tracks.len())
            };
            let lw = self.draw_heading_link(
                r,
                &label,
                x0 + w,
                y,
                w * 0.45,
                UiAction::ToggleAllTopSongs,
            );
            heading_w = (w - lw - 16.0).max(120.0);
        }
        r.draw_text(
            "热门歌曲",
            RectF::new(x0, y, heading_w, 28.0),
            20.0,
            700,
            Theme::text_primary(),
            TextAlign::Left,
            true,
            false,
        );
        let top = y + 34.0;
        let rows = shown.div_ceil(cols);
        let row_h = style.row_height();
        let cell_w = (w - GAP * (cols - 1) as f32) / cols as f32;
        let win_h = r.logical_height();
        let show_source_badge = self.settings.playback_backend.is_apple_music();
        let reserve = self.lists_quick_button(tracks);
        let reveal_t = self.detail_load_fx.tracks_reveal_t;
        for row in 0..rows {
            let ry = top + row as f32 * row_h;
            if ry > win_h + 560.0 || ry + row_h < -360.0 {
                continue;
            }
            let (alpha, dy) =
                eval_detail_track_row_reveal(reveal_t, row, self.settings.reduce_motion);
            for col in 0..cols {
                let idx = row + col * rows;
                let Some(tr) = tracks[..shown].get(idx) else { continue };
                if let Some(ref u) = tr.artwork_url {
                    self.request_artwork_sized(r, u, false, 160);
                }
                if ry > win_h || ry + row_h < 0.0 || alpha <= 0.004 {
                    continue;
                }
                if tr.artwork_url.is_none() {
                    self.enqueue_viewport_coverless_local_track(tr);
                }
                let cx = x0 + col as f32 * (cell_w + GAP);
                let layer = RectF::new(cx - 10.0, ry + dy - 2.0, cell_w + 20.0, row_h + 4.0);
                let pushed = alpha < 0.995 && r.push_opacity_layer(layer, alpha);
                self.draw_track_row(
                    r,
                    cx,
                    ry + dy,
                    cell_w,
                    tr,
                    idx,
                    TrackListSource::DetailTracks,
                    style,
                    show_source_badge,
                    reserve,
                );
                if pushed {
                    r.pop_layer();
                }
            }
        }
        top + rows as f32 * row_h
    }
}

pub(in crate::app_ui) fn top_song_columns(w: f32) -> usize {
    match w {
        w if w < 640.0 => 1,
        w if w < 1100.0 => 2,
        _ => 3,
    }
}

/// How many top songs the page lists before “查看全部”. Never hides just one or two.
pub(in crate::app_ui) fn top_songs_shown(total: usize, cols: usize, all: bool) -> usize {
    let cap = if cols == 1 { 5 } else { cols * 4 };
    if all || total <= cap + 2 {
        total
    } else {
        cap
    }
}
