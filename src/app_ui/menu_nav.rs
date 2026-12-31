//! Order, icons and keyboard control of the context menu.
use super::key_focus::action_key;
use super::*;

const VK_END: u16 = 0x23;
const VK_HOME: u16 = 0x24;
const VK_LEFT: u16 = 0x25;
const VK_UP: u16 = 0x26;
const VK_RIGHT: u16 = 0x27;
const VK_DOWN: u16 = 0x28;
const VK_TAB: u16 = 0x09;
const VK_PRIOR: u16 = 0x21;
const VK_NEXT: u16 = 0x22;
/// Modifiers and lock keys, F1 to F24 and the keys of a browser or a player are not meant for the
/// menu that is open.
const NOT_FOR_MENUS: [std::ops::RangeInclusive<u16>; 4] =
    [0x10..=0x14, 0x5B..=0x5C, 0x70..=0x91, 0xA0..=0xB7];
/// How long the pointer may cross other rows on its way to an open submenu.
const AIM: std::time::Duration = std::time::Duration::from_millis(260);
/// How long the pointer rests on a row before its submenu opens, so that passing over it does not.
const REST: std::time::Duration = std::time::Duration::from_millis(110);
/// A click on the row this soon after its submenu opened was meant to open it, not to close it.
const CLICK: std::time::Duration = std::time::Duration::from_millis(500);
/// Letters typed within this time of each other look for one word.
const TYPING: std::time::Duration = std::time::Duration::from_millis(900);

/// A row that can be chosen, where it was last drawn.
pub(in crate::app_ui) struct MenuRow {
    pub rect: RectF,
    pub action: UiAction,
    pub label: String,
}

/// Rows of the open menu and its submenu, and the one the keyboard is on.
#[derive(Default)]
pub(in crate::app_ui) struct MenuNav {
    pub rows: Vec<MenuRow>,
    pub sub_rows: Vec<MenuRow>,
    /// Part of the menu and of the submenu in which rows are visible.
    pub view: RectF,
    pub sub_view: RectF,
    /// `(in the submenu, row)`; `None` while the pointer leads.
    pub hot: Option<(bool, usize)>,
    /// What the `hot` row does, 0 when not known yet: rows can come and go while the menu is open.
    hot_key: u64,
    typed: String,
    typed_at: Option<Instant>,
    pointer: (f32, f32),
    /// When to look again at which submenu belongs to the pointer: it may only be passing over a
    /// row, or be on its way to the open submenu.
    look_at: Option<Instant>,
    /// Row with a submenu on which the pointer rests, 0 for none.
    rests_on: u8,
    /// When the resting pointer opened a submenu.
    opened_at: Option<Instant>,
}

