//! What a screen reader learns of a frame: the names, roles and states of everything that can be
//! clicked and the texts in between, in reading order.
//!
//! Names come from the texts that were drawn on a region, or from its tooltip where it shows only
//! an icon. What a screen reader asks for takes the same way as a click.
use super::key_focus::{
    action_key, debug_key, is_list_item, is_reachable_in_lyrics, FocusScope, ScopeKind, Scroller,
    Zone,
};
use super::settings_widgets::DrawnControl;
use super::settings_window::{SettingsSpot, Spot};
use super::*;
use crate::accessibility::{
    self, Bounds, Landmark, Node, Range, Request, Role, Scroll, Tree, Voice,
};
use crate::d2d_renderer::{DrawnText, FrameTexts};
use std::time::Duration;

/// While something moves, the tree follows at this pace.
const PACE: Duration = Duration::from_millis(120);
/// A window that only moves its progress bar redraws nothing else.
const IDLE_PACE: Duration = Duration::from_secs(1);
/// Buttons up to this size show an icon; a text on them is a badge or a number.
const ICON_BUTTON: f32 = 52.0;

#[derive(Clone, Copy, Debug)]
enum Target {
    Region { key: u64, rect: RectF },
    Lyrics { key: u64, rect: RectF },
    Scroll(Scroller),
    /// Name in the dialog for a playlist, which has the keyboard anyway.
    PlaylistName,
    Settings { key: u64, rect: RectF },
    SettingsScroll,
}

#[derive(Default)]
pub(in crate::app_ui) struct A11y {
    texts: FrameTexts,
    targets: HashMap<u64, Target>,
    built: Option<Instant>,
    scale: f32,
    /// Layer of the frame that the settings were drawn in.
    pub settings_layer: usize,
    /// Of the settings in their own window.
    settings_targets: HashMap<u64, Target>,
    settings_built: Option<Instant>,
    /// The last frame was drawn without being written down.
    behind: bool,
    page: u64,
    song: (String, String),
    banner: Option<Instant>,
}

/// An element before it has its place in the tree.
struct Part {
    rect: RectF,
    zone: Zone,
    node: Node,
    target: Option<Target>,
    focused: bool,
    /// Place of the row or card that this button belongs to.
    owner: Option<RectF>,
}

/// A place that can be pressed, and the texts drawn on it.
struct Place<'a> {
    /// Number of its hit region.
    i: usize,
    key: u64,
    rect: RectF,
    zone: Zone,
    texts: Vec<&'a DrawnText>,
}

/// A text, the part of the window it belongs to and whether a bar floats above it.
type Zoned<'a> = (&'a DrawnText, Zone, bool);

/// Gives every text to the smallest place it stands on. Returns the others that can be seen.
fn hand_out<'a>(
    places: &mut [Place<'a>],
    texts: impl Iterator<Item = Zoned<'a>>,
) -> Vec<(&'a DrawnText, Zone)> {
    let mut loose = Vec::new();
    // What is left to see of a password or token is not to be read out either.
    for (t, zone, covered) in texts.filter(|(t, ..)| !t.text.contains("•••")) {
        let (x, y) = (t.rect.center_x(), t.rect.center_y());
        let on = places
            .iter_mut()
            .filter(|p| p.zone == zone && p.rect.contains(x, y))
            .min_by(|a, b| (a.rect.w * a.rect.h).total_cmp(&(b.rect.w * b.rect.h)));
        match on {
            Some(place) => place.texts.push(t),
            None if covered || !t.text.chars().any(char::is_alphanumeric) => {}
            // A shadow is the same text once more.
            None if loose.last().is_some_and(|(l, _): &(&DrawnText, _)| {
                l.text == t.text && distance(l.rect, t.rect) < 3.0
            }) => {}
            None => loose.push((t, zone)),
        }
    }
    loose
}

fn union(a: RectF, b: RectF) -> RectF {
    let (x, y) = (a.x.min(b.x), a.y.min(b.y));
    RectF::new(x, y, a.right().max(b.right()) - x, a.bottom().max(b.bottom()) - y)
}

fn bounds(r: RectF) -> Bounds {
    Bounds { x: r.x, y: r.y, w: r.w, h: r.h }
}

fn label(text: &str) -> String {
    i18n::ui_label(text).into_owned()
}

fn distance(a: RectF, b: RectF) -> f32 {
    (a.center_x() - b.center_x()).abs() + (a.center_y() - b.center_y()).abs()
}

