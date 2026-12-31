//! Bottom buttons of the dialogs: where they go and which one Enter presses.
use super::*;
use super::key_focus::action_key;

const GAP: f32 = 10.0;
const ROW_GAP: f32 = 8.0;
/// Space between the label of a button and its ends, both sides together.
const LABEL_PAD: f32 = 34.0;

/// Places buttons on the bottom edge of a dialog, in reading order and with the default one last.
/// They share a row as long as every label fits, `lead` putting the first one at the left edge.
/// Otherwise the default button gets a row of its own above the others.
pub(in crate::app_ui) fn layout_dialog_buttons(
    widths: &[f32],
    x: f32,
    w: f32,
    bottom: f32,
    h: f32,
    lead: bool,
) -> Vec<RectF> {
    let Some((&default_w, others)) = widths.split_last() else {
        return Vec::new();
    };
    let gaps = |n: usize| GAP * n.saturating_sub(1) as f32;
    let right = x + w;
    if widths.iter().sum::<f32>() + gaps(widths.len()) <= w {
        let mut rects = vec![RectF::default(); widths.len()];
        let mut end = right;
        for (i, &bw) in widths.iter().enumerate().rev() {
            let bx = if lead && i == 0 { x } else { end - bw };
            rects[i] = RectF::new(bx, bottom - h, bw, h);
            end = bx - GAP;
        }
        return rects;
    }
    if others.is_empty() {
        return vec![RectF::new(right - default_w.min(w), bottom - h, default_w.min(w), h)];
    }
    let share = (w - gaps(others.len())) / others.len() as f32;
    let mut rects: Vec<RectF> = if others.iter().all(|&bw| bw <= share) {
        let at = |i: usize| x + i as f32 * (share + GAP);
        (0..others.len()).map(|i| RectF::new(at(i), bottom - h, share, h)).collect()
    } else {
        let row = |i: usize| bottom - h - (others.len() - 1 - i) as f32 * (h + ROW_GAP);
        (0..others.len()).map(|i| RectF::new(x, row(i), w, h)).collect()
    };
    let top = rects.iter().map(|r| r.y).fold(bottom, f32::min);
    rects.push(RectF::new(x, top - ROW_GAP - h, w, h));
    rects
}

/// Height of the rows that `layout_dialog_buttons` makes of these buttons.
pub(in crate::app_ui) fn dialog_buttons_height(widths: &[f32], w: f32, h: f32) -> f32 {
    let rects = layout_dialog_buttons(widths, 0.0, w, 0.0, h, false);
    -rects.iter().map(|r| r.y).fold(0.0, f32::min)
}

/// Width a button needs for its label in the current language.
fn dialog_button_width(
    r: &mut D2DRenderer,
    label: &str,
    size: f32,
    weight: u16,
    min: f32,
) -> f32 {
    let text = i18n::ui_label(label);
    (r.measure_single_line_text_width(&text, size, weight) + LABEL_PAD).ceil().max(min)
}

/// How long a dialog that came up by itself lets keys pass before Enter may answer it.
const POPUP_QUIET: std::time::Duration = std::time::Duration::from_millis(800);
/// Opens the page of the settings where accounts are.
pub(in crate::app_ui) const SIGN_IN: UiAction =
    UiAction::OpenSettingsSubpage(settings_nav::SettingsSectionId::Sources);
pub(in crate::app_ui) const DIALOG_BUTTON_H: f32 = 32.0;
const DIALOG_BUTTON_RADIUS: f32 = 8.0;

/// One button in the bottom row of a dialog.
pub(in crate::app_ui) struct DialogButton<'a> {
    label: &'a str,
    /// `None` while it can't be pressed.
    action: Option<UiAction>,
    destructive: bool,
}

impl<'a> DialogButton<'a> {
    pub fn new(label: &'a str, action: UiAction) -> Self {
        Self { label, action: Some(action), destructive: false }
    }

    pub fn destructive(label: &'a str, action: UiAction) -> Self {
        Self { destructive: true, ..Self::new(label, action) }
    }

    pub fn enabled(self, on: bool) -> Self {
        Self { action: self.action.filter(|_| on), ..self }
    }

    fn width(&self, r: &mut D2DRenderer) -> f32 {
        dialog_button_width(r, self.label, 13.0, 600, 84.0)
    }
}

/// The tint of a small question's glass: what lies below must not run through its words.
pub(in crate::app_ui) fn alert_glass() -> Color {
    if Theme::is_light() {
        Color::rgba(252, 252, 255, 0.86)
    } else {
        Color::rgba(30, 31, 37, 0.84)
    }
}

/// Widths of a row of buttons, for `layout_dialog_buttons`.
pub(in crate::app_ui) fn button_widths(r: &mut D2DRenderer, buttons: &[DialogButton]) -> Vec<f32> {
    buttons.iter().map(|b| b.width(r)).collect()
}