impl MenuNav {
    /// Whether the row that is about to be added is the highlighted one.
    pub fn next_is_hot(&self, sub: bool, under_pointer: bool) -> bool {
        match self.hot {
            Some(hot) => hot == (sub, if sub { self.sub_rows.len() } else { self.rows.len() }),
            None => under_pointer,
        }
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Whether a frame is needed to see if the pointer has stopped on a row.
    pub fn is_aiming(&self) -> bool {
        self.look_at.is_some()
    }

    fn list(&self, sub: bool) -> &[MenuRow] {
        if sub { &self.sub_rows } else { &self.rows }
    }

    /// The row shown as chosen: the one the keyboard is on, else the one under the pointer.
    fn lit(&self, (x, y): (f32, f32), sub_open: bool) -> Option<(bool, usize)> {
        let under = |sub: bool, view: RectF| {
            let i = self.list(sub).iter().position(|row| row.rect.contains(x, y))?;
            view.contains(x, y).then_some((sub, i))
        };
        self.hot
            .or_else(|| under(true, self.sub_view).filter(|_| sub_open))
            .or_else(|| under(false, self.view))
    }

    fn set_hot(&mut self, sub: bool, i: usize) {
        self.hot = Some((sub, i));
        self.hot_key = self.list(sub).get(i).map_or(0, |row| action_key(&row.action));
    }

    /// Keeps the highlight on its row when others came or went. Called once the rows are drawn.
    pub fn follow_hot(&mut self) {
        let Some((sub, i)) = self.hot else {
            self.hot_key = 0;
            return;
        };
        if self.hot_key == 0 || self.list(sub).is_empty() {
            self.set_hot(sub, i);
            return;
        }
        let rows = self.list(sub);
        let is_it = |row: &MenuRow| action_key(&row.action) == self.hot_key;
        if !rows.get(i).is_some_and(is_it) {
            self.hot = rows.iter().position(is_it).map(|i| (sub, i));
        }
    }

    /// Notes where the pointer went and says whether the submenus are to follow it at once.
    /// `row` is the row with a submenu under the pointer and `open` the open submenu, 0 for none.
    fn pointer_moved(
        &mut self,
        to: (f32, f32),
        (row, open): (u8, u8),
        (menu, anchor_row, submenu): (RectF, RectF, RectF),
    ) -> bool {
        let from = std::mem::replace(&mut self.pointer, to);
        let rested_on = std::mem::take(&mut self.rests_on);
        if open == 0 && row != 0 {
            self.rests_on = row;
            if rested_on != row || self.look_at.is_none() {
                self.look_at = Some(Instant::now() + REST);
            }
            return false;
        }
        self.look_at = None;
        if open == 0 || row == open || submenu.contains(to.0, to.1) {
            return false;
        }
        let side = if submenu.center_x() >= menu.center_x() { 1.0 } else { -1.0 };
        let aims = menu.contains(to.0, to.1)
            && (to.0 - from.0) * side > 0.4
            && is_in_submenu_hover_corridor(to, anchor_row, submenu);
        if aims {
            self.look_at = Some(Instant::now() + AIM);
        }
        !aims
    }

    pub fn just_opened(&self) -> bool {
        self.opened_at.is_some_and(|t| t.elapsed() < CLICK)
    }

    /// Whether the pointer has stayed where it is for long enough. Called for every frame.
    fn pointer_rested(&mut self) -> bool {
        let rested = self.look_at.is_some_and(|t| Instant::now() >= t);
        if rested {
            self.look_at = None;
        }
        rested
    }
}

/// Submenus of the more popover.
const MORE_ARTISTS: u8 = 1;
const MORE_DEVICES: u8 = 2;

fn opens_submenu(action: &UiAction) -> Option<u8> {
    Some(match action {
        UiAction::ToggleContextSortSubmenu => 1,
        UiAction::ToggleContextArtistSubmenu => 2,
        UiAction::ToggleContextDisplaySubmenu => 3,
        UiAction::ToggleContextPlaylistSubmenu => 4,
        UiAction::ToggleContextLyricsSubmenu => 5,
        _ => return None,
    })
}

pub(in crate::app_ui) fn is_destructive(action: &UiAction) -> bool {
    match action {
        UiAction::AskBefore(inner) => is_destructive(inner),
        UiAction::DeleteVirtualPlaylist(_)
        | UiAction::DeletePendingSyncEntry(_)
        | UiAction::RemovePendingTrackFromPlaylist { .. }
        | UiAction::RemoveTrackFromPlaylist { .. }
        | UiAction::RemoveSongFromLibrary { .. }
        | UiAction::RemoveContainerFromLibrary { .. }
        | UiAction::LocalPlaylist(
            LocalPlaylistAction::Delete(_) | LocalPlaylistAction::RemoveTrack { .. }
        ) => true,
        _ => false,
    }
}

pub(in crate::app_ui) fn destructive_ink() -> Color {
    if Theme::is_light() {
        Color::rgb(215, 0, 21)
    } else {
        Theme::signal_red()
    }
}

/// Which part of a song, album or playlist menu a row belongs to. Parts are drawn in this order
/// with a line between them, so what cannot be undone always comes last.
pub(in crate::app_ui) fn group(action: &UiAction) -> u8 {
    match action {
        a if is_destructive(a) => 9,
        UiAction::Navigate(_)
        | UiAction::MinimalOpenRoute(_)
        | UiAction::PlayNextTrack(_)
        | UiAction::PlayLastTrack(_)
        | UiAction::QueueNextContainer { .. }
        | UiAction::QueueNextContainerTracks { .. }
        | UiAction::RemoveQueueIndex(_)
        | UiAction::PlayDetailTracks { .. }
        | UiAction::PlayContainer { .. } => 1,
        UiAction::ToggleContextPlaylistSubmenu
        | UiAction::AddSongToLibrary(_)
        | UiAction::AddContainerToLibrary { .. }
        | UiAction::DownloadTrack(_)
        | UiAction::RetrySyncSinglePendingTrack(_)
        | UiAction::ImportTrackToAmLibrary { .. } => 2,
        UiAction::ToggleContextSortSubmenu => 3,
        UiAction::GoToArtistExact(_)
        | UiAction::ToggleContextArtistSubmenu
        | UiAction::GoToAlbumByName { .. } => 4,
        UiAction::PluginInvokeMenuAction { .. } => 6,
        _ => 5,
    }
}

pub(in crate::app_ui) fn icon(action: &UiAction) -> Option<SfIcon> {
    Some(match action {
        a if is_destructive(a) => SfIcon::Trash,
        UiAction::Navigate(PageRoute::ContainerDetail { kind, .. })
        | UiAction::MinimalOpenRoute(PageRoute::ContainerDetail { kind, .. }) => {
            if is_artist_media_kind(kind) {
                SfIcon::Mic
            } else if kind.contains("album") {
                SfIcon::Albums
            } else {
                SfIcon::PlaylistNote
            }
        }
        UiAction::PlayNextTrack(_)
        | UiAction::QueueNextContainer { .. }
        | UiAction::QueueNextContainerTracks { .. } => SfIcon::QueueNext,
        UiAction::PlayLastTrack(_) => SfIcon::QueueLast,
        UiAction::RemoveQueueIndex(_) => SfIcon::WinClose,
        UiAction::PlayDetailTracks { shuffle: true, .. }
        | UiAction::PlayContainer { shuffle: true, .. } => SfIcon::Shuffle,
        UiAction::PlayDetailTracks { .. } | UiAction::PlayContainer { .. } => SfIcon::Play,
        UiAction::ToggleContextPlaylistSubmenu => SfIcon::PlaylistNote,
        UiAction::AddSongToLibrary(_) | UiAction::AddContainerToLibrary { .. } => SfIcon::Plus,
        UiAction::DownloadTrack(_) => SfIcon::DownloadCircle,
        UiAction::ImportTrackToAmLibrary { .. } => SfIcon::UploadCloud,
        UiAction::RetrySyncSinglePendingTrack(_) | UiAction::RematchLocalTrackCover(_) => {
            SfIcon::Refresh
        }
        UiAction::RematchLocalTrackLyrics(_) => SfIcon::LyricsBubble,
        UiAction::WriteLocalTrackTags(_) => SfIcon::MusicNote,
        UiAction::ToggleContextSortSubmenu => SfIcon::Sort,
        UiAction::GoToArtistExact(_) | UiAction::ToggleContextArtistSubmenu => SfIcon::Mic,
        UiAction::GoToAlbumByName { .. } => SfIcon::Albums,
        UiAction::RevealLocalTrackInExplorer(_) => SfIcon::Folder,
        UiAction::OpenPlaylistTransferModal => SfIcon::Layers,
        UiAction::ExportCurrentDetailJson | UiAction::ExportPlaylistCardJson { .. } => {
            SfIcon::Share
        }
        UiAction::NextTrack => SfIcon::Next,
        UiAction::PrevTrack => SfIcon::Prev,
        UiAction::ExitMinimalModeAndOpenLyrics => SfIcon::LyricsBubble,
        UiAction::ToggleMinimalMode => SfIcon::MinimalMode,
        _ => return None,
    })
}

/// How far the content must move so that `row` lies inside `view` with a little space around it.
fn reveal_by(row: RectF, view: RectF) -> f32 {
    let row = row.inset(0.0, -6.0);
    if row.y < view.y {
        row.y - view.y
    } else if row.bottom() > view.bottom() {
        (row.bottom() - view.bottom()).min(row.y - view.y)
    } else {
        0.0
    }
}

impl AppUi {
    /// Whether the keyboard belongs to an open menu.
    pub(in crate::app_ui) fn menu_has_keys(&self) -> bool {
        (self.context_menu.is_some() || self.show_sidebar_footer_popover)
            && !self.has_blocking_modal()
    }

