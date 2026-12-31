//! Order of the sidebar's rows, moving them while the sidebar is being edited (with the pointer or
//! with Alt and an arrow key), and dragging the edge of the sidebar to make it wider or narrower.
use super::sidebar_nav::SIDEBAR_ROW_H;
use super::*;
use crate::plugins::ui_layout::ResolvedSlot;

const EDGE_ZONE: f32 = 30.0;
const EDGE_SPEED_DIP_S: f32 = 480.0;

const MIN_WIDTH: f32 = 208.0;
const MAX_WIDTH: f32 = 400.0;
/// What a wider sidebar must leave for the page.
const MIN_PAGE_WIDTH: f32 = 596.0;
/// Dragged this far below the minimum, the sidebar closes.
const CLOSE_BELOW: f32 = 80.0;

/// A press on a row in edit mode, which becomes a move once the pointer travels.
#[derive(Clone, Copy, Debug)]
pub struct SidebarRowDrag {
    pub key: &'static str,
    pub press_y: f32,
    /// Distance from the top of the row to the pointer.
    pub grab: f32,
    pub moved: bool,
}

/// A row that can be moved, and where its place is in the window.
#[derive(Clone, Copy, Debug, PartialEq)]
struct PlacedRow {
    key: &'static str,
    /// Rows move only within their own section.
    section: &'static str,
    y: f32,
}

#[derive(Default)]
pub(in crate::app_ui) struct SidebarEditFx {
    rows: Vec<PlacedRow>,
    /// How far a row is drawn below its place, and its speed.
    shifts: HashMap<&'static str, (f32, f32)>,
    /// Row in hand, or the one dropped last; it is drawn above the others.
    pub top_row: Option<&'static str>,
    pub lift: f32,
    lift_vel: f32,
    /// `sidebar_order` when the row was picked up.
    before: Option<Vec<String>>,
    pub moving: bool,
}

/// The user's order of `keys`, as indices. A row they never moved (a new one, or one of a plugin,
/// whose key is empty) stays behind the row it follows by default.
fn user_order(keys: &[&str], order: &[String]) -> Vec<usize> {
    let rank = |i: usize| order.iter().position(|k| !k.is_empty() && k == keys[i]);
    let mut out: Vec<usize> = (0..keys.len()).filter(|&i| rank(i).is_some()).collect();
    out.sort_by_key(|&i| rank(i));
    for i in 0..keys.len() {
        if rank(i).is_none() {
            let at = match i.checked_sub(1) {
                Some(before) => out.iter().position(|&j| j == before).map_or(out.len(), |p| p + 1),
                None => 0,
            };
            out.insert(at, i);
        }
    }
    out
}

/// Widths near the default one catch, so that it can be found again.
fn width_at(x: f32) -> f32 {
    let w = x.round().clamp(MIN_WIDTH, MAX_WIDTH);
    if (w - Theme::SIDEBAR_WIDTH).abs() <= 6.0 {
        Theme::SIDEBAR_WIDTH
    } else {
        w
    }
}

fn slot_key(slot: &ResolvedSlot) -> &'static str {
    match slot {
        ResolvedSlot::Builtin(key) => key,
        ResolvedSlot::Plugin(_) => "",
    }
}