impl ConfirmPrompt {
    pub(in crate::app_ui) fn default_action(&self) -> UiAction {
        if self.destructive {
            UiAction::ClosePromptCancel
        } else {
            UiAction::ConfirmPromptAccept
        }
    }
}

impl AppUi {
    /// Whether nothing can be copied to the chosen service before signing in to it.
    pub(in crate::app_ui) fn transfer_needs_sign_in(&self, tm: &PlaylistTransferState) -> bool {
        match tm.target_backend {
            to if to.is_apple_music() => {
                !tm.fallback_download_to_am_library && self.settings.user_token.trim().is_empty()
            }
            PlaybackBackend::NetEase => self.settings.netease_cookie.trim().is_empty(),
            _ => false,
        }
    }

    pub(in crate::app_ui) fn transfer_default_action(&self, tm: &PlaylistTransferState) -> UiAction {
        if tm.running {
            UiAction::MinimizePlaylistTransferModal
        } else if tm.done {
            UiAction::ClosePlaylistTransferModal
        } else if self.transfer_needs_sign_in(tm) {
            SIGN_IN
        } else {
            UiAction::StartPlaylistTransfer
        }
    }

    /// The button Enter presses in the topmost dialog, which is the filled one. `None` where a
    /// choice has to be made.
    pub(in crate::app_ui) fn dialog_default_action(&self) -> Option<UiAction> {
        if self.close_prompt_open {
            return Some(match &self.confirm_prompt {
                Some(prompt) => prompt.default_action(),
                None => UiAction::ClosePromptChoose(CloseWindowAction::MinimizeToTray),
            });
        }
        if let Some(dialog) = &self.local_playlist_dialog {
            return Some(dialog.default_action());
        }
        if self.artist_picker_modal.is_some() {
            return None;
        }
        if self.whats_new_modal.is_some() {
            return Some(UiAction::DismissWhatsNewModal);
        }
        if let Some(update) = &self.update_modal {
            return Some(if update.downloading {
                UiAction::MinimizeUpdateModal
            } else {
                UiAction::StartAutoUpdateNow
            });
        }
        if let Some(transfer) = &self.transfer_modal {
            return Some(self.transfer_default_action(transfer));
        }
        if self.local_folder_modal.is_some() {
            return Some(UiAction::ConfirmLocalFolderPickerModal);
        }
        self.listen_together_asks_to_sign_in().then_some(SIGN_IN)
    }

    /// Whether a dialog made of buttons takes the keyboard from the text boxes below it.
    pub(in crate::app_ui) fn button_dialog_open(&self) -> bool {
        self.close_prompt_open
            || self.local_folder_modal.is_some()
            || self.artist_picker_modal.is_some()
            || self.whats_new_modal.is_some()
            || self.update_modal.is_some()
            || self.transfer_modal.is_some()
            || self.listen_together_asks_to_sign_in()
    }

    fn listen_together_asks_to_sign_in(&self) -> bool {
        self.listen_together.modal_open && self.listen_together_signed_out()
    }

    /// Typed text while a dialog of buttons is open. Only Space still reaches the player.
    pub(in crate::app_ui) fn dialog_char_input(&mut self, ch: char) -> bool {
        if !self.button_dialog_open() {
            return false;
        }
        let asks = self.close_prompt_open && self.confirm_prompt.is_some();
        let action = match ch {
            '\r' => self.dialog_default_action(),
            ' ' if !asks && !self.search_focused && self.focused_text_field().is_none() => {
                Some(UiAction::TogglePlayPause)
            }
            _ => None,
        };
        if let Some(action) = action {
            self.execute_action(action);
        }
        true
    }

    /// Whether Enter was probably meant for what lay in front before a dialog came up by itself.
    /// Every key typed meanwhile starts the wait again.
    pub(in crate::app_ui) fn popup_swallows_enter(&mut self, ch: char) -> bool {
        let Some(since) = self.dialog_popped_up_at.filter(|_| self.update_modal.is_some()) else {
            self.dialog_popped_up_at = None;
            return false;
        };
        let early = since.elapsed() < POPUP_QUIET;
        self.dialog_popped_up_at = early.then(Instant::now);
        early && matches!(ch, '\r' | ' ')
    }

