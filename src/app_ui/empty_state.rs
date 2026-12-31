//! The centred "nothing here" view shared by the library, search and download pages.

use super::*;

const ICON_SIZE: f32 = 46.0;
const BUTTON_H: f32 = 34.0;
const BUTTON_GAP: f32 = 10.0;
/// Longest line of the title and the sentence below it.
const TEXT_MAX_W: f32 = 440.0;

pub(in crate::app_ui) struct EmptyState<'a> {
    pub icon: SfIcon,
    pub title: &'a str,
    pub body: &'a str,
    /// The first one is the main button.
    pub actions: Vec<(&'a str, UiAction)>,
    /// Fill of the main button.
    pub accent: Color,
}

struct Layout {
    icon: RectF,
    title: RectF,
    body: RectF,
    buttons: Vec<RectF>,
    bottom: f32,
}

/// Stacks icon, title, sentence and button rows and centres them between `top` and `floor`,
/// a little above the middle. Buttons wrap when a row is full.
fn layout(
    x0: f32,
    w: f32,
    top: f32,
    floor: f32,
    title_h: f32,
    body_h: f32,
    button_ws: &[f32],
) -> Layout {
    let mut rows: Vec<Vec<f32>> = Vec::new();
    let row_w = |row: &[f32]| row.iter().sum::<f32>() + BUTTON_GAP * row.len().saturating_sub(1) as f32;
    for &bw in button_ws {
        let bw = bw.min(w);
        match rows.last_mut() {
            Some(row) if row_w(row) + BUTTON_GAP + bw <= w => row.push(bw),
            _ => rows.push(vec![bw]),
        }
    }
    let body_gap = if body_h > 0.0 { 6.0 } else { 0.0 };
    let buttons_h = if rows.is_empty() {
        0.0
    } else {
        20.0 + rows.len() as f32 * (BUTTON_H + BUTTON_GAP) - BUTTON_GAP
    };
    let block_h = ICON_SIZE + 14.0 + title_h + body_gap + body_h + buttons_h;
    let y0 = top + ((floor - top - block_h) * 0.42).max(24.0);

    let text_w = w.min(TEXT_MAX_W);
    let text_x = x0 + (w - text_w) * 0.5;
    let icon = RectF::new(x0 + (w - ICON_SIZE) * 0.5, y0, ICON_SIZE, ICON_SIZE);
    let title = RectF::new(text_x, icon.bottom() + 14.0, text_w, title_h);
    let body = RectF::new(text_x, title.bottom() + body_gap, text_w, body_h);
    let mut buttons = Vec::with_capacity(button_ws.len());
    let mut by = body.bottom() + 20.0;
    for row in &rows {
        let mut bx = x0 + (w - row_w(row)) * 0.5;
        for &bw in row {
            buttons.push(RectF::new(bx, by, bw, BUTTON_H));
            bx += bw + BUTTON_GAP;
        }
        by += BUTTON_H + BUTTON_GAP;
    }
    Layout { icon, title, body, buttons, bottom: y0 + block_h }
}

/// Label colour on a filled button: white, except on bright fills such as Spotify's green.
pub(in crate::app_ui) fn label_on(fill: Color) -> Color {
    if fill.relative_luminance() > 0.34 {
        Theme::HERO_PLAY_FG
    } else {
        Color::rgb(255, 255, 255)
    }
}

impl AppUi {
    /// Height the player bar, and the tabs of a narrow window, take from the lower edge.
    pub(in crate::app_ui) fn bars_below_page(&self, r: &D2DRenderer) -> f32 {
        if r.logical_width() < Theme::COMPACT_WIDTH && !self.minimal_mode {
            compact::DOCK_HEIGHT
        } else {
            Theme::MINI_PLAYER_HEIGHT + Theme::MINI_PLAYER_BOTTOM_MARGIN
        }
    }