    /// Whether the open menu has been drawn, so that its rows are its own.
    fn menu_is_drawn(&self) -> bool {
        self.context_menu.as_ref().is_none_or(|cm| cm.menu_rect.w > 0.0)
    }

    fn lit_menu_row(&self) -> Option<(bool, usize)> {
        let sub = self.context_menu.as_ref().is_some_and(ContextMenuState::has_floating_submenu);
        self.menu_nav.lit(self.mouse_pos, sub)
    }

    /// Keys while a menu is open. Enter and Space choose once their character arrives; the page
    /// beneath gets none of them.
    pub fn on_menu_key_down(&mut self, vk: u16) -> bool {
        if !self.menu_has_keys() {
            return false;
        }
        if NOT_FOR_MENUS.iter().any(|keys| keys.contains(&vk)) {
            return false;
        }
        if !self.menu_is_drawn() {
            return true;
        }
        let nav = &self.menu_nav;
        let lit = self.lit_menu_row();
        let (sub, at) = lit.map_or((false, None), |(sub, i)| (sub, Some(i)));
        let len = nav.list(sub).len();
        let on = at.and_then(|i| nav.list(sub).get(i)).map(|row| &row.action);
        match vk {
            VK_UP | VK_DOWN | VK_HOME | VK_END | VK_TAB | VK_PRIOR | VK_NEXT => {
                if len == 0 {
                    return true;
                }
                let view = if sub { nav.sub_view } else { nav.view };
                let row_h = nav.list(sub)[0].rect.h.max(1.0);
                let page = ((view.h / row_h) as usize).saturating_sub(1).max(1);
                let to = match (vk, at) {
                    (VK_HOME, _) | (VK_DOWN | VK_TAB | VK_NEXT, None) => 0,
                    (VK_END, _) | (_, None) => len - 1,
                    (VK_UP, Some(i)) => (i + len - 1) % len,
                    (VK_PRIOR, Some(i)) => i.saturating_sub(page),
                    (VK_NEXT, Some(i)) => (i + page).min(len - 1),
                    (_, Some(i)) => (i + 1) % len,
                };
                self.focus_menu_row(sub, to);
            }
            // The offset of the lyrics is a value: Left and Right change it.
            VK_LEFT | VK_RIGHT if matches!(on, Some(UiAction::ResetLyricsOffset)) => {
                let step = if vk == VK_RIGHT { 0.1 } else { -0.1 };
                self.execute_action(UiAction::NudgeLyricsOffset(step));
            }
            VK_RIGHT if !sub => {
                if let Some(kind) = on.and_then(opens_submenu) {
                    self.enter_context_submenu(kind);
                }
            }
            VK_LEFT if sub => {
                if let Some((sub, i)) = lit {
                    self.menu_nav.set_hot(sub, i);
                }
                self.leave_context_submenu();
            }
            _ => {}
        }
        true
    }