    /// Draws the bottom row of a dialog and registers its buttons. The one that does `default` is
    /// filled: with `fill`, or without colour where another button removes something.
    pub(in crate::app_ui) fn draw_dialog_buttons(
        &mut self,
        r: &mut D2DRenderer,
        rects: &[RectF],
        buttons: Vec<DialogButton>,
        default: Option<&UiAction>,
        fill: Color,
    ) {
        let default = default.map(action_key);
        let removes = buttons.iter().any(|b| b.destructive);
        for (&rect, button) in rects.iter().zip(buttons) {
            let is_default = button.action.as_ref().map(action_key) == default && default.is_some();
            let (fill, color) = match button.action {
                None => (None, Theme::text_muted()),
                Some(_) if is_default && removes => {
                    let ink = Theme::ink(1.0);
                    (Some(ink), if Theme::is_light() { Color::rgb(255, 255, 255) } else { Color::rgb(0, 0, 0) })
                }
                Some(_) if is_default => (Some(fill), Theme::on_accent(fill)),
                Some(_) if button.destructive => (None, Theme::signal_red()),
                Some(_) => (None, Theme::text_primary()),
            };
            let weight = if is_default || button.destructive { 600 } else { 500 };
            self.draw_modal_rect_button(
                r,
                rect,
                DIALOG_BUTTON_RADIUS,
                fill,
                button.label,
                13.0,
                weight,
                color,
                button.action,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dialog_buttons_never_overlap_or_leave_the_dialog() {
        for widths in [vec![80.0], vec![80.0, 130.0], vec![150.0, 140.0, 120.0], vec![190.0, 160.0, 130.0]] {
            for w in [200.0, 216.0, 330.0, 470.0, 600.0] {
                let rects = layout_dialog_buttons(&widths, 20.0, w, 500.0, 34.0, true);
                assert_eq!(rects.len(), widths.len());
                for (i, a) in rects.iter().enumerate() {
                    assert!(a.x >= 20.0 - 0.01 && a.right() <= 20.0 + w + 0.01, "{widths:?} {w} {a:?}");
                    assert!(a.bottom() <= 500.0);
                    for b in &rects[i + 1..] {
                        let apart = a.right() <= b.x + 0.01
                            || b.right() <= a.x + 0.01
                            || a.bottom() <= b.y
                            || b.bottom() <= a.y;
                        assert!(apart, "{widths:?} {w}: {a:?} {b:?}");
                    }
                }
                let top = rects.iter().map(|r| r.y).fold(500.0, f32::min);
                assert_eq!(dialog_buttons_height(&widths, w, 34.0), 500.0 - top);
            }
        }
        let row = layout_dialog_buttons(&[80.0, 100.0, 130.0], 0.0, 500.0, 40.0, 34.0, true);
        assert_eq!((row[0].x, row[2].right()), (0.0, 500.0));
        assert!(row[1].right() + GAP == row[2].x);
    }

    #[test]
    fn enter_presses_the_default_button_and_nothing_reaches_the_page() {
        let _sandbox = crate::paths::ScopedTestDataDir::temp_unique("dialog_enter");
        let mut ui = AppUi::new(0);
        ui.whats_new_modal = Some(WhatsNewModalState {
            version: "1".into(),
            summary_lines: vec!["a".into()],
            sections: Vec::new(),
            scroll_y: 0.0,
            max_scroll_y: 0.0,
        });
        assert!(ui.on_char_input('l') && !ui.show_lyrics_overlay);
        assert!(ui.whats_new_modal.is_some());
        assert!(ui.on_char_input('\r') && ui.whats_new_modal.is_none());

        ui.settings.close_window_action = CloseWindowAction::Ask;
        ui.request_close_window_from_wm_close();
        assert!(ui.close_prompt_open);
        ui.search_focused = true;
        assert!(ui.on_char_input('x') && ui.search_query.is_empty());
        assert!(ui.on_char_input('\r') && !ui.close_prompt_open, "the dialog has the keyboard");
    }

    #[test]
    fn enter_never_deletes() {
        let ask = ConfirmPrompt {
            title: "",
            subject: String::new(),
            note: "",
            confirm_label: "",
            destructive: true,
            action: ConfirmAction::RecycleDownload(String::new()),
        };
        assert!(matches!(ask.default_action(), UiAction::ClosePromptCancel));
        let _sandbox = crate::paths::ScopedTestDataDir::temp_unique("dialog_delete");
        let mut ui = AppUi::new(0);
        ui.handle_local_playlist_action(LocalPlaylistAction::New(Vec::new()));
        assert!("Mix".chars().all(|c| ui.on_char_input(c)) && ui.on_char_input('\r'));
        let names = AppUi::local_playlist_names();
        assert_eq!((names.len(), ui.local_playlist_dialog.is_none()), (1, true));
        ui.handle_local_playlist_action(LocalPlaylistAction::Delete(names[0].0.clone()));
        assert!(ui.on_char_input('\r') && ui.local_playlist_dialog.is_none());
        assert_eq!(AppUi::local_playlist_names().len(), 1);
    }

    #[test]
    fn an_update_that_comes_up_by_itself_ignores_keys_meant_for_the_page() {
        let _sandbox = crate::paths::ScopedTestDataDir::temp_unique("dialog_popup");
        let mut ui = AppUi::new(0);
        let info = ReleaseUpdateInfo { version: "99.0.0".into(), tag: "v99".into(), ..Default::default() };
        ui.handle_update_check_result(Some(info), None, None, String::new(), true, false);
        assert!(ui.on_char_input('\r') && ui.update_modal.as_ref().is_some_and(|m| !m.downloading));
        ui.dialog_popped_up_at = Instant::now().checked_sub(POPUP_QUIET * 2);
        assert!(ui.on_char_input('\r') && ui.update_modal.as_ref().is_some_and(|m| m.downloading));
    }
}
