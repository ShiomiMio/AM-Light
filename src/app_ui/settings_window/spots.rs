//! The settings as a screen reader sees and presses them.
use super::keyboard::KeyFocus;
use super::*;
use crate::app_ui::key_focus::{action_key, debug_key};

const KEY_A: u16 = 0x41;

pub(in crate::app_ui) enum Spot<'a> {
    Search(&'a str),
    Clear,
    /// Row of the sidebar, and whether its page is open.
    Section(bool),
    Result,
    Window(SettingsWindowCmd),
    Page(&'a UiAction),
}

/// Something that can be pressed, in the coordinates of the settings.
pub(in crate::app_ui) struct SettingsSpot<'a> {
    pub key: u64,
    pub rect: RectF,
    pub spot: Spot<'a>,
    /// Whether the keyboard is on it.
    pub focused: bool,
}

impl SettingsSurface {
    pub(in crate::app_ui) fn spots(&self, ui: &AppUi) -> Vec<SettingsSpot<'_>> {
        let open = ui.settings_nav.active_subpage.unwrap_or(Section::General);
        let mut spots: Vec<SettingsSpot> = Vec::new();
        for (rect, link) in &self.links {
            let (spot, focused) = match link {
                Link::Search => {
                    let on = self.focused || self.key_focus == Some(KeyFocus::Search);
                    (Spot::Search(&self.query), on)
                }
                Link::Clear => (Spot::Clear, false),
                Link::Category(section) => {
                    let on = *section == open;
                    (Spot::Section(on), on && self.key_focus == Some(KeyFocus::Sidebar))
                }
                Link::Target(_) => (Spot::Result, false),
                Link::WindowControl(cmd) => (Spot::Window(*cmd), false),
            };
            // Not its number, which changes when a search begins.
            let key = match link {
                Link::Search => debug_key(&"settings search"),
                Link::Clear => debug_key(&"settings clear"),
                Link::Category(section) => debug_key(&("settings", section)),
                Link::Target(item) => debug_key(&("settings", item.section, item.label)),
                Link::WindowControl(cmd) => debug_key(&("settings", cmd)),
            };
            spots.push(SettingsSpot { key, rect: *rect, spot, focused });
        }
        let first = spots.len();
        for h in &self.hits {
            if matches!(h.action, UiAction::SwallowClick | UiAction::ScrubPageScrollbar { .. }) {
                continue;
            }
            let back = matches!(h.action, UiAction::CloseSettingsDetail);
            spots.push(SettingsSpot {
                key: action_key(&h.action),
                rect: h.rect,
                spot: Spot::Page(&h.action),
                focused: back && self.key_focus == Some(KeyFocus::Back),
            });
        }
        if let Some(KeyFocus::Page(x, y)) = self.key_focus {
            let away = |s: &SettingsSpot| {
                (s.rect.center_x() - x).abs() * 0.5 + (s.rect.center_y() + self.scroll - y).abs()
            };
            let near = spots[first..].iter_mut().min_by(|a, b| away(a).total_cmp(&away(b)));
            if let Some(near) = near.filter(|s| (s.rect.center_y() + self.scroll - y).abs() < 30.0) {
                near.focused = true;
            }
        }
        spots
    }

    /// Clicks there without moving the pointer or the ring of the keyboard.
    pub(in crate::app_ui) fn press_at(&mut self, ui: &mut AppUi, x: f32, y: f32) {
        let (pointer, focus) = (self.pointer, self.key_focus);
        self.down(ui, x, y);
        self.up(ui, x, y);
        self.pointer = pointer;
        self.key_focus = self.key_focus.or(focus);
    }

    pub(in crate::app_ui) fn focus_at(&mut self, ui: &mut AppUi, x: f32, y: f32) {
        let link = self.links.iter().rev().find(|(rect, _)| rect.contains(x, y)).map(|(_, l)| *l);
        match link {
            Some(Link::Search | Link::Clear) => self.focus_search(ui),
            Some(_) => {
                self.focused = false;
                self.key_focus = Some(KeyFocus::Sidebar);
            }
            None => {
                self.focused = false;
                self.key_focus = Some(KeyFocus::Page(x, y + self.scroll));
            }
        }
    }

    /// Replaces the text of the field that was just pressed.
    pub(in crate::app_ui) fn type_over(&mut self, ui: &mut AppUi, text: &str) {
        if self.typing(ui) {
            self.key_down(ui, KEY_A, true, false);
            self.paste(ui, text);
        }
    }

    /// Position from 0 to 1 and the visible part, where the page is longer than its view.
    pub(in crate::app_ui) fn scroll_part(&self) -> Option<(f32, f32)> {
        (self.max_scroll > 1.0).then(|| {
            let at = (self.scroll_target / self.max_scroll).clamp(0.0, 1.0);
            (at, self.body_h / (self.body_h + self.max_scroll).max(1.0))
        })
    }

    pub(in crate::app_ui) fn scroll_to_part(&mut self, part: f32) {
        self.scroll_target = self.max_scroll.max(0.0) * part.clamp(0.0, 1.0);
        self.animating = true;
    }

    pub(in crate::app_ui) fn scroll_by_views(&mut self, views: f32) {
        self.scroll_target =
            (self.scroll_target + self.body_h * views).clamp(0.0, self.max_scroll.max(0.0));
        self.animating = true;
    }
}