    /// Draws `state` in the part of the page that is visible below `y`. Returns where it ends.
    pub(in crate::app_ui) fn draw_empty_state(
        &mut self,
        r: &mut D2DRenderer,
        x0: f32,
        y: f32,
        w: f32,
        state: EmptyState,
    ) -> f32 {
        let text_w = w.min(TEXT_MAX_W);
        let title_h = r.measure_wrapped_text_height(state.title, text_w, 20.0, 700).ceil().min(56.0);
        let body_h = if state.body.is_empty() {
            0.0
        } else {
            r.measure_wrapped_text_height(state.body, text_w, 13.5, 400).ceil()
        };
        let widths: Vec<f32> = state
            .actions
            .iter()
            .enumerate()
            .map(|(i, (label, _))| {
                let min = if i == 0 { 112.0 } else { 84.0 };
                Self::fitted_w(r, label, 13.0, 600, 34.0, min)
            })
            .collect();
        // Measured from where the page starts, so the block does not drift while scrolling.
        let top = y + self.scroll_y;
        let win_h = r.logical_height();
        let floor = win_h - self.bars_below_page(r) - 12.0;
        let l = layout(x0, w, top, floor, title_h, body_h, &widths);
        // Where not everything fits above the player, the words are worth more than the picture.
        let picture = l.bottom <= floor;
        let gain = if picture { 0.0 } else { ICON_SIZE + 14.0 };
        let up = self.scroll_y + gain;
        let shift = |rect: RectF| RectF::new(rect.x, rect.y - up, rect.w, rect.h);

        if picture {
            r.draw_icon(state.icon, shift(l.icon), Theme::text_muted());
        }
        r.draw_text(
            state.title,
            shift(l.title),
            20.0,
            700,
            Theme::text_primary(),
            TextAlign::Center,
            false,
            true,
        );
        if body_h > 0.0 {
            r.draw_text(
                state.body,
                shift(l.body),
                13.5,
                400,
                Theme::text_secondary(),
                TextAlign::Center,
                false,
                true,
            );
        }
        for (i, ((label, action), rect)) in state.actions.into_iter().zip(&l.buttons).enumerate() {
            let fill = (i == 0).then_some(state.accent);
            self.draw_empty_state_button(r, shift(*rect), label, fill, action);
        }
        // The page adds room for the player bar below what is returned here. `floor` already
        // keeps clear of it, so a block that fits must not make the page scroll.
        let bottom = l.bottom - gain;
        let end = if bottom <= floor { bottom.min(win_h - 164.0) } else { bottom };
        end - self.scroll_y
    }

    /// Capsule button of a page without content; `fill` for the main one.
    pub(in crate::app_ui) fn draw_empty_state_button(
        &mut self,
        r: &mut D2DRenderer,
        rect: RectF,
        label: &str,
        fill: Option<Color>,
        action: UiAction,
    ) {
        let hov = self.mouse_pos.1 >= TOP_BAR_GUARD_H
            && rect.contains(self.mouse_pos.0, self.mouse_pos.1);
        let glass_off = self.glass_off();
        r.draw_liquid_glass_button(
            rect,
            rect.h * 0.5,
            fill.map_or(GlassBtnVariant::Regular, GlassBtnVariant::Tinted),
            hov,
            self.mouse_down && hov,
            self.mouse_pos,
            glass_off,
        );
        r.draw_text(
            label,
            rect,
            13.0,
            if fill.is_some() { 600 } else { 500 },
            fill.map_or(Theme::text_primary(), label_on),
            TextAlign::Center,
            true,
            false,
        );
        self.hit_regions.push(HitRegion { rect, action });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_is_centred_and_buttons_wrap_inside_the_page() {
        for w in [300.0f32, 420.0, 700.0, 1300.0] {
            let l = layout(40.0, w, 120.0, 720.0, 26.0, 40.0, &[150.0, 130.0, 120.0, 110.0]);
            assert_eq!(l.buttons.len(), 4);
            for b in &l.buttons {
                assert!(b.x >= 40.0 - 0.01 && b.right() <= 40.0 + w + 0.01, "w {w}: {b:?}");
                assert!(b.y >= l.body.bottom() && b.bottom() <= l.bottom + 0.01);
            }
            for (i, a) in l.buttons.iter().enumerate() {
                for b in &l.buttons[i + 1..] {
                    let apart = a.right() <= b.x || b.right() <= a.x || a.bottom() <= b.y || b.bottom() <= a.y;
                    assert!(apart, "w {w}: {a:?} touches {b:?}");
                }
            }
            assert!((l.icon.center_x() - (40.0 + w * 0.5)).abs() < 0.01);
            assert!(l.icon.y > 120.0 && l.bottom < 720.0);
        }
    }

    #[test]
    fn short_window_keeps_a_gap_above_the_icon() {
        let l = layout(0.0, 500.0, 100.0, 220.0, 26.0, 18.0, &[120.0]);
        assert_eq!(l.icon.y, 124.0);
        assert!(l.bottom > 220.0, "the page scrolls instead of squeezing the block");
    }
}