    fn enter_context_submenu(&mut self, kind: u8) {
        self.open_context_submenu(kind);
        self.menu_nav.set_hot(true, 0);
    }

    /// Text typed while a context menu is open: Enter and Space choose, letters look a row up.
    pub(in crate::app_ui) fn menu_char_input(&mut self, ch: char) {
        if !self.menu_is_drawn() {
            return;
        }
        let typing = self
            .menu_nav
            .typed_at
            .is_some_and(|t| t.elapsed() < TYPING && !self.menu_nav.typed.is_empty());
        let lit = self.lit_menu_row();
        if ch == '\r' || (ch == ' ' && !typing) {
            let row = lit.and_then(|(sub, i)| self.menu_nav.list(sub).get(i));
            let Some(action) = row.map(|row| row.action.clone()) else {
                return;
            };
            if let Some(kind) = opens_submenu(&action) {
                self.enter_context_submenu(kind);
            } else {
                self.execute_action(action);
            }
            return;
        }
        if ch.is_control() {
            return;
        }
        if !typing {
            self.menu_nav.typed.clear();
        }
        self.menu_nav.typed.extend(ch.to_lowercase());
        self.menu_nav.typed_at = Some(Instant::now());
        let nav = &self.menu_nav;
        let sub = lit.is_some_and(|(sub, _)| sub);
        let rows = nav.list(sub);
        // One letter typed again goes on to the next match, a longer word may stay.
        let from = lit.map_or(0, |(_, i)| i + usize::from(nav.typed.chars().count() == 1));
        let found = (0..rows.len())
            .map(|n| (from + n) % rows.len())
            .find(|&i| rows[i].label.to_lowercase().starts_with(&nav.typed));
        if let Some(i) = found {
            self.focus_menu_row(sub, i);
        }
    }