fn clock(sec: f64) -> String {
    let s = sec.max(0.0) as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

/// Row by row, left to right.
fn sort_reading_order<T>(items: &mut [T], rect: impl Fn(&T) -> RectF) {
    items.sort_by(|a, b| rect(a).y.total_cmp(&rect(b).y));
    let mut start = 0;
    while start < items.len() {
        let mid = rect(&items[start]).center_y();
        let len = items[start..].iter().take_while(|p| rect(p).y < mid).count().max(1);
        items[start..start + len].sort_by(|a, b| rect(a).x.total_cmp(&rect(b).x));
        start += len;
    }
}

/// `sort_reading_order`, with the buttons of a row or card right behind it.
fn sort_parts(parts: &mut Vec<Part>) {
    let (mut own, mut rest): (Vec<Part>, Vec<Part>) =
        parts.drain(..).partition(|p| p.owner.is_some());
    sort_reading_order(&mut rest, |p| p.rect);
    sort_reading_order(&mut own, |p| p.rect);
    for p in own.into_iter().rev() {
        let row = rest.iter().position(|o| Some(o.rect) == p.owner);
        rest.insert(row.map_or(rest.len(), |i| i + 1), p);
    }
    *parts = rest;
}

/// Such as "3:42".
fn is_clock(text: &str) -> bool {
    text.contains(':') && text.chars().all(|c| c.is_ascii_digit() || c == ':')
}

/// Level of a text that is large enough for a heading, else 0.
fn heading_level(t: &DrawnText) -> u8 {
    match t.size {
        s if s >= 25.5 => 1,
        s if s >= 21.5 || (s >= 16.5 && t.weight >= 600) => 2,
        _ => 0,
    }
}

/// The texts of a row or button as one name, the duration last. The number in front of a song
/// says nothing.
fn joined(texts: &[&DrawnText]) -> String {
    let mut texts = texts.to_vec();
    sort_reading_order(&mut texts, |t| t.rect);
    texts.sort_by_key(|t| is_clock(&t.text));
    let is_number = |t: &str| t.chars().all(|c| c.is_ascii_digit());
    let from = usize::from(texts.len() > 1 && is_number(&texts[0].text));
    let mut out = String::new();
    let mut last = "";
    for t in &texts[from..] {
        // A shadow is the same text once more.
        let text = t.text.trim_end_matches([' ', '›']);
        if text == last || !text.chars().any(char::is_alphanumeric) {
            continue;
        }
        if !out.is_empty() {
            out.push_str(", ");
        }
        out.push_str(text);
        last = text;
    }
    out
}

/// The row or card that the button `s` stands on or right behind.
fn owner_of<'p, 'a>(s: &Place<'a>, places: &'p [Place<'a>]) -> Option<&'p Place<'a>> {
    let (x, y) = (s.rect.center_x(), s.rect.center_y());
    let size = |p: &Place| p.rect.w * p.rect.h;
    let larger = |p: &&Place| p.zone == s.zone && size(p) > size(s) * 1.5;
    let on = places.iter().filter(larger).filter(|p| p.rect.contains(x, y));
    let behind = |p: &&Place| {
        p.rect.w > 400.0 && p.rect.contains(p.rect.x + 1.0, y) && (0.0..40.0).contains(&(x - p.rect.right()))
    };
    on.min_by(|a, b| size(a).total_cmp(&size(b)))
        .or_else(|| places.iter().filter(larger).find(behind))
}

/// What a row or card is called.
fn title_of(texts: &[&DrawnText]) -> String {
    let words = texts.iter().filter(|t| t.text.chars().any(char::is_alphabetic));
    let first = words.min_by(|a, b| {
        b.size.total_cmp(&a.size).then(a.rect.y.total_cmp(&b.rect.y)).then(a.rect.x.total_cmp(&b.rect.x))
    });
    first.map(|t| t.text.clone()).unwrap_or_default()
}

fn is_scenery(action: &UiAction) -> bool {
    matches!(
        action,
        UiAction::SwallowClick | UiAction::ScrubPageScrollbar { .. } | UiAction::ScrubAlphaIndex(_)
    )
}

fn is_text_field(action: &UiAction) -> bool {
    matches!(
        action,
        UiAction::FocusSearch
            | UiAction::FocusLocalFilter
            | UiAction::FocusDetailFilter
            | UiAction::FocusNasField(_)
            | UiAction::FocusCustomSourceUrlInput
            | UiAction::FocusLyricsLanguageSearch
            | UiAction::FocusNetworkProxyUrl(_)
            | UiAction::FocusBiliDanmakuBlockInput
            | UiAction::FocusBiliDanmakuInput
            | UiAction::NetEaseInboxFocusComposer
            | UiAction::PluginFocusInput(_)
            | UiAction::FocusTokenBox
    )
}

/// Fields whose text a screen reader must not say.
fn is_secret_field(action: &UiAction) -> bool {
    matches!(
        action,
        UiAction::FocusNasField(2)
            | UiAction::FocusTokenBox
            | UiAction::PluginFocusInput(page_plugins::PluginFocusedInput::SecretField { .. })
    )
}

/// Whether a control has to be told apart by the text of its row. The row of a button that shows
/// only an icon is about something else.
fn needs_name(node: &Node) -> bool {
    let icon = node.role == Role::Button && node.rect.w <= ICON_BUTTON;
    node.role == Role::Tab || (node.name.is_empty() && !icon)
}

/// Names of what shows no text and has no tooltip.
fn plain_name(action: &UiAction) -> Option<&'static str> {
    Some(match action {
        UiAction::ScrubMiniPlayerSeek(_) => "播放进度",
        UiAction::ScrubPopoverVolume(_) | UiAction::ScrubVerticalVolume(_) => "音量",
        UiAction::FocusSearch | UiAction::FocusLocalFilter => "搜索",
        UiAction::FocusDetailFilter => "在播放列表中查找",
        UiAction::FocusTokenBox => "Media-User-Token",
        UiAction::WindowMinimize => "最小化",
        UiAction::WindowToggleMaximize => "最大化",
        UiAction::Comments(CommentsModalAction::Refresh) => "刷新",
        UiAction::LocalBatchToggleSelectAll => "全选",
        UiAction::SetThemeColor(_, None) => "默认",
        UiAction::NetEaseInboxFocusComposer => "输入私信内容，Enter 发送",
        UiAction::FocusBiliDanmakuInput => "点我发弹幕",
        UiAction::FocusCustomSourceUrlInput => "粘贴 .js 链接",
        UiAction::PluginFocusInput(PluginFocusedInput::Url) => "插件链接",
        UiAction::Navigate(PageRoute::Settings) | UiAction::OpenSettingsToDiagnostics => "设置",
        UiAction::PlayContainer { shuffle: true, .. }
        | UiAction::PlayDetailTracks { shuffle: true, .. } => "随机播放",
        UiAction::PlayContainer { .. }
        | UiAction::PlayDetailTracks { .. }
        | UiAction::PlayTrackList { .. }
        | UiAction::PlayLocalVisibleTracks { .. } => "播放",
        UiAction::WindowClose
        | UiAction::CloseQrZoomModal
        | UiAction::CloseArtistPicker
        | UiAction::ClosePlaylistTransferModal
        | UiAction::CloseListenTogetherModal
        | UiAction::CloseNetEaseInbox
        | UiAction::CloseNetEaseCreatePlaylist
        | UiAction::CloseSettingsOverlay
        | UiAction::CloseLocalFolderPickerModal
        | UiAction::CloseBiliVideoPopover
        | UiAction::ClosePromptCancel
        | UiAction::CloseUpdateModal
        | UiAction::DismissWhatsNewModal
        | UiAction::DismissBanner
        | UiAction::Comments(CommentsModalAction::Close) => "关闭窗口",
        _ => return None,
    })
}

impl AppUi {
    /// Before a frame: has its texts written down if somebody reads them. Such a frame draws
    /// everything, so while something moves only some of them are.
    pub(in crate::app_ui) fn begin_a11y(&mut self, r: &D2DRenderer) {
        let hwnd = self.wake_hwnd as isize;
        if hwnd == 0 || !accessibility::is_watched(hwnd) {
            return;
        }
        let rested = self.a11y.built.is_none_or(|t| t.elapsed() >= PACE);
        self.a11y.behind = !rested && self.moves_besides_playback();
        if !self.a11y.behind {
            r.text_log.arm();
        }
    }

    /// After a frame: publishes what it showed.
    pub(in crate::app_ui) fn end_a11y(&mut self, r: &D2DRenderer) {
        let hwnd = self.wake_hwnd as isize;
        if hwnd == 0 || !accessibility::is_open(hwnd) {
            return;
        }
        if !accessibility::is_watched(hwnd) {
            self.announce_news(hwnd, None);
            return;
        }
        if self.a11y.behind && !self.moves_besides_playback() {
            self.a11y.behind = false;
            accessibility::want_frame(hwnd);
        }
        match r.text_log.take() {
            Some(texts) => self.a11y.texts = texts,
            None if self.a11y.built.is_some_and(|t| t.elapsed() < IDLE_PACE) => return,
            None => {}
        }
        self.a11y.built = Some(Instant::now());
        self.a11y.scale = r.dpi_scale;
        let tree = self.describe_frame();
        self.announce_news(hwnd, Some(&tree));
        accessibility::publish(hwnd, tree);
    }

    /// What follows covers what was drawn so far.
    pub(in crate::app_ui) fn next_a11y_layer(&self, r: &D2DRenderer) {
        r.text_log.next_layer(self.hit_regions.len());
    }

    #[cfg(test)]
    pub(in crate::app_ui) fn describe_for_test(&mut self, r: &D2DRenderer) -> Tree {
        self.a11y.texts = r.text_log.take().unwrap_or_default();
        self.a11y.scale = r.dpi_scale;
        let tree = self.describe_frame();
        for n in tree.nodes().iter().filter(|n| n.name.is_empty() && n.press) {
            let key = match self.a11y.targets.get(&n.id) {
                Some(Target::Region { key, .. } | Target::Settings { key, .. }) => *key,
                _ => continue,
            };
            let h = self.hit_regions.iter().find(|h| action_key(&h.action) == key);
            println!("[a11y] no name: {:?} {:?}", h.map(|h| &h.action), n.rect);
        }
        tree
    }

    /// Says what happens away from the focus: messages, the next song, the page that opened.
    fn announce_news(&mut self, hwnd: isize, tree: Option<&Tree>) {
        let banner = self.banner_text.as_ref().map(|(_, _, at)| *at);
        if std::mem::replace(&mut self.a11y.banner, banner) != banner {
            if let Some((text, is_error, _)) = &self.banner_text {
                let voice = if *is_error { Voice::Urgent } else { Voice::Polite };
                accessibility::announce(hwnd, &i18n::translate_ui_text(text), voice, "message");
            }
        }
        let (title, artist) = (&self.smtc.title, &self.smtc.artist);
        if self.a11y.song.0 != *title || self.a11y.song.1 != *artist {
            // The song that is on when the screen reader comes is no news.
            if self.is_window_focused && !self.a11y.song.0.is_empty() && !title.is_empty() {
                let mut text = format!("{}: {title}", label("正在播放"));
                if !artist.is_empty() {
                    text = format!("{text}, {artist}");
                }
                accessibility::announce(hwnd, &text, Voice::Polite, "song");
            }
            self.a11y.song = (title.clone(), artist.clone());
        }
        let Some(tree) = tree else {
            return;
        };
        let scope = self.focus_scope();
        if scope.kind == ScopeKind::Page && self.a11y.page != scope.place {
            let title = tree.nodes().iter().find(|n| n.landmark == Some(Landmark::Main));
            if let Some(title) = title.filter(|n| !n.name.is_empty()) {
                if self.a11y.page != 0 {
                    accessibility::announce(hwnd, &title.name, Voice::Polite, "page");
                }
                self.a11y.page = scope.place;
            }
        }
    }

    fn describe_frame(&mut self) -> Tree {
        let frame = std::mem::take(&mut self.a11y.texts);
        let window = RectF::new(0.0, 0.0, self.last_win_w, self.last_win_h);
        let mut tree = Tree::new(
            Node {
                role: Role::Window,
                name: "AM Light".into(),
                rect: bounds(window),
                ..Node::default()
            },
            self.a11y.scale,
        );
        self.a11y.targets.clear();
        if self.show_settings_overlay && !self.settings_overlay_has_child_modal() {
            if let Some(surface) = self.settings_overlay_surface.take() {
                let panel = self.settings_overlay_rect;
                let dialog = tree.add(
                    0,
                    Node {
                        id: debug_key(&"settings"),
                        role: Role::Dialog,
                        name: label("设置"),
                        rect: bounds(panel),
                        focusable: true,
                        ..Node::default()
                    },
                );
                tree.set_focus(dialog);
                let texts = frame.texts.iter().filter(|t| t.layer == self.a11y.settings_layer);
                let texts = texts.collect();
                let targets =
                    self.describe_settings(&mut tree, dialog, &surface, (panel.x, panel.y), texts);
                self.a11y.targets = targets;
                self.settings_overlay_surface = Some(surface);
                self.a11y.texts = frame;
                return tree;
            }
        }
        let scope = self.focus_scope();
        let parts = match scope.kind {
            ScopeKind::Lyrics => self.lyrics_parts(&frame),
            _ => self.region_parts(&scope, &frame),
        };
        self.add_parts(&mut tree, &scope, &frame, parts);
        self.a11y.texts = frame;
        tree
    }

    fn add_parts(
        &mut self,
        tree: &mut Tree,
        scope: &FocusScope,
        frame: &FrameTexts,
        parts: Vec<Part>,
    ) {
        let mut zones: [Vec<Part>; 4] = Default::default();
        for p in parts {
            zones[p.zone as usize].push(p);
        }
        let wanted = self.focused_key(scope);
        let mut focus = (0, f32::MAX);
        for (zone, mut parts) in
            [Zone::Sidebar, Zone::TopBar, Zone::Content, Zone::Player].into_iter().zip(zones)
        {
            if parts.is_empty() {
                continue;
            }
            sort_parts(&mut parts);
            let (node, scroller) = self.container(scope, zone, frame, &parts);
            let in_menu = node.role == Role::Menu;
            let at = tree.add(0, node);
            if let Some(s) = scroller {
                self.a11y.targets.insert(tree.nodes()[at].id, Target::Scroll(s));
            }
            if scope.kind == ScopeKind::Overlay && focus.0 == 0 {
                focus.0 = at;
            }
            let rows = parts.iter().filter(|p| p.node.role == Role::MenuItem).count() as u32;
            let mut row = 0;
            for mut p in parts {
                if in_menu && p.node.role == Role::MenuItem {
                    row += 1;
                    p.node.place = Some((row, rows));
                }
                let child = tree.add(at, p.node);
                if p.focused {
                    focus = (child, 0.0);
                }
                let Some(target) = p.target else {
                    continue;
                };
                self.a11y.targets.insert(tree.nodes()[child].id, target);
                if let (Some((want, near)), Target::Region { key, rect } | Target::Lyrics { key, rect }) =
                    (wanted, target)
                {
                    if key == want && distance(near, rect) < focus.1 {
                        focus = (child, distance(near, rect));
                    }
                }
            }
        }
        tree.set_focus(focus.0);
    }

    /// Key and place of what has the keyboard.
    fn focused_key(&self, scope: &FocusScope) -> Option<(u64, RectF)> {
        if self.menu_owns_the_keyboard() {
            let (sub, i) = self.menu_nav.hot?;
            let row = if sub { &self.menu_nav.sub_rows } else { &self.menu_nav.rows }.get(i)?;
            return Some((action_key(&row.action), row.rect));
        }
        let field = if self.search_focused {
            Some(UiAction::FocusSearch)
        } else {
            match self.focused_text_field() {
                Some(TextFieldId::LocalFilter) => Some(UiAction::FocusLocalFilter),
                Some(TextFieldId::DetailFilter) => Some(UiAction::FocusDetailFilter),
                Some(TextFieldId::NetEaseMessage) => Some(UiAction::NetEaseInboxFocusComposer),
                Some(TextFieldId::Plugin { .. }) => {
                    self.plugins_ui.focused_input.clone().map(UiAction::PluginFocusInput)
                }
                Some(TextFieldId::Nas(i)) => Some(UiAction::FocusNasField(i)),
                Some(TextFieldId::CustomSourceUrl) => Some(UiAction::FocusCustomSourceUrlInput),
                Some(TextFieldId::Proxy(p)) => Some(UiAction::FocusNetworkProxyUrl(p)),
                Some(TextFieldId::Danmaku) => Some(UiAction::FocusBiliDanmakuInput),
                Some(TextFieldId::DanmakuBlocklistInput) => Some(UiAction::FocusBiliDanmakuBlockInput),
                _ => None,
            }
        };
        match field {
            Some(action @ UiAction::FocusSearch) => Some((action_key(&action), self.search_box_rect)),
            Some(action) => Some((action_key(&action), RectF::default())),
            None => self.ring_target(scope),
        }
    }

    fn is_search_field(&self, rect: RectF) -> bool {
        let field = self.search_box_rect;
        rect.contains(field.center_x(), field.center_y()) && rect.w <= field.w + 1.0
    }

    fn is_menu(&self, scope: &FocusScope) -> bool {
        let behind = scope.from.checked_sub(1).and_then(|i| self.hit_regions.get(i));
        scope.kind == ScopeKind::Overlay
            && (scope.place == debug_key(&("panel", false))
                || behind.is_some_and(|h| {
                    matches!(
                        h.action,
                        UiAction::CloseContextMenu
                            | UiAction::CloseSidebarFooterPopover
                            | UiAction::ToggleSidebarFooterPopover
                            | UiAction::CloseLocalMoreMenu
                            | UiAction::LocalBatchClosePlaylistMenu
                            | UiAction::CloseOutputDevicePopover
                            | UiAction::ToggleMorePopover
                    )
                }))
    }

    /// The part of the window that the elements of a zone belong to.
    fn container(
        &self,
        scope: &FocusScope,
        zone: Zone,
        frame: &FrameTexts,
        parts: &[Part],
    ) -> (Node, Option<Scroller>) {
        let area = parts.iter().map(|p| p.rect).reduce(union).unwrap_or_default();
        let mut node = Node {
            id: debug_key(&("zone", scope.kind, zone)),
            rect: bounds(area),
            ..Node::default()
        };
        if scope.kind == ScopeKind::Overlay {
            node.id = debug_key(&("overlay", scope.place, zone));
            if zone == Zone::Player {
                (node.role, node.name) = (Role::Menu, label("更多"));
                return (node, None);
            }
            let behind = scope.from.checked_sub(1).and_then(|i| self.hit_regions.get(i));
            let title = || {
                let layer = frame.layer_of(scope.from.saturating_sub(1));
                // A single letter stands in for the picture of somebody.
                let is_word = |t: &&DrawnText| t.layer >= layer && t.text.chars().nth(1).is_some();
                let texts = frame.texts.iter().filter(is_word);
                let big = |t: &&DrawnText| t.size >= 14.5 && t.weight >= 600;
                texts.clone().find(big).or(texts.clone().next()).map(|t| t.text.clone())
            };
            let queue = scope.place == debug_key(&("panel", true));
            (node.role, node.name) = match behind.map(|h| &h.action) {
                _ if queue => (Role::List, label("待播清单")),
                _ if self.is_menu(scope) => (Role::Menu, label("更多")),
                Some(UiAction::CloseNarrowSidebarOverlay) => (Role::Group, label("侧栏")),
                _ => (Role::Dialog, title().unwrap_or_default()),
            };
            node.focusable = true;
            let scroller = (queue && self.queue_max_scroll_y > 1.0).then_some(Scroller::Queue);
            node.scroll = scroller.map(|s| self.scroll_position(s));
            return (node, scroller);
        }
        let scroller = match zone {
            Zone::Sidebar => Some(Scroller::Sidebar),
            Zone::Content if self.minimal_mode => Some(Scroller::Minimal),
            Zone::Content if scope.kind == ScopeKind::Page => Some(Scroller::Page),
            _ => None,
        }
        .filter(|s| self.scroll_state(*s).3 > 1.0);
        node.scroll = scroller.map(|s| self.scroll_position(s));
        match zone {
            Zone::Sidebar => {
                node.name = label("侧栏");
                node.landmark = Some(Landmark::Navigation);
            }
            Zone::TopBar => {
                node.name = label("工具栏");
                node.role = Role::ToolBar;
            }
            Zone::Player => {
                node.name = label("播放控制栏");
                if scope.kind == ScopeKind::Page {
                    node.role = Role::ToolBar;
                }
            }
            Zone::Content => {
                node.landmark = Some(Landmark::Main);
                let heading = parts.iter().find(|p| p.node.role == Role::Heading);
                node.name = match heading {
                    _ if scope.kind == ScopeKind::Lyrics => label("歌词"),
                    Some(h) => h.node.name.clone(),
                    None => String::new(),
                };
            }
        }
        (node, scroller)
    }

    fn scroll_position(&self, s: Scroller) -> Scroll {
        let (view, _, target, max) = self.scroll_state(s);
        Scroll {
            at: f64::from((target / max.max(1.0)).clamp(0.0, 1.0) * 100.0).round(),
            view: f64::from((view.h / (view.h + max).max(1.0)).clamp(0.0, 1.0) * 100.0).round(),
        }
    }

    fn text_part(t: &DrawnText, zone: Zone) -> Part {
        let level = heading_level(t);
        // A running clock stays the same element, or a reader would lose its place every second.
        let id = match is_clock(t.text.trim_start_matches('-')) {
            true => debug_key(&("clock", zone)),
            false => debug_key(&("text", t.text.as_str())),
        };
        Part {
            rect: t.rect,
            zone,
            node: Node {
                id,
                role: if level > 0 { Role::Heading } else { Role::Text },
                level,
                name: t.text.clone(),
                rect: bounds(t.rect),
                ..Node::default()
            },
            target: None,
            focused: false,
            owner: None,
        }
    }

    /// Zone of a text, and whether one of the bars covers it.
    fn text_zone(&self, scope: &FocusScope, t: &DrawnText) -> (Zone, bool) {
        if scope.kind != ScopeKind::Page {
            return (Zone::Content, false);
        }
        let (x, y) = (t.rect.center_x(), t.rect.center_y());
        if self.minimal_mode {
            let zone = if self.minimal_list_rect.contains(x, y) {
                Zone::Content
            } else if y < self.minimal_list_rect.y {
                Zone::TopBar
            } else {
                Zone::Player
            };
            return (zone, false);
        }
        let on_bar = self.player_fx.bar_slot.is_some_and(|(bar, _)| bar.contains(x, y));
        match (x < self.last_sb_right_x, y < TOP_BAR_GUARD_H, on_bar) {
            (true, ..) => (Zone::Sidebar, false),
            // The page runs on below the bars.
            (_, true, _) | (.., true) if t.layer == 0 => (Zone::Content, true),
            (_, true, _) => (Zone::TopBar, false),
            (.., true) => (Zone::Player, false),
            // Messages and the volume slider float above the page.
            _ if t.layer > 0 => (Zone::Player, false),
            _ => (Zone::Content, false),
        }
    }

    fn region_parts(&self, scope: &FocusScope, frame: &FrameTexts) -> Vec<Part> {
        let window = RectF::new(0.0, 0.0, self.last_win_w, self.last_win_h);
        let mut places: Vec<Place> = Vec::new();
        // The letters beside a long list only serve the pointer.
        let mut letters = RectF::default();
        let submenu = self.submenu_rect(scope);
        let overlay = scope.kind == ScopeKind::Overlay;
        for (i, h) in self.hit_regions.iter().enumerate().skip(scope.from) {
            // The button below an open menu only closes it, like Esc.
            if overlay && matches!(h.action, UiAction::ToggleSidebarFooterPopover) {
                continue;
            }
            let Some(seen) = intersect_rect(h.rect, window).filter(|r| r.w >= 6.0 && r.h >= 6.0) else {
                continue;
            };
            if is_scenery(&h.action) {
                if matches!(h.action, UiAction::ScrubAlphaIndex(_)) {
                    letters = seen;
                }
                // The row whose submenu is open no longer does anything.
                if submenu.w < 1.0 || seen.h > 44.0 || !matches!(h.action, UiAction::SwallowClick) {
                    continue;
                }
            }
            let zone = match submenu.contains(seen.center_x(), seen.center_y()) {
                true => Zone::Player,
                false => self.focus_zone(scope, i, h.rect),
            };
            let key = action_key(&h.action);
            // A card may have one region for the cover and one for the title.
            if let Some(same) = places.iter_mut().find(|o| {
                o.key == key
                    && o.zone == zone
                    && intersect_rect(o.rect.inset(-12.0, -12.0), seen).is_some()
            }) {
                same.rect = union(same.rect, seen);
                continue;
            }
            places.push(Place { i, key, rect: seen, zone, texts: Vec::new() });
        }
        let layer = match scope.kind {
            ScopeKind::Overlay => frame.layer_of(scope.from.saturating_sub(1)),
            _ => 0,
        };
        let mut parts = Vec::new();
        let field = self.playlist_name_part();
        let named = field.as_ref().map_or(RectF::default(), |p| p.rect);
        parts.extend(field);
        let texts = frame.texts.iter().filter(|t| {
            let (x, y) = (t.rect.center_x(), t.rect.center_y());
            t.layer >= layer && !letters.contains(x, y) && !named.contains(x, y)
        });
        let mut loose = hand_out(
            &mut places,
            texts.map(|t| {
                if submenu.contains(t.rect.center_x(), t.rect.center_y()) {
                    return (t, Zone::Player, false);
                }
                let (zone, covered) = self.text_zone(scope, t);
                (t, zone, covered)
            }),
        );
        for s in &places {
            let h = &self.hit_regions[s.i];
            let mut node = self.region_node(Some(scope), &h.action, (h.rect, s.rect), s.zone, &s.texts);
            if matches!(h.action, UiAction::SwallowClick) {
                (node.press, node.expanded) = (false, Some(true));
            }
            if needs_name(&node) {
                Self::name_from_row(&mut node, s.rect, &mut loose);
            }
            let playing = frame.bars.iter().any(|b| s.rect.contains(b.center_x(), b.center_y()));
            if playing && node.role == Role::ListItem && !matches!(h.action, UiAction::Navigate(_)) {
                node.status = label("正在播放");
                node.name = format!("{}, {}", node.name, node.status);
            }
            node.id = s.key;
            let mut owner = None;
            if matches!(node.role, Role::Button | Role::CheckBox) {
                if let Some(row) = owner_of(s, &places) {
                    owner = Some(row.rect);
                    let is_row = row.rect.w > 400.0
                        || is_list_item(&self.hit_regions[row.i].action, row.rect);
                    if node.help.is_empty() && is_row {
                        node.help = title_of(&row.texts);
                    }
                }
            }
            parts.push(Part {
                rect: s.rect,
                zone: s.zone,
                node,
                target: Some(Target::Region { key: s.key, rect: h.rect }),
                focused: false,
                owner,
            });
        }
        parts.extend(loose.into_iter().map(|(t, zone)| Self::text_part(t, zone)));
        parts
    }

    /// Where the submenu of the open menu is. Its rows are a part of their own.
    fn submenu_rect(&self, scope: &FocusScope) -> RectF {
        if !self.is_menu(scope) {
            return RectF::default();
        }
        match &self.context_menu {
            Some(menu) => menu.submenu_rect,
            None => self.more_popover_submenu_rect,
        }
    }

    /// The dialog for a playlist's name draws its field without a region.
    fn playlist_name_part(&self) -> Option<Part> {
        let (rect, value) = if let Some(dialog) = &self.local_playlist_dialog {
            (dialog.input_rect, dialog.edits_name().then(|| dialog.name())?)
        } else if self.ne_inbox.create_playlist_open {
            let field = self.field_edit.rect(TextFieldId::NetEasePlaylistName)?;
            (field, self.ne_inbox.create_playlist_name.as_str())
        } else {
            return None;
        };
        (rect.w > 0.0).then(|| Part {
            rect,
            zone: Zone::Content,
            node: Node {
                id: debug_key(&"playlist name"),
                role: Role::Edit,
                name: label("播放列表名称"),
                value: Some(value.to_string()),
                rect: bounds(rect),
                focusable: true,
                ..Node::default()
            },
            target: Some(Target::PlaylistName),
            focused: !self.key_focus.left_field,
            owner: None,
        })
    }

    /// Switches and sliders stand at the end of a row whose text says what they are for.
    fn name_from_row(node: &mut Node, rect: RectF, loose: &mut Vec<(&DrawnText, Zone)>) {
        let on_row = |t: &DrawnText| {
            t.rect.x < rect.x
                && t.rect.center_y() > rect.y - 14.0
                && t.rect.center_y() < rect.bottom() + 14.0
        };
        let mut row: Vec<&DrawnText> =
            loose.iter().map(|(t, _)| *t).filter(|t| on_row(t)).collect();
        row.sort_by(|a, b| a.rect.y.total_cmp(&b.rect.y).then(a.rect.x.total_cmp(&b.rect.x)));
        let Some(title) = row.first().map(|t| t.text.clone()) else {
            return;
        };
        if node.role == Role::Tab {
            // The row is the question, the segment one answer.
            node.help = title;
            return;
        }
        if node.name.is_empty() {
            node.name = title;
            node.help = joined(&row[1..]);
            loose.retain(|(t, _)| !on_row(t));
        }
    }

    /// `scope` is empty for the settings. The rectangles are the one of the region and that in the
    /// window.
    fn region_node(
        &self,
        scope: Option<&FocusScope>,
        action: &UiAction,
        (drawn_at, rect): (RectF, RectF),
        zone: Zone,
        texts: &[&DrawnText],
    ) -> Node {
        let mut node = Node {
            rect: bounds(rect),
            focusable: true,
            press: true,
            ..Node::default()
        };
        let in_settings = scope.is_none() || self.route == PageRoute::Settings;
        self.describe_state(&mut node, action, drawn_at, zone, in_settings);
        // "See All" behind the heading of a group opens the same list as its tab.
        if node.role == Role::Tab && texts.iter().any(|t| t.text.ends_with('›')) {
            (node.role, node.selected) = (Role::Button, None);
        }
        let tip = self.tip_for_action(action);
        if let Some((_, keys)) = tip {
            node.keys = label(keys);
        }
        let drawn = joined(texts);
        let icon = rect.w <= ICON_BUTTON && rect.h <= ICON_BUTTON;
        if node.role == Role::Edit {
            node.name = plain_name(action).map(label).unwrap_or_default();
            node.secret = is_secret_field(action);
            if matches!(action, UiAction::FocusTokenBox) {
                // What is drawn next to "saved" is a part of the token.
                node.help =
                    if self.settings.user_token.is_empty() { drawn.clone() } else { label("已保存") };
            }
            node.value = Some(match action {
                _ if node.secret => String::new(),
                UiAction::FocusSearch => self.search_query.clone(),
                UiAction::FocusLocalFilter => self.page_filter().to_string(),
                UiAction::FocusDetailFilter => self.detail_ui.filter.clone(),
                UiAction::NetEaseInboxFocusComposer => self.ne_inbox.composer_text.clone(),
                // An empty field shows its name.
                _ if drawn == node.name => String::new(),
                _ => drawn,
            });
            return node;
        }
        if !node.name.is_empty() {
            if node.role != Role::Slider {
                node.help = drawn;
            }
        } else if let Some((name, _)) = tip.filter(|_| icon || drawn.is_empty()) {
            node.name = label(name);
        } else if let Some((name, _)) = tip.filter(|_| matches!(action, UiAction::ToggleLyricsOverlay)) {
            (node.name, node.help) = (format!("{}: {drawn}", label("正在播放")), label(name));
        } else if let UiAction::RunSearchQuery(text) = action {
            // Drawn in pieces, with what was typed in another colour.
            node.name = text.clone();
        } else if !drawn.is_empty() {
            node.name = drawn;
        } else if let UiAction::OpenContainerFromCard { title_hint, .. } = action {
            node.name = title_hint.clone();
        } else if let UiAction::GoToArtistByName(name) = action {
            node.name = name.clone();
        } else if let UiAction::SetThemeColor(_, Some([r, g, b])) = action {
            // The color itself is all there is to tell the swatches apart.
            node.name = format!("{} #{r:02X}{g:02X}{b:02X}", label("颜色"));
        } else if let Some(name) = plain_name(action) {
            node.name = label(name);
        }
        if node.role == Role::Button && zone == Zone::Content && node.expanded.is_none() {
            node.level = texts.iter().map(|t| heading_level(t)).find(|l| *l > 0).unwrap_or(0);
        }
        if scope.is_some_and(|s| self.is_menu(s)) && matches!(node.role, Role::Button | Role::ListItem | Role::Link) {
            node.role = Role::MenuItem;
            node.level = 0;
            node.selected = None;
        }
        node
    }

    /// Role and state of a region, and its name where that would change with the state.
    fn describe_state(
        &self,
        node: &mut Node,
        action: &UiAction,
        rect: RectF,
        zone: Zone,
        in_settings: bool,
    ) {
        let percent = |v: f32| Range { value: f64::from(v * 100.0).round(), min: 0.0, max: 100.0, step: 5.0 };
        node.role = Role::Button;
        if in_settings {
            let at = (rect.center_x(), rect.center_y());
            for c in &self.settings_controls.drawn {
                match *c {
                    DrawnControl::Switch { track, on, .. }
                        if rect.contains(track.center_x(), track.center_y()) =>
                    {
                        (node.role, node.toggled) = (Role::CheckBox, Some(on));
                    }
                    DrawnControl::Segments { rect: all, selected, count }
                        if all.contains(at.0, at.1) =>
                    {
                        let i = ((at.0 - all.x) / all.w.max(1.0) * count as f32) as usize;
                        (node.role, node.selected) = (Role::Tab, Some(selected == Some(i)));
                        node.place = Some((i as u32 + 1, count as u32));
                    }
                    DrawnControl::Slider { hit, norm, .. } if hit == rect => {
                        (node.role, node.range) = (Role::Slider, Some(percent(norm)));
                    }
                    _ => {}
                }
            }
        }
        if node.role != Role::Button {
            return;
        }
        let tab = |on: bool| (Role::Tab, Some(on));
        let submenu = |open: fn(&ContextMenuState) -> bool| self.context_menu.as_ref().map(open);
        match action {
            // The row of the sidebar has the same action, but only leads to the field.
            UiAction::FocusSearch if !self.is_search_field(rect) => {}
            a if is_text_field(a) => node.role = Role::Edit,
            UiAction::ScrubMiniPlayerSeek(_) => {
                let (at, end) = (self.current_playhead_sec(), self.smtc.duration_sec.max(0.0));
                node.role = Role::Slider;
                node.name = label("播放进度");
                node.value = Some(format!("{} / {}", clock(at), clock(end)));
                node.range = Some(Range { value: at.min(end).floor(), min: 0.0, max: end, step: 5.0 });
                node.disabled = end <= 0.5;
            }
            UiAction::ScrubPopoverVolume(_) | UiAction::ScrubVerticalVolume(_) => {
                let volume = percent(self.current_volume());
                node.role = Role::Slider;
                node.name = label("音量");
                node.value = Some(format!("{}%", volume.value));
                node.range = Some(volume);
            }
            UiAction::ToggleShuffleMode => {
                (node.name, node.toggled) = (label("随机播放"), Some(self.shuffle_on));
            }
            UiAction::ToggleRepeatMode => {
                let one = self.repeat_mode == RepeatMode::One;
                node.name = label(if one { "单曲循环" } else { "循环播放" });
                node.toggled = Some(self.repeat_on || self.repeat_mode != RepeatMode::Off);
            }
            UiAction::ToggleQueuePopover => node.expanded = Some(self.show_queue_popover),
            UiAction::ToggleMorePopover => node.expanded = Some(self.show_more_popover),
            UiAction::SetPlaybackBackend(b) => {
                node.toggled = Some(self.settings.playback_backend == *b);
            }
            UiAction::ToggleAmExclusiveMode => {
                node.toggled = Some(self.settings.am_exclusive_enabled);
            }
            UiAction::SetSleepTimer(code) => {
                node.toggled = Some(match &self.sleep_timer {
                    SleepTimerMode::Off => *code == 0,
                    SleepTimerMode::Minutes { total_minutes, .. } => total_minutes == code,
                    SleepTimerMode::EndOfTrack { .. } => *code == 999,
                });
            }
            UiAction::SetThemeColor(target, Some(rgb)) => {
                node.toggled = Some(self.effective_theme_color_rgb(*target) == *rgb);
            }
            UiAction::ClosePromptToggleRemember => {
                (node.role, node.toggled) = (Role::CheckBox, Some(self.close_prompt_remember));
            }
            UiAction::Comments(CommentsModalAction::SetTab(t)) => {
                (node.role, node.selected) = tab(self.comments_modal.tab == *t);
            }
            UiAction::ToggleSidebarFooterPopover => {
                node.expanded = Some(self.show_sidebar_footer_popover);
            }
            UiAction::ToggleDesktopLyrics => node.toggled = Some(self.settings.desktop_lyrics_enabled),
            UiAction::ToggleContextPlaylistSubmenu => node.expanded = submenu(|c| c.show_playlist_submenu),
            UiAction::ToggleContextDisplaySubmenu => node.expanded = submenu(|c| c.show_display_submenu),
            UiAction::ToggleContextArtistSubmenu => node.expanded = submenu(|c| c.show_artist_submenu),
            UiAction::ToggleContextSortSubmenu => node.expanded = submenu(|c| c.show_sort_submenu),
            UiAction::ToggleContextLyricsSubmenu => node.expanded = submenu(|c| c.show_lyrics_submenu),
            UiAction::ToggleSectionLibrary => node.expanded = Some(self.sec_library_open),
            UiAction::ToggleSectionPlaylists => node.expanded = Some(self.sec_playlists_open),
            UiAction::ToggleSectionBiliSeasons => node.expanded = Some(self.sec_bili_seasons_open),
            UiAction::ToggleSectionNeSubPlaylists => {
                node.expanded = Some(self.sec_ne_sub_playlists_open);
            }
            UiAction::ToggleMinimalSectionDiscover => {
                node.expanded = Some(self.minimal_sec_discover_open);
            }
            UiAction::ToggleMinimalSectionLibrary => {
                node.expanded = Some(self.minimal_sec_library_open);
            }
            UiAction::ToggleMinimalSectionPlaylists => {
                node.expanded = Some(self.minimal_sec_playlists_open);
            }
            UiAction::ToggleMinimalSectionBiliSeasons => {
                node.expanded = Some(self.minimal_sec_bili_seasons_open);
            }
            UiAction::ToggleMinimalSectionNeSubPlaylists => {
                node.expanded = Some(self.minimal_sec_ne_sub_playlists_open);
            }
            UiAction::SetSearchFilter(i) => {
                (node.role, node.selected) = tab(self.search_filter == *i);
            }
            UiAction::SetArtistReleaseTab(i) => {
                (node.role, node.selected) = tab(self.artist_release_tab == *i);
            }
            UiAction::SetLocalMusicSubTab(t) => {
                (node.role, node.selected) = tab(self.local_music_subtab == *t);
            }
            UiAction::SetLocalMusicTab(t) => {
                (node.role, node.selected) = tab(self.local_music_subtab == t.to_subtab());
            }
            UiAction::SetPlayHistoryTab(t) => {
                (node.role, node.selected) = tab(self.active_history_tab == *t);
            }
            UiAction::NetEaseInboxSetTab(t) => {
                (node.role, node.selected) = tab(self.ne_inbox.active_tab == *t);
            }
            UiAction::Navigate(route) if zone == Zone::Sidebar => {
                (node.role, node.selected) = (Role::ListItem, Some(*route == self.route));
            }
            UiAction::LocalBatchToggleTrack(key) => {
                node.role = Role::CheckBox;
                node.toggled = Some(self.local_batch.selected_ids.contains(key));
            }
            a if is_list_item(a, rect) => node.role = Role::ListItem,
            _ => {}
        }
    }

    /// Adds the settings below `root`. `at` is their place in the window.
    fn describe_settings(
        &self,
        tree: &mut Tree,
        root: usize,
        surface: &SettingsSurface,
        at: (f32, f32),
        texts: Vec<&DrawnText>,
    ) -> HashMap<u64, Target> {
        let spots = surface.spots(self);
        let shown = |r: RectF| RectF::new(r.x + at.0, r.y + at.1, r.w, r.h);
        let side = spots
            .iter()
            .filter(|s| matches!(s.spot, Spot::Section(_)))
            .map(|s| shown(s.rect).right())
            .fold(0.0, f32::max);
        let zone_of = |s: &SettingsSpot| match s.spot {
            Spot::Search(_) | Spot::Clear | Spot::Section(_) => Zone::Sidebar,
            Spot::Window(_) => Zone::TopBar,
            Spot::Result | Spot::Page(_) => Zone::Content,
        };
        // What is scrolled out of view was not drawn and so has no name.
        let view = tree.nodes()[root].rect;
        let view = RectF::new(view.x, view.y, view.w, view.h);
        let mut places: Vec<Place> = spots
            .iter()
            .enumerate()
            .filter(|(_, s)| s.focused || view.contains(shown(s.rect).center_x(), shown(s.rect).center_y()))
            .map(|(i, s)| Place {
                i,
                key: s.key,
                rect: shown(s.rect),
                zone: zone_of(s),
                texts: Vec::new(),
            })
            .collect();
        let zoned = texts.into_iter().map(|t| {
            let in_side = t.rect.center_x() < side;
            (t, if in_side { Zone::Sidebar } else { Zone::Content }, false)
        });
        let mut loose = hand_out(&mut places, zoned);
        let mut zones: [Vec<Part>; 4] = Default::default();
        for p in &places {
            let s = &spots[p.i];
            let mut node = Node {
                rect: bounds(p.rect),
                role: Role::Button,
                name: joined(&p.texts),
                focusable: true,
                press: true,
                ..Node::default()
            };
            match &s.spot {
                Spot::Search(query) => {
                    node.role = Role::Edit;
                    node.name = label("搜索");
                    node.value = Some((*query).to_string());
                }
                Spot::Clear => node.name = label("清除"),
                Spot::Section(open) => {
                    (node.role, node.selected) = (Role::ListItem, Some(*open));
                }
                Spot::Result => node.role = Role::ListItem,
                Spot::Window(cmd) => {
                    node.name = label(match cmd {
                        SettingsWindowCmd::Minimize => "最小化",
                        SettingsWindowCmd::ToggleMaximize => "最大化",
                        SettingsWindowCmd::Close => "关闭窗口",
                        SettingsWindowCmd::Detach => "在单独的窗口中打开",
                        SettingsWindowCmd::Attach => "移回主窗口",
                    });
                }
                Spot::Page(action) => {
                    node = self.region_node(None, action, (s.rect, p.rect), p.zone, &p.texts);
                    if matches!(action, UiAction::CloseSettingsDetail) {
                        node.name = label("返回");
                    }
                    if needs_name(&node) {
                        Self::name_from_row(&mut node, p.rect, &mut loose);
                    }
                }
            }
            node.id = s.key;
            zones[p.zone as usize].push(Part {
                rect: p.rect,
                zone: p.zone,
                node,
                target: Some(Target::Settings { key: s.key, rect: s.rect }),
                focused: s.focused,
                owner: None,
            });
        }
        for (t, zone) in loose {
            zones[zone as usize].push(Self::text_part(t, zone));
        }
        let mut targets = HashMap::new();
        for (zone, mut parts) in
            [Zone::Sidebar, Zone::TopBar, Zone::Content].into_iter().zip(zones)
        {
            let Some(area) = parts.iter().map(|p| p.rect).reduce(union) else {
                continue;
            };
            sort_reading_order(&mut parts, |p| p.rect);
            let mut group = Node {
                id: debug_key(&("settings", zone)),
                rect: bounds(area),
                ..Node::default()
            };
            match zone {
                Zone::Sidebar => {
                    (group.name, group.landmark) = (label("侧栏"), Some(Landmark::Navigation));
                }
                Zone::Content => {
                    let heading = parts.iter().find(|p| p.node.role == Role::Heading);
                    group.name = heading.map(|p| p.node.name.clone()).unwrap_or_default();
                    group.landmark = Some(Landmark::Main);
                    group.scroll = surface.scroll_part().map(|(at, view)| Scroll {
                        at: f64::from(at * 100.0).round(),
                        view: f64::from(view * 100.0).round(),
                    });
                }
                _ => (group.name, group.role) = (label("工具栏"), Role::ToolBar),
            }
            let scrolls = group.scroll.is_some();
            let group = tree.add(root, group);
            if scrolls {
                targets.insert(tree.nodes()[group].id, Target::SettingsScroll);
            }
            for p in parts {
                let child = tree.add(group, p.node);
                if p.focused {
                    tree.set_focus(child);
                }
                if let Some(target) = p.target {
                    targets.insert(tree.nodes()[child].id, target);
                }
            }
        }
        targets
    }

    /// After a frame of the settings in their own window.
    pub(crate) fn publish_settings(&mut self, surface: &SettingsSurface, r: &D2DRenderer, hwnd: isize) {
        let Some(frame) = r.text_log.take() else {
            return;
        };
        let recent = self.a11y.settings_built.is_some_and(|t| t.elapsed() < PACE);
        if recent && surface.animating {
            return;
        }
        self.a11y.settings_built = Some(Instant::now());
        let mut tree = Tree::new(
            Node {
                role: Role::Window,
                name: label("设置"),
                rect: Bounds { x: 0.0, y: 0.0, w: r.logical_width(), h: r.logical_height() },
                ..Node::default()
            },
            r.dpi_scale,
        );
        let texts = frame.texts.iter().collect();
        self.a11y.settings_targets =
            self.describe_settings(&mut tree, 0, surface, (0.0, 0.0), texts);
        accessibility::publish(hwnd, tree);
    }

    /// `run_a11y_request` for the settings in their own window.
    pub(crate) fn run_settings_request(&mut self, surface: &mut SettingsSurface, request: Request) {
        if let Some(target) = self.a11y.settings_targets.get(&request.id()).copied() {
            self.act_in_settings(surface, target, request);
        }
    }

    fn act_in_settings(&mut self, surface: &mut SettingsSurface, target: Target, request: Request) {
        let Target::Settings { key, rect } = target else {
            match request {
                Request::ScrollBy(_, views) => surface.scroll_by_views(views as f32),
                Request::ScrollTo(_, percent) => surface.scroll_to_part(percent as f32 / 100.0),
                _ => {}
            }
            return;
        };
        // It may have moved or gone since the tree was published.
        let spot = surface
            .spots(self)
            .into_iter()
            .filter(|s| s.key == key)
            .map(|s| s.rect)
            .min_by(|a, b| distance(*a, rect).total_cmp(&distance(*b, rect)));
        let Some(rect) = spot else {
            return;
        };
        let (x, y) = (rect.center_x(), rect.center_y());
        match request {
            Request::Press(_) => surface.press_at(self, x, y),
            Request::Focus(_) => surface.focus_at(self, x, y),
            Request::SetNumber(_, percent) => {
                let bar = self.settings_controls.drawn.iter().find_map(|c| match c {
                    DrawnControl::Slider { hit, bar, .. } if *hit == rect => Some(*bar),
                    _ => None,
                });
                if let Some(bar) = bar {
                    surface.press_at(self, bar.x + bar.w * percent as f32 / 100.0, y);
                }
            }
            Request::SetText(_, text) => {
                surface.press_at(self, x, y);
                surface.type_over(self, &text);
            }
            _ => {}
        }
    }

    /// The lines or the queue are one part of the lyrics page, the song and its controls another.
    fn lyrics_zone(&self, r: RectF) -> Zone {
        if r.center_y() < TOP_BAR_GUARD_H {
            Zone::TopBar
        } else if r.w > ICON_BUTTON && r.x > self.last_win_w * 0.5 {
            Zone::Content
        } else {
            Zone::Player
        }
    }

    fn lyrics_parts(&self, frame: &FrameTexts) -> Vec<Part> {
        let lines: &[crate::lyrics::LyricLine] =
            self.current_lyrics.as_ref().map_or(&[], |l| l.lines.as_slice());
        let now = self.current_playhead_sec() + self.lyrics_view.sync_offset_sec;
        let current = lines.iter().rposition(|l| l.start_sec <= now);
        let mut parts: Vec<Part> = Vec::new();
        for z in self.lyrics_view.hit_zones.iter().filter(|z| z.rect.w >= 6.0 && z.rect.h >= 6.0) {
            if !is_reachable_in_lyrics(&z.action) {
                continue;
            }
            let texts: Vec<&DrawnText> = frame
                .texts
                .iter()
                .filter(|t| z.rect.contains(t.rect.center_x(), t.rect.center_y()))
                .collect();
            let tip = self.tip_for_lyrics(&z.action);
            let mut node = Node {
                id: debug_key(&z.action),
                role: Role::Button,
                name: tip.map(|(name, _)| label(name)).unwrap_or_else(|| joined(&texts)),
                keys: tip.map(|(_, keys)| label(keys)).unwrap_or_default(),
                rect: bounds(z.rect),
                focusable: true,
                press: true,
                ..Node::default()
            };
            if let Some((i, line)) = z.line_idx.and_then(|i| Some((i, lines.get(i)?))) {
                node.role = Role::ListItem;
                node.name = line.text.clone();
                node.help = line.translation.clone().unwrap_or_default();
                node.selected = Some(current == Some(i));
                node.place = Some((i as u32 + 1, lines.len() as u32));
            } else {
                let stand_in = match z.action {
                    LyricsHitAction::ScrubProgressBar(r) => Some(UiAction::ScrubMiniPlayerSeek(r)),
                    LyricsHitAction::ScrubVolumeBar(r) => Some(UiAction::ScrubPopoverVolume(r)),
                    LyricsHitAction::ToggleShuffle => Some(UiAction::ToggleShuffleMode),
                    LyricsHitAction::ToggleRepeat => Some(UiAction::ToggleRepeatMode),
                    LyricsHitAction::JumpLyricsQueueIndex(i) => Some(UiAction::JumpQueueIndex(i)),
                    _ => None,
                };
                if let Some(a) = stand_in {
                    let drawn = std::mem::take(&mut node.name);
                    self.describe_state(&mut node, &a, z.rect, Zone::Content, false);
                    if node.name.is_empty() {
                        node.name = drawn;
                    }
                }
            }
            let zone = match node.role {
                Role::ListItem => Zone::Content,
                _ => self.lyrics_zone(z.rect),
            };
            parts.push(Part {
                rect: z.rect,
                zone,
                node,
                target: Some(Target::Lyrics { key: debug_key(&z.action), rect: z.rect }),
                focused: false,
                owner: None,
            });
        }
        let on_zone = |t: &DrawnText| {
            let zones = &self.lyrics_view.hit_zones;
            zones.iter().any(|z| {
                is_reachable_in_lyrics(&z.action)
                    && z.rect.contains(t.rect.center_x(), t.rect.center_y())
            })
        };
        let is_line = |t: &DrawnText| lines.iter().any(|l| l.text.contains(&t.text));
        for t in frame.texts.iter().filter(|t| !on_zone(t) && !is_line(t)) {
            if t.text.chars().any(char::is_alphanumeric) {
                parts.push(Self::text_part(t, self.lyrics_zone(t.rect)));
            }
        }
        if !lines.is_empty() && self.lyrics_view.show_lyrics && !self.lyrics_view.show_queue {
            // All of them at once, also those that are out of view, for reading at one's own pace.
            let all: Vec<&str> = lines.iter().map(|l| l.text.as_str()).collect();
            let area = parts
                .iter()
                .filter(|p| p.node.role == Role::ListItem)
                .map(|p| p.rect)
                .reduce(union);
            let rect = area.unwrap_or_else(|| {
                RectF::new(self.last_win_w * 0.5, 80.0, self.last_win_w * 0.45, 200.0)
            });
            parts.push(Part {
                rect: RectF::new(rect.x, rect.y - 1.0, rect.w, 1.0),
                zone: Zone::Content,
                node: Node {
                    id: debug_key(&"whole lyrics"),
                    role: Role::Document,
                    name: label("歌词"),
                    value: Some(all.join("\n")),
                    rect: bounds(rect),
                    ..Node::default()
                },
                target: None,
                focused: false,
                owner: None,
            });
        }
        parts
    }

    /// Carries out what a screen reader asked for. Only what a click could reach right now.
    pub(crate) fn run_a11y_request(&mut self, request: Request) {
        self.note_user_interaction();
        let Some(target) = self.a11y.targets.get(&request.id()).copied() else {
            return;
        };
        if matches!(target, Target::Settings { .. } | Target::SettingsScroll) {
            // They may have been closed or covered since the tree was published.
            if !self.show_settings_overlay || self.settings_overlay_has_child_modal() {
                return;
            }
            let Some(mut surface) = self.settings_overlay_surface.take() else {
                return;
            };
            self.act_in_settings(&mut surface, target, request);
            let cmd = surface.take_window_cmd();
            self.settings_overlay_surface = Some(surface);
            match cmd {
                Some(SettingsWindowCmd::Close) => self.close_settings_overlay(),
                Some(SettingsWindowCmd::Detach) => self.detach_settings_overlay_to_window(),
                _ => {}
            }
            return;
        }
        if matches!(target, Target::PlaylistName) {
            // Tab may have gone on to the buttons.
            self.key_focus.hide();
            if let Request::SetText(_, text) = &request {
                self.replace_field_text(text);
            }
            return;
        }
        let scope = self.focus_scope();
        let hit = match target {
            Target::Region { key, rect } if scope.kind != ScopeKind::Lyrics => self
                .hit_regions
                .iter()
                .skip(scope.from)
                .filter(|h| action_key(&h.action) == key)
                .min_by(|a, b| distance(a.rect, rect).total_cmp(&distance(b.rect, rect)))
                .cloned(),
            _ => None,
        };
        let zone = match target {
            Target::Lyrics { key, .. } if scope.kind == ScopeKind::Lyrics => {
                let zones = &self.lyrics_view.hit_zones;
                zones.iter().find(|z| debug_key(&z.action) == key).map(|z| z.action.clone())
            }
            _ => None,
        };
        match (request, target) {
            (Request::Press(_), _) => {
                if let Some(h) = hit {
                    self.press_region(h);
                } else if let Some(action) = zone {
                    self.handle_lyrics_action(action);
                }
            }
            (Request::Focus(_), Target::Region { key, rect } | Target::Lyrics { key, rect }) => {
                match hit {
                    Some(h) if is_text_field(&h.action) => self.press_region(h),
                    _ => {
                        self.focus_key_at(key, rect);
                    }
                }
            }
            (Request::SetNumber(_, value), _) => {
                let action = hit.as_ref().map(|h| &h.action);
                if matches!(action, Some(UiAction::ScrubMiniPlayerSeek(_)))
                    || matches!(zone, Some(LyricsHitAction::ScrubProgressBar(_)))
                {
                    let end = self.smtc.duration_sec;
                    if end > 0.5 {
                        self.execute_action(UiAction::SeekRatio(value.min(end - 0.05) / end));
                    }
                } else if matches!(
                    action,
                    Some(UiAction::ScrubPopoverVolume(_) | UiAction::ScrubVerticalVolume(_))
                ) || matches!(zone, Some(LyricsHitAction::ScrubVolumeBar(_)))
                {
                    self.execute_action(UiAction::SetVolumeRatio(value / 100.0));
                } else if let Some(h) = hit {
                    self.drag_slider_to(h.rect, value as f32 / 100.0);
                }
            }
            (Request::SetText(_, text), _) => {
                if let Some(h) = hit.filter(|h| is_text_field(&h.action)) {
                    self.press_region(h);
                    self.replace_field_text(&text);
                }
            }
            (Request::ScrollBy(_, by), Target::Scroll(s)) => {
                let (view, _, target, _) = self.scroll_state(s);
                self.scroll_view_to(s, target + view.h * by as f32);
            }
            (Request::ScrollTo(_, percent), Target::Scroll(s)) => {
                let max = self.scroll_state(s).3;
                self.scroll_view_to(s, max * percent as f32 / 100.0);
            }
            _ => {}
        }
    }

    /// A slider of the settings has no action that takes a value, so it is moved like by hand.
    fn drag_slider_to(&mut self, rect: RectF, norm: f32) {
        let bar = self.settings_controls.drawn.iter().find_map(|c| match c {
            DrawnControl::Slider { hit, bar, .. } if *hit == rect => Some(*bar),
            _ => None,
        });
        if let Some(bar) = bar {
            let (pointer, focus) = (self.mouse_pos, self.key_focus.clone());
            let x = bar.x + bar.w * norm.clamp(0.0, 1.0);
            self.on_mouse_down(x, rect.center_y());
            self.on_mouse_up(x, rect.center_y());
            self.mouse_pos = pointer;
            self.key_focus = focus;
        }
    }

    fn replace_field_text(&mut self, text: &str) {
        if self.search_focused {
            self.search_query.clear();
            self.search_cursor = 0;
            self.search_sel_anchor = None;
            self.mark_search_query_edited();
        } else if let Some(id) = self.focused_text_field() {
            self.with_text_field(id, |edit, old| edit.select_all(id, old));
        } else if !self.token_box_focused {
            return;
        }
        if !text.is_empty() {
            self.on_paste_text(text);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(text: &str, x: f32, y: f32) -> DrawnText {
        DrawnText {
            text: text.into(),
            rect: RectF::new(x, y, 40.0, 18.0),
            size: 14.0,
            weight: 500,
            layer: 0,
        }
    }

    #[test]
    fn secret_fields_are_named_but_not_read_out() {
        let mut ui = AppUi::new(0);
        ui.settings.user_token = "token-1234".into();
        let place = RectF::new(0.0, 0.0, 300.0, 36.0);
        let preview = text("tok...1234", 20.0, 9.0);
        let secret = page_plugins::PluginFocusedInput::SecretField {
            plugin_id: "p".into(),
            key: "k".into(),
        };
        for action in [
            UiAction::FocusTokenBox,
            UiAction::FocusNasField(2),
            UiAction::PluginFocusInput(secret),
        ] {
            let node = ui.region_node(None, &action, (place, place), Zone::Content, &[&preview]);
            assert_eq!(node.role, Role::Edit, "{action:?}");
            assert!(node.secret && node.value.as_deref() == Some(""), "{action:?}");
            assert!(!node.name.contains("1234") && !node.help.contains("1234"), "{action:?}");
        }
        let url = UiAction::FocusNasField(0);
        let node = ui.region_node(None, &url, (place, place), Zone::Content, &[&preview]);
        assert!(!node.secret && node.value.as_deref() == Some("tok...1234"));
    }

    #[test]
    fn a_song_is_read_from_left_to_right_without_its_number() {
        let row = [
            text("3:42", 600.0, 11.0),
            text("Night Drive", 80.0, 4.0),
            text("Night Drive", 80.0, 4.0),
            text("Lumen", 80.0, 24.0),
            text("7", 20.0, 10.0),
            text("·", 120.0, 24.0),
        ];
        let row: Vec<&DrawnText> = row.iter().collect();
        assert_eq!(joined(&row), "Night Drive, Lumen, 3:42");
        assert_eq!(joined(&row[4..5]), "7", "a number alone is all there is to say");
    }

    #[test]
    fn the_buttons_of_a_card_come_right_after_it() {
        let part = |name: &str, x, y, w, h, owner| Part {
            rect: RectF::new(x, y, w, h),
            zone: Zone::Content,
            node: Node { name: name.into(), ..Node::default() },
            target: None,
            focused: false,
            owner,
        };
        let card = |x| RectF::new(x, 0.0, 100.0, 200.0);
        let mut parts = vec![
            part("play b", 210.0, 150.0, 30.0, 30.0, Some(card(200.0))),
            part("b", 200.0, 0.0, 100.0, 200.0, None),
            part("play a", 10.0, 150.0, 30.0, 30.0, Some(card(0.0))),
            part("a", 0.0, 0.0, 100.0, 200.0, None),
        ];
        sort_parts(&mut parts);
        let names: Vec<&str> = parts.iter().map(|p| p.node.name.as_str()).collect();
        assert_eq!(names, ["a", "play a", "b", "play b"]);
    }

    #[test]
    fn a_text_goes_to_the_smallest_place_it_stands_on() {
        let place = |i, x, w| Place {
            i,
            key: 1,
            rect: RectF::new(x, 0.0, w, 40.0),
            zone: Zone::Content,
            texts: Vec::new(),
        };
        let mut places = [place(0, 0.0, 700.0), place(1, 590.0, 80.0)];
        let texts = [
            text("Song", 80.0, 10.0),
            text("Button", 600.0, 10.0),
            text("Below", 0.0, 91.0),
            text("Below", 0.0, 90.0),
            text("eyJhbGciOi••••••••a1b2c3", 300.0, 10.0),
        ];
        let hidden = DrawnText { layer: 0, ..text("Under the bar", 0.0, 90.0) };
        let texts = texts.iter().map(|t| (t, Zone::Content, false));
        let loose = hand_out(&mut places, texts.chain([(&hidden, Zone::Content, true)]));
        let names = [joined(&places[0].texts), joined(&places[1].texts)];
        assert_eq!(names, ["Song", "Button"], "and nothing of the token");
        assert_eq!(loose.len(), 1);
    }

    #[test]
    fn a_running_clock_stays_the_same_element() {
        let id = |t: &str| AppUi::text_part(&text(t, 0.0, 0.0), Zone::Player).node.id;
        assert_eq!(id("1:23"), id("1:24"));
        assert_eq!(id("-2:01"), id("-2:00"));
        assert_ne!(id("Night Drive"), id("Lumen"));
    }
}