impl AppUi {
    /// Rows of one section in the order the user gave them.
    pub(in crate::app_ui) fn sidebar_in_order<'a>(
        &self,
        slots: &'a [ResolvedSlot],
    ) -> Vec<&'a ResolvedSlot> {
        let keys: Vec<&str> = slots.iter().map(slot_key).collect();
        user_order(&keys, &self.settings.sidebar_order).into_iter().map(|i| &slots[i]).collect()
    }

    /// The same for lists that are not made of slots.
    pub(in crate::app_ui) fn sort_sidebar_items<T: Clone>(
        &self,
        items: Vec<T>,
        key: impl Fn(&T) -> &'static str,
    ) -> Vec<T> {
        if self.settings.sidebar_order.is_empty() {
            return items;
        }
        let keys: Vec<&str> = items.iter().map(key).collect();
        user_order(&keys, &self.settings.sidebar_order)
            .into_iter()
            .map(|i| items[i].clone())
            .collect()
    }

    fn sidebar_drag(&self) -> Option<SidebarRowDrag> {
        match self.active_drag {
            Some(ActiveDrag::SidebarRow(d)) if d.moved && self.sidebar_edit_mode => Some(d),
            _ => None,
        }
    }

    fn sidebar_edit_dt(&self) -> f32 {
        self.frame_dt * clamp_animation_speed(self.settings.animation_speed)
    }

    pub(in crate::app_ui) fn sidebar_row_movable(&self, key: &str) -> bool {
        self.sidebar_fx.rows.iter().any(|row| row.key == key)
    }

    /// Another row is in hand, so this one does not react to the pointer.
    pub(in crate::app_ui) fn sidebar_row_passed_over(&self, key: &str) -> bool {
        self.sidebar_drag().is_some_and(|d| d.key != key)
    }

    /// Call before the rows of a frame are placed.
    pub(in crate::app_ui) fn begin_sidebar_rows(&mut self, list: RectF) {
        let drag = self.sidebar_drag();
        if let Some(d) = drag {
            self.sidebar_fx.top_row = Some(d.key);
            self.scroll_sidebar_at_edge(list);
            self.carry_sidebar_row(d, self.mouse_pos.1);
        }
        let dt = self.sidebar_edit_dt();
        let to = if drag.is_some() { 1.0 } else { 0.0 };
        let fx = &mut self.sidebar_fx;
        if self.settings.reduce_motion {
            (fx.lift, fx.lift_vel) = (to, 0.0);
        }
        fx.moving |= pace::glide(&mut fx.lift, &mut fx.lift_vel, to, dt, pace::CONTROL, 0.01);
        if drag.is_none() && fx.lift == 0.0 {
            fx.top_row = None;
        }
        fx.rows.clear();
    }

    /// Notes the place of a row and returns how far from it the row is drawn.
    pub(in crate::app_ui) fn place_sidebar_row(
        &mut self,
        key: &'static str,
        section: &'static str,
        y: f32,
        list: RectF,
    ) -> f32 {
        if self.sidebar_edit_mode || self.sidebar_edit_spring.value > 0.02 {
            self.sidebar_fx.rows.push(PlacedRow { key, section, y });
        }
        if let Some(d) = self.sidebar_drag().filter(|d| d.key == key) {
            let bottom = (list.bottom() - SIDEBAR_ROW_H).max(list.y);
            let at = (self.mouse_pos.1 - d.grab).clamp(list.y, bottom) - y;
            self.sidebar_fx.shifts.insert(key, (at, 0.0));
            return at;
        }
        let (snap, dt) = (self.settings.reduce_motion, self.sidebar_edit_dt());
        let fx = &mut self.sidebar_fx;
        let Some((at, speed)) = fx.shifts.get_mut(key) else {
            return 0.0;
        };
        if snap {
            (*at, *speed) = (0.0, 0.0);
        }
        fx.moving |= pace::glide(at, speed, 0.0, dt, pace::CONTROL, 0.3);
        let shift = *at;
        if (*at, *speed) == (0.0, 0.0) {
            fx.shifts.remove(key);
        }
        shift
    }

    fn scroll_sidebar_at_edge(&mut self, list: RectF) {
        let my = self.mouse_pos.1;
        let depth = if my < list.y + EDGE_ZONE {
            (my - list.y - EDGE_ZONE).max(-EDGE_ZONE)
        } else {
            (my - list.bottom() + EDGE_ZONE).clamp(0.0, EDGE_ZONE)
        };
        let step = depth / EDGE_ZONE * EDGE_SPEED_DIP_S * self.frame_dt;
        let to = (self.sidebar_scroll_y + step).clamp(0.0, self.sidebar_max_scroll_y);
        let by = to - self.sidebar_scroll_y;
        if by != 0.0 {
            self.sidebar_scroll_y = to;
            self.sidebar_fx.rows.iter_mut().for_each(|row| row.y -= by);
            self.sidebar_fx.moving = true;
        }
        self.sidebar_scroll_target_y = self.sidebar_scroll_y;
    }

    /// Picks up the row under a press in edit mode. A press that stays put remains a click.
    pub(in crate::app_ui) fn begin_sidebar_row_drag(&mut self, key: &str, y: f32) -> bool {
        let row = self.sidebar_fx.rows.iter().find(|row| row.key == key).copied();
        let Some(row) = row.filter(|row| (0.0..SIDEBAR_ROW_STEP).contains(&(y - row.y))) else {
            return false;
        };
        self.sidebar_fx.before = Some(self.settings.sidebar_order.clone());
        self.active_drag = Some(ActiveDrag::SidebarRow(SidebarRowDrag {
            key: row.key,
            press_y: y,
            grab: y - row.y,
            moved: false,
        }));
        true
    }

    pub(in crate::app_ui) fn apply_sidebar_row_drag(
        &mut self,
        drag: SidebarRowDrag,
        y: f32,
        commit: bool,
    ) {
        let moved = drag.moved || (y - drag.press_y).abs() > 5.0;
        if moved {
            self.carry_sidebar_row(drag, y);
        }
        if !commit {
            self.active_drag = Some(ActiveDrag::SidebarRow(SidebarRowDrag { moved, ..drag }));
            return;
        }
        let before = self.sidebar_fx.before.take();
        if !moved {
            self.execute_action(UiAction::ToggleSidebarItemHidden(drag.key.to_string()));
        } else if before.as_ref() != Some(&self.settings.sidebar_order) {
            self.save_sidebar_layout();
        }
    }

    /// Esc puts a row in hand back where it was.
    pub(in crate::app_ui) fn cancel_sidebar_row_drag(&mut self) -> bool {
        let Some(ActiveDrag::SidebarRow(d)) = self.active_drag else {
            return false;
        };
        self.active_drag = None;
        if let Some(before) = self.sidebar_fx.before.take() {
            if before != self.settings.sidebar_order {
                let section = self.sidebar_section_rows(d.key);
                let keys: Vec<&'static str> = self.sidebar_default_keys(&section);
                let old = user_order(&keys, &before).into_iter().map(|i| keys[i]).collect();
                self.set_sidebar_section_order(old);
            }
        }
        true
    }

    /// Alt+Up / Alt+Down in edit mode moves the row that has the keyboard focus.
    pub(in crate::app_ui) fn move_focused_sidebar_row(&mut self, up: bool) -> bool {
        if !self.sidebar_edit_mode || !self.key_focus.visible || self.active_drag.is_some() {
            return false;
        }
        let Some(UiAction::ToggleSidebarItemHidden(key)) = self.focused_action().cloned() else {
            return false;
        };
        let mut keys: Vec<_> =
            self.sidebar_section_rows(&key).into_iter().map(|row| row.key).collect();
        let Some(from) = keys.iter().position(|k| *k == key) else {
            return false;
        };
        let to = if up { from.saturating_sub(1) } else { (from + 1).min(keys.len() - 1) };
        if from != to {
            keys.swap(from, to);
            self.set_sidebar_section_order(keys);
            self.save_sidebar_layout();
        }
        true
    }

    /// The rows of the section that `key` is in, from top to bottom.
    fn sidebar_section_rows(&self, key: &str) -> Vec<PlacedRow> {
        let rows = &self.sidebar_fx.rows;
        let section = rows.iter().find(|row| row.key == key).map(|row| row.section);
        rows.iter().filter(|row| Some(row.section) == section).copied().collect()
    }

    /// Gives the row in hand the place it is held over.
    fn carry_sidebar_row(&mut self, drag: SidebarRowDrag, y: f32) {
        let rows = self.sidebar_section_rows(drag.key);
        let top = y - drag.grab;
        let away = |i: &usize| (rows[*i].y - top).abs();
        let Some(from) = rows.iter().position(|row| row.key == drag.key) else {
            return;
        };
        let to = (0..rows.len()).min_by(|a, b| away(a).total_cmp(&away(b))).unwrap_or(from);
        if from != to {
            let mut keys: Vec<_> = rows.iter().map(|row| row.key).collect();
            let key = keys.remove(from);
            keys.insert(to, key);
            self.set_sidebar_section_order(keys);
        }
    }

    fn sidebar_default_keys(&self, rows: &[PlacedRow]) -> Vec<&'static str> {
        let safe = self.plugins_ui.effective_safe_mode().bypass_third_party_plugins;
        let layout = self.ui_layout.active(safe);
        let slots = [&layout.sidebar.primary[..], self.sidebar_library_slots(layout)];
        slots
            .into_iter()
            .flatten()
            .map(slot_key)
            .filter(|key| rows.iter().any(|row| row.key == *key))
            .collect()
    }

    /// Stores a new order of one section. On screen every row starts from where it was.
    fn set_sidebar_section_order(&mut self, keys: Vec<&'static str>) {
        let Some(rows) = keys.first().map(|key| self.sidebar_section_rows(key)) else {
            return;
        };
        for (key, place) in keys.iter().zip(&rows) {
            let Some(old) = rows.iter().find(|row| row.key == *key) else {
                continue;
            };
            if old.y != place.y {
                self.sidebar_fx.shifts.entry(old.key).or_default().0 += old.y - place.y;
            }
        }
        let section = rows.first().map(|row| row.section);
        let places = self.sidebar_fx.rows.iter_mut().filter(|row| Some(row.section) == section);
        for (place, key) in places.zip(&keys) {
            place.key = *key;
        }
        // Nothing is stored for a section that is back in its default order.
        let default = self.sidebar_default_keys(&rows);
        let order = &mut self.settings.sidebar_order;
        order.retain(|k| !keys.iter().any(|key| key == k));
        if keys != default {
            order.extend(keys.iter().map(|k| k.to_string()));
        }
    }

    /// Width of the docked sidebar. The user's choice waits while the window is too small for it.
    pub(in crate::app_ui) fn sidebar_width(&self) -> f32 {
        let room = (self.last_win_w - MIN_PAGE_WIDTH).max(Theme::SIDEBAR_WIDTH);
        self.settings.sidebar_width.clamp(MIN_WIDTH, MAX_WIDTH.min(room))
    }

    /// The strip at the edge of the docked sidebar that drags it. It ends below the top bar, which
    /// moves the window.
    pub(in crate::app_ui) fn push_sidebar_edge(&mut self, sb: RectF) {
        self.hit_regions.push(HitRegion {
            rect: RectF::new(sb.right() - 4.0, TOP_BAR_GUARD_H, 8.0, sb.h - TOP_BAR_GUARD_H),
            action: UiAction::DragSidebarEdge,
        });
    }

    /// Whether the pointer at `(lx, ly)` drags the edge of the sidebar, for the cursor.
    pub fn is_sidebar_edge_at(&self, lx: f32, ly: f32) -> bool {
        if matches!(self.active_drag, Some(ActiveDrag::SidebarEdge { .. })) {
            return true;
        }
        let top = self.hit_regions.iter().rev().find(|h| h.rect.contains(lx, ly));
        !self.show_lyrics_overlay
            && !self.show_settings_overlay
            && top.is_some_and(|h| matches!(h.action, UiAction::DragSidebarEdge))
    }

    /// A double click brings the default width back.
    pub(in crate::app_ui) fn begin_sidebar_edge_drag(&mut self, x: f32) {
        let now = Instant::now();
        let last = self.sidebar_edge_pressed_at.replace(now);
        if last.is_some_and(|at| now - at < std::time::Duration::from_millis(450)) {
            self.sidebar_edge_pressed_at = None;
            self.settings.sidebar_width = Theme::SIDEBAR_WIDTH;
            self.save_sidebar_layout();
            return;
        }
        self.active_drag =
            Some(ActiveDrag::SidebarEdge { grab: x - self.sidebar_width(), press_x: x });
    }

    pub(in crate::app_ui) fn drag_sidebar_edge(
        &mut self,
        grab: f32,
        press_x: f32,
        x: f32,
        commit: bool,
    ) {
        if (x - press_x).abs() > 2.0 || self.sidebar_edge_pressed_at.is_none() {
            self.sidebar_edge_pressed_at = None;
            if x - grab < MIN_WIDTH - CLOSE_BELOW {
                self.active_drag = None;
                let shown = self.sidebar_width();
                self.settings.sidebar_width = width_at(press_x - grab);
                self.save_sidebar_layout();
                // It closes from where it is, not from the width it had before.
                self.sidebar_open_spring.value = shown / self.sidebar_width();
                self.execute_action(UiAction::ToggleSidebar);
                return;
            }
            self.settings.sidebar_width = width_at(x - grab);
            if commit {
                self.save_sidebar_layout();
            }
        }
    }

    fn save_sidebar_layout(&self) {
        if self.wake_hwnd != 0 {
            self.save_settings();
        }
    }

    /// What the rows in motion add to the fingerprint of the window.
    pub(in crate::app_ui) fn sidebar_edit_fp(&self) -> u64 {
        let fx = &self.sidebar_fx;
        fx.shifts.iter().fold(u64::from(fx.lift.to_bits()), |h, (key, (at, _))| {
            let at = u64::from(at.to_bits()).wrapping_mul(0x9E37_79B9_7F4A_7C15);
            h ^ fnv1a_hover_key("sb_shift", key).wrapping_add(at)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_the_user_never_moved_stay_behind_their_neighbour() {
        let keys = ["a", "b", "", "c", "d"];
        let order = |o: &[&str]| {
            let o: Vec<String> = o.iter().map(|s| s.to_string()).collect();
            user_order(&keys, &o).into_iter().map(|i| keys[i]).collect::<Vec<_>>()
        };
        assert_eq!(order(&[]), keys);
        assert_eq!(order(&["x", "y"]), keys);
        // The plugin row follows "b", the new row "d" follows "c".
        assert_eq!(order(&["c", "b", "a"]), ["c", "d", "b", "", "a"]);
    }

    fn place(ui: &mut AppUi) -> Vec<&'static str> {
        let list = RectF::new(0.0, 50.0, 260.0, 700.0);
        ui.frame_dt = 0.0;
        ui.sidebar_fx.moving = false;
        ui.begin_sidebar_rows(list);
        let layout = std::sync::Arc::clone(ui.ui_layout.active(false));
        let keys: Vec<_> =
            ui.sidebar_in_order(ui.sidebar_library_slots(&layout)).into_iter().map(slot_key).collect();
        for (i, key) in keys.iter().enumerate() {
            ui.place_sidebar_row(key, "library", 100.0 + i as f32 * SIDEBAR_ROW_STEP, list);
        }
        keys
    }

    #[test]
    fn a_row_follows_the_pointer_and_stays_where_it_is_dropped() {
        let _sandbox = crate::paths::ScopedTestDataDir::temp_unique("sidebar-order");
        let mut ui = AppUi::new(0);
        ui.sidebar_edit_mode = true;
        let start = place(&mut ui);
        let (first, second) = (start[0], start[1]);

        // A press that stays put is a click.
        assert!(ui.begin_sidebar_row_drag(first, 110.0));
        ui.apply_drag_at_xy(40.0, 112.0, true);
        assert_eq!(ui.settings.hidden_sidebar_keys, [first]);
        ui.settings.hidden_sidebar_keys.clear();
        assert!(ui.settings.sidebar_order.is_empty());

        // Two rows down. The row passed over glides up from where it was.
        assert!(ui.begin_sidebar_row_drag(first, 110.0));
        ui.mouse_pos = (40.0, 110.0 + 2.0 * SIDEBAR_ROW_STEP);
        ui.apply_drag_at_xy(40.0, ui.mouse_pos.1, false);
        assert_eq!(place(&mut ui)[..3], [second, start[2], first]);
        assert_eq!(ui.sidebar_fx.shifts[second].0, SIDEBAR_ROW_STEP);
        ui.apply_drag_at_xy(40.0, ui.mouse_pos.1, true);
        ui.active_drag = None;
        assert_eq!(place(&mut ui)[..3], [second, start[2], first]);
        assert_eq!(ui.sidebar_library_items_for()[2].0, first);

        // Esc takes a move back, and leaves edit mode only the next time.
        assert!(ui.begin_sidebar_row_drag(second, 110.0));
        ui.mouse_pos.1 = 110.0 + 5.0 * SIDEBAR_ROW_STEP;
        ui.apply_drag_at_xy(40.0, ui.mouse_pos.1, false);
        assert_eq!(place(&mut ui)[5], second);
        assert!(ui.handle_escape_key() && ui.sidebar_edit_mode);
        assert_eq!(place(&mut ui)[..3], [second, start[2], first]);

        // Back in the default order nothing is stored, and at rest nothing moves.
        assert!(ui.begin_sidebar_row_drag(first, 110.0 + 2.0 * SIDEBAR_ROW_STEP));
        ui.mouse_pos.1 = 110.0;
        ui.apply_drag_at_xy(40.0, 110.0, true);
        ui.active_drag = None;
        assert_eq!(place(&mut ui), start);
        assert!(ui.settings.sidebar_order.is_empty());
        ui.settings.reduce_motion = true;
        place(&mut ui);
        place(&mut ui);
        assert!(!ui.sidebar_fx.moving && ui.sidebar_fx.shifts.is_empty());
        assert_eq!(ui.sidebar_fx.top_row, None);
    }
    #[test]
    fn the_edge_of_the_sidebar_drags_between_its_limits() {
        let _sandbox = crate::paths::ScopedTestDataDir::temp_unique("sidebar-width");
        let mut ui = AppUi::new(0);
        ui.last_win_w = 1280.0;
        assert_eq!(ui.sidebar_width(), Theme::SIDEBAR_WIDTH);
        let drag = |ui: &mut AppUi, from: f32, to: f32| {
            ui.sidebar_edge_pressed_at = None;
            ui.begin_sidebar_edge_drag(from);
            ui.apply_drag_at_xy(to, 300.0, false);
            ui.apply_drag_at_xy(to, 300.0, true);
            ui.active_drag = None;
        };
        drag(&mut ui, 265.0, 331.0);
        assert_eq!(ui.sidebar_width(), 330.0);
        // A small window gets the default width, and the choice is back in a large one.
        ui.last_win_w = 860.0;
        assert_eq!(ui.sidebar_width(), Theme::SIDEBAR_WIDTH);
        ui.last_win_w = 1280.0;
        drag(&mut ui, 330.0, 900.0);
        assert_eq!(ui.sidebar_width(), MAX_WIDTH);
        drag(&mut ui, 400.0, 180.0);
        assert_eq!(ui.sidebar_width(), MIN_WIDTH);
        drag(&mut ui, 208.0, 260.0);
        assert_eq!(ui.sidebar_width(), Theme::SIDEBAR_WIDTH);

        // Far enough in, it closes and keeps the width it had.
        drag(&mut ui, 264.0, 310.0);
        assert!(!ui.settings.sidebar_collapsed);
        ui.sidebar_edge_pressed_at = None;
        ui.begin_sidebar_edge_drag(310.0);
        ui.apply_drag_at_xy(180.0, 300.0, false);
        ui.apply_drag_at_xy(60.0, 300.0, false);
        assert!(ui.settings.sidebar_collapsed && ui.active_drag.is_none());
        assert_eq!(ui.settings.sidebar_width, 310.0);
        // It closes from the narrowest width, where the drag had left it.
        assert!((ui.sidebar_open_spring.value * ui.sidebar_width() - MIN_WIDTH).abs() < 0.01);

        // Two clicks bring the default back; one changes nothing.
        ui.begin_sidebar_edge_drag(310.0);
        ui.apply_drag_at_xy(310.0, 300.0, true);
        ui.active_drag = None;
        assert_eq!(ui.settings.sidebar_width, 310.0);
        ui.begin_sidebar_edge_drag(310.0);
        assert_eq!(ui.settings.sidebar_width, Theme::SIDEBAR_WIDTH);
        assert!(ui.active_drag.is_none());

        let old: AppSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(old.sidebar_width, Theme::SIDEBAR_WIDTH);
    }
}