    fn focus_menu_row(&mut self, sub: bool, i: usize) {
        let nav = &mut self.menu_nav;
        nav.set_hot(sub, i);
        let view = if sub { nav.sub_view } else { nav.view };
        let Some(by) = nav.list(sub).get(i).map(|row| reveal_by(row.rect, view)) else {
            return;
        };
        if let Some(cm) = &mut self.context_menu {
            if sub {
                cm.submenu_scroll_y = (cm.submenu_scroll_y + by).clamp(0.0, cm.submenu_max_scroll_y);
            } else {
                cm.scroll_y = (cm.scroll_y + by).clamp(0.0, cm.max_scroll_y);
                // Another row of the menu closes the submenu of the last one.
                cm.set_floating_submenu(0);
            }
        }
    }

    /// Back from the submenu to the row it belongs to.
    pub(in crate::app_ui) fn leave_context_submenu(&mut self) {
        let Some(cm) = &mut self.context_menu else {
            return;
        };
        let kind = cm.floating_submenu();
        cm.set_floating_submenu(0);
        if self.menu_nav.hot.is_some() {
            let parent = self
                .menu_nav
                .rows
                .iter()
                .position(|row| opens_submenu(&row.action) == Some(kind));
            match parent {
                Some(i) => self.menu_nav.set_hot(false, i),
                None => self.menu_nav.hot = None,
            }
        }
    }

    /// Opens and closes submenus as the pointer moves over the rows of a menu.
    pub(in crate::app_ui) fn hover_menu(&mut self, x: f32, y: f32) {
        let (rows, places) = if let Some(cm) = &self.context_menu {
            let rows = (cm.submenu_row_at(x, y), cm.floating_submenu());
            (rows, (cm.menu_rect, cm.submenu_anchor_row, cm.submenu_rect))
        } else if self.show_more_popover {
            let open = self.more_popover_submenu();
            let anchor = self.more_popover_submenu_row(open);
            let rows = (self.more_popover_submenu_at(x, y), open);
            (rows, (self.more_popover_rect, anchor, self.more_popover_submenu_rect))
        } else {
            self.menu_nav.pointer = (x, y);
            return;
        };
        if self.menu_nav.pointer_moved((x, y), rows, places) {
            self.settle_submenu(x, y);
        }
    }

    /// The submenu that belongs to the row under the pointer, or none.
    fn settle_submenu(&mut self, x: f32, y: f32) {
        if let Some(cm) = &mut self.context_menu {
            let kind = cm.submenu_row_at(x, y);
            if kind != 0 {
                self.open_context_submenu(kind);
            } else if cm.menu_rect.contains(x, y) && !cm.submenu_rect.contains(x, y) {
                cm.set_floating_submenu(0);
            }
        } else if self.show_more_popover {
            let kind = self.more_popover_submenu_at(x, y);
            if kind != 0 {
                if kind != self.more_popover_submenu() {
                    self.open_more_popover_submenu(kind == MORE_DEVICES);
                }
            } else if self.more_popover_rect.contains(x, y)
                && !self.more_popover_submenu_rect.contains(x, y)
            {
                self.more_popover_artist_submenu_open = false;
            }
        }
    }

    pub(in crate::app_ui) fn step_menu_aim(&mut self) {
        if self.context_menu.is_none() && !self.show_more_popover {
            self.menu_nav.look_at = None;
        } else if self.menu_nav.pointer_rested() {
            let (x, y) = self.mouse_pos;
            self.settle_submenu(x, y);
            self.menu_nav.opened_at = Some(Instant::now());
        }
    }

    /// The open submenu of the more popover, 0 for none.
    fn more_popover_submenu(&self) -> u8 {
        match (self.more_popover_artist_submenu_open, self.more_popover_submenu_devices) {
            (false, _) => 0,
            (true, false) => MORE_ARTISTS,
            (true, true) => MORE_DEVICES,
        }
    }

    fn more_popover_submenu_row(&self, kind: u8) -> RectF {
        match kind {
            MORE_ARTISTS => self.more_popover_artist_row_rect,
            MORE_DEVICES => self.more_popover_devices_row_rect,
            _ => RectF::default(),
        }
    }

    fn more_popover_submenu_at(&self, x: f32, y: f32) -> u8 {
        [MORE_ARTISTS, MORE_DEVICES]
            .into_iter()
            .find(|&kind| {
                let row = self.more_popover_submenu_row(kind);
                row.w > 1.0 && row.contains(x, y)
            })
            .unwrap_or(0)
    }

    /// Opens submenu `kind` of the context menu, in place of another one if there is one.
    pub(in crate::app_ui) fn open_context_submenu(&mut self, kind: u8) {
        let Some(cm) = &mut self.context_menu else {
            return;
        };
        let before = cm.floating_submenu();
        if before == kind {
            return;
        }
        cm.set_floating_submenu(kind);
        self.menu_nav.sub_rows.clear();
        if before != 0 && !self.settings.reduce_motion {
            self.context_submenu_open_spring.snap(0.35);
        }
        Self::trigger_open_spring(
            &mut self.context_submenu_open_spring,
            self.settings.reduce_motion,
        );
    }

    /// The same row again closes it.
    pub(in crate::app_ui) fn toggle_context_submenu(&mut self, kind: u8) {
        let open = self.context_menu.as_ref().map_or(0, ContextMenuState::floating_submenu);
        if open != kind {
            self.open_context_submenu(kind);
        } else if !self.menu_nav.just_opened() {
            self.leave_context_submenu();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_ui::tests::test_track;

    fn open_menu() -> AppUi {
        let mut ui = AppUi::new(0);
        ui.execute_action(UiAction::OpenTrackContextMenu {
            track: test_track("1", "Track (feat. SZA)", "Kendrick Lamar"),
            anchor: RectF::new(100.0, 100.0, 1.0, 1.0),
        });
        let row = |n: usize, label: &str, action: UiAction| MenuRow {
            rect: RectF::new(0.0, n as f32 * 30.0, 200.0, 28.0),
            action,
            label: label.to_string(),
        };
        ui.menu_nav.rows = vec![
            row(0, "Play Next", UiAction::NextTrack),
            row(1, "Go to Artist", UiAction::ToggleContextArtistSubmenu),
            row(2, "Go to Album", UiAction::PrevTrack),
        ];
        ui.menu_nav.view = RectF::new(0.0, 0.0, 200.0, 60.0);
        let cm = ui.context_menu.as_mut().unwrap();
        cm.menu_rect = RectF::new(0.0, 0.0, 200.0, 120.0);
        cm.max_scroll_y = 30.0;
        ui.mouse_pos = (600.0, 400.0);
        ui
    }

    #[test]
    fn arrows_walk_the_rows_and_wrap() {
        let _sandbox = crate::paths::ScopedTestDataDir::temp_unique("menu_arrows");
        let mut ui = open_menu();
        assert!(ui.on_menu_key_down(VK_DOWN));
        assert_eq!(ui.menu_nav.hot, Some((false, 0)));
        ui.on_menu_key_down(VK_UP);
        assert_eq!(ui.menu_nav.hot, Some((false, 2)));
        assert_eq!(ui.context_menu.as_ref().unwrap().scroll_y, 30.0, "scrolled into view");
        ui.on_menu_key_down(VK_DOWN);
        assert_eq!(ui.menu_nav.hot, Some((false, 0)));
        ui.on_menu_key_down(VK_END);
        assert_eq!(ui.menu_nav.hot, Some((false, 2)));
        ui.on_menu_key_down(VK_HOME);
        assert_eq!(ui.menu_nav.hot, Some((false, 0)));
        ui.context_menu = None;
        assert!(!ui.on_menu_key_down(VK_DOWN), "without a menu the page gets the key");
    }

    #[test]
    fn right_enters_a_submenu_left_and_escape_return_to_its_row() {
        let _sandbox = crate::paths::ScopedTestDataDir::temp_unique("menu_sub");
        let mut ui = open_menu();
        ui.on_menu_key_down(VK_DOWN);
        ui.on_menu_key_down(VK_RIGHT);
        assert_eq!(ui.menu_nav.hot, Some((false, 0)), "this row has no submenu");
        for leave in [0, 1] {
            ui.menu_nav.hot = Some((false, 1));
            if leave == 0 {
                ui.on_menu_key_down(VK_RIGHT);
            } else {
                assert!(ui.on_char_input('\r'));
            }
            assert!(ui.context_menu.as_ref().unwrap().show_artist_submenu);
            assert_eq!(ui.menu_nav.hot, Some((true, 0)));
            if leave == 0 {
                ui.on_menu_key_down(VK_LEFT);
            } else {
                assert!(ui.handle_escape_key());
            }
            assert!(!ui.context_menu.as_ref().unwrap().show_artist_submenu);
            assert_eq!(ui.menu_nav.hot, Some((false, 1)));
        }
        assert!(ui.handle_escape_key() && ui.context_menu.is_none());
    }

    #[test]
    fn enter_chooses_the_lit_row_and_nothing_without_one() {
        let _sandbox = crate::paths::ScopedTestDataDir::temp_unique("menu_enter");
        let mut ui = open_menu();
        assert!(ui.on_char_input('\r'));
        assert!(ui.context_menu.is_some(), "no row is lit");
        // The row under the pointer is lit too, and the arrows go on from there.
        ui.mouse_pos = (50.0, 40.0);
        ui.on_menu_key_down(VK_DOWN);
        assert_eq!(ui.menu_nav.hot, Some((false, 2)));
        ui.menu_nav.hot = None;
        assert!(ui.on_char_input('\r'));
        assert!(ui.context_menu.as_ref().unwrap().show_artist_submenu);
        assert_eq!(ui.menu_nav.hot, Some((true, 0)));
    }

    #[test]
    fn the_highlight_stays_with_its_command() {
        let _sandbox = crate::paths::ScopedTestDataDir::temp_unique("menu_follow");
        let mut ui = open_menu();
        ui.on_menu_key_down(VK_END);
        let row = |action: UiAction| MenuRow { rect: RectF::default(), action, label: String::new() };
        ui.menu_nav.rows.insert(0, row(UiAction::TogglePlayPause));
        ui.menu_nav.follow_hot();
        assert_eq!(ui.menu_nav.hot, Some((false, 3)));
        ui.menu_nav.rows.pop();
        ui.menu_nav.follow_hot();
        assert_eq!(ui.menu_nav.hot, None, "its command is gone");
    }

    #[test]
    fn a_menu_does_not_lead_to_the_page_it_is_on() {
        let _sandbox = crate::paths::ScopedTestDataDir::temp_unique("menu_page");
        let mut ui = AppUi::new(0);
        let is_album = |kind: &str| kind.contains("album");
        ui.detail_data = Some(ContainerDetailData {
            id: "7".into(),
            kind: "library-albums".into(),
            title: "GNX".into(),
            subtitle: String::new(),
            description: String::new(),
            artwork_url: None,
            motion_video_url: None,
            tracks: Vec::new(),
            related_albums: Vec::new(),
            release_sections: Vec::new(),
        });
        assert!(!ui.is_page_of(is_album, "GNX"), "another page is open");
        ui.route = PageRoute::ContainerDetail {
            kind: "library-albums".into(),
            id: "7".into(),
            title_hint: String::new(),
        };
        assert!(ui.is_page_of(is_album, "gnx ") && !ui.is_page_of(is_album, "DAMN."));
        assert!(!ui.is_page_of(is_artist_media_kind, "GNX"));
    }

    #[test]
    fn the_page_beneath_gets_no_keys() {
        let _sandbox = crate::paths::ScopedTestDataDir::temp_unique("menu_keys");
        let mut ui = open_menu();
        for vk in [0x0D, 0x20, 0x08, 0x2E, VK_PRIOR, VK_NEXT, u16::from(b'L')] {
            assert!(ui.on_menu_key_down(vk), "{vk:#x}");
        }
        for vk in [0x10, 0x5B, 0x74, 0xB3] {
            assert!(!ui.on_menu_key_down(vk), "{vk:#x}");
        }
    }

    #[test]
    fn crossing_other_rows_on_the_way_to_a_submenu_keeps_it_open() {
        let _sandbox = crate::paths::ScopedTestDataDir::temp_unique("menu_aim");
        let mut ui = open_menu();
        {
            let cm = ui.context_menu.as_mut().unwrap();
            cm.playlist_row_rect = RectF::new(0.0, 30.0, 200.0, 28.0);
            cm.artist_row_rect = RectF::new(0.0, 60.0, 200.0, 28.0);
        }
        let go = |ui: &mut AppUi, x: f32, y: f32| {
            ui.mouse_pos = (x, y);
            ui.hover_menu(x, y);
        };
        let open = |ui: &AppUi| ui.context_menu.as_ref().unwrap().floating_submenu();
        // Passing over a row does not open its submenu, resting on it does.
        go(&mut ui, 100.0, 40.0);
        assert_eq!(open(&ui), 0);
        assert!(ui.menu_nav.is_aiming() && ui.has_active_overlay_motion());
        go(&mut ui, 100.0, 5.0);
        assert!(!ui.menu_nav.is_aiming());
        go(&mut ui, 100.0, 40.0);
        std::thread::sleep(REST);
        go(&mut ui, 101.0, 41.0);
        ui.step_menu_aim();
        assert_eq!(open(&ui), 4);
        // The click that was under way while it opened leaves it open, a later one closes it.
        ui.execute_action(UiAction::ToggleContextPlaylistSubmenu);
        assert_eq!(open(&ui), 4);
        ui.menu_nav.opened_at = None;
        ui.execute_action(UiAction::ToggleContextPlaylistSubmenu);
        assert_eq!(open(&ui), 0);
        ui.execute_action(UiAction::ToggleContextPlaylistSubmenu);
        assert_eq!(open(&ui), 4);
        {
            let cm = ui.context_menu.as_mut().unwrap();
            cm.submenu_anchor_row = cm.playlist_row_rect;
            cm.submenu_rect = RectF::new(204.0, 24.0, 200.0, 300.0);
        }
        // Down and to the right, over "Go to Artist".
        go(&mut ui, 140.0, 66.0);
        assert_eq!(open(&ui), 4);
        assert!(ui.menu_nav.is_aiming());
        go(&mut ui, 210.0, 90.0);
        assert!(!ui.menu_nav.is_aiming(), "arrived");
        // Straight down is a choice of that row, and so is staying there.
        go(&mut ui, 140.0, 40.0);
        go(&mut ui, 140.0, 66.0);
        assert_eq!(open(&ui), 2);
        go(&mut ui, 140.0, 40.0);
        go(&mut ui, 150.0, 66.0);
        assert_eq!(open(&ui), 4);
        std::thread::sleep(AIM);
        ui.step_menu_aim();
        assert_eq!(open(&ui), 2);
        assert!(!ui.menu_nav.is_aiming());
        go(&mut ui, 60.0, 5.0);
        assert_eq!(open(&ui), 0);
    }

    #[test]
    fn letters_find_rows_and_never_reach_the_player() {
        let _sandbox = crate::paths::ScopedTestDataDir::temp_unique("menu_letters");
        let mut ui = open_menu();
        assert!(ui.on_char_input('g'));
        assert_eq!(ui.menu_nav.hot, Some((false, 1)));
        for ch in "o to al".chars() {
            assert!(ui.on_char_input(ch));
        }
        assert_eq!(ui.menu_nav.hot, Some((false, 2)));
        assert!(ui.on_char_input('l') && !ui.show_lyrics_overlay);
        assert!(ui.context_menu.is_some());
    }

    #[test]
    fn deleting_is_the_last_group_and_the_only_red_one() {
        let delete = UiAction::LocalPlaylist(LocalPlaylistAction::Delete("1".into()));
        let track = test_track("1", "A", "B");
        for harmless in [
            UiAction::DownloadTrack(track.clone()),
            UiAction::PlayNextTrack(track),
            UiAction::OpenPlaylistTransferModal,
            UiAction::ExportCurrentDetailJson,
            UiAction::ToggleContextPlaylistSubmenu,
        ] {
            assert!(!is_destructive(&harmless));
            assert!(group(&harmless) < group(&delete));
        }
        assert!(is_destructive(&delete));
    }
}
