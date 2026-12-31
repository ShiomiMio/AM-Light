//! Which part of the app a key that went down belongs to.
use super::*;

const VK_RETURN: u16 = 0x0D;
const VK_ESCAPE: u16 = 0x1B;
const VK_SPACE: u16 = 0x20;
const VK_LEFT: u16 = 0x25;
const VK_RIGHT: u16 = 0x27;
const VK_INSERT: u16 = 0x2D;
const VK_F5: u16 = 0x74;
const VK_OEM_COMMA: u16 = 0xBC;
const VK_F: u16 = b'F' as u16;
const VK_M: u16 = b'M' as u16;
const VK_N: u16 = b'N' as u16;
const VK_V: u16 = b'V' as u16;
const LETTERS: std::ops::RangeInclusive<u16> = b'A' as u16..=b'Z' as u16;

/// A key with its modifiers as shortcuts see them, so AltGr counts as none.
#[derive(Clone, Copy, Debug, Default)]
pub struct KeyPress {
    pub vk: u16,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    /// Held down and sent again.
    pub repeat: bool,
}

#[derive(Debug, Default)]
pub struct KeyUse {
    /// The key has done its work; the character that Windows makes of it must not act as well.
    pub used: bool,
    /// Text for the clipboard.
    pub copied: Option<String>,
}

impl From<bool> for KeyUse {
    fn from(used: bool) -> Self {
        Self { used, copied: None }
    }
}

impl AppUi {
    /// `WM_KEYDOWN` of the main window. Enter, Space and text act later, when their character
    /// arrives in `on_char_input`.
    pub fn on_key_press(
        &mut self,
        key: KeyPress,
        clipboard: impl FnOnce() -> Option<String>,
    ) -> KeyUse {
        let KeyPress { vk, ctrl, alt, shift, repeat } = key;
        let ctrl_only = ctrl && !alt && !shift;
        if vk == VK_ESCAPE {
            return self.handle_escape_key().into();
        }
        // In a text field these keys turn the input method on and off.
        if vk == VK_SPACE && ctrl_only && !self.text_input_active() {
            if !repeat {
                self.execute_action(UiAction::TogglePlayPause);
            }
            return true.into();
        }
        if ctrl && !alt && vk == VK_M {
            // The character of Ctrl+M is that of Enter, so no dialog may see it.
            if !repeat && !self.has_blocking_modal() {
                self.execute_action(UiAction::ToggleMinimalMode);
            }
            return true.into();
        }
        if ctrl && !alt && LETTERS.contains(&vk) && self.text_menu_open() {
            // The menu of a text field names these shortcuts, and closes once one of them is used.
            self.execute_action(UiAction::CloseContextMenu);
        }
        if !ctrl && !alt && self.menu_has_keys() {
            // An open menu lets no key through to what lies beneath it.
            return self.on_menu_key_down(vk).into();
        }
        let pastes = (ctrl && !alt && vk == VK_V) || (shift && !ctrl && !alt && vk == VK_INSERT);
        if self.local_playlist_dialog.is_some() && !pastes {
            return self.on_field_or_focus_key(key);
        }
        if crate::is_f11_fullscreen_shortcut(vk, alt, ctrl, shift)
            || crate::is_alt_enter_fullscreen_shortcut(vk, alt, ctrl, shift)
        {
            if !repeat {
                self.toggle_fullscreen_from_shortcut();
            }
            return true.into();
        }
        if crate::is_alt_left_back_shortcut(vk, alt, ctrl, shift) {
            self.trigger_back_navigation();
            return true.into();
        }
        if vk == VK_N && ctrl_only {
            return (!repeat && self.new_playlist_from_shortcut()).into();
        }
        if self.on_bili_video_key_down(vk, ctrl, alt, shift, repeat)
            || self.on_playback_shortcut(vk, ctrl, alt, shift, repeat)
            || self.on_app_shortcut(vk, ctrl, alt, shift, repeat)
        {
            return true.into();
        }
        // Enter belongs to the control with the ring, so only a selected song leaves it to the page.
        let enter_is_taken = vk == VK_RETURN && self.key_focus_visible() && !self.focus_is_on_check_row();
        if !enter_is_taken && self.on_local_music_key(vk, ctrl, alt, shift) {
            return true.into();
        }
        if matches!(vk, VK_LEFT | VK_RIGHT | VK_RETURN)
            && !ctrl
            && !alt
            && !shift
            && self.cover_flow_has_keys()
        {
            return self.on_cover_flow_key(vk).into();
        }
        if vk == VK_F && ctrl_only {
            self.search_from_shortcut();
            return true.into();
        }
        if vk == VK_OEM_COMMA && ctrl && !alt {
            self.settings_from_shortcut();
            return true.into();
        }
        if pastes {
            return clipboard().is_some_and(|text| self.on_paste_text(&text)).into();
        }
        if vk == VK_F5 && !ctrl && !alt && !shift {
            return (!repeat && !self.has_blocking_modal() && self.on_key_down(vk)).into();
        }
        self.on_field_or_focus_key(key)
    }

    fn on_field_or_focus_key(&mut self, key: KeyPress) -> KeyUse {
        let (used, copied) = self.on_text_key_down(key.vk, key.ctrl, key.shift);
        if used {
            return KeyUse { used, copied };
        }
        self.on_focus_key(key.vk, key.ctrl, key.alt, key.shift, key.repeat).into()
    }

    fn text_menu_open(&self) -> bool {
        self.context_menu
            .as_ref()
            .is_some_and(|cm| matches!(cm.target, ContextMenuTarget::TextField { .. }))
    }

    /// Whether what an input method composes would reach a text field.
    pub fn takes_composed_text(&self) -> bool {
        self.text_input_active() && !self.menu_has_keys() && !self.button_dialog_open()
    }

    /// Whether the arrow keys turn the covers: nothing lies on top, and no control has the ring.
    fn cover_flow_has_keys(&self) -> bool {
        self.is_any_cover_flow_active()
            && !self.key_focus_visible()
            && !self.text_input_active()
            && !self.has_blocking_modal()
            && !self.show_settings_overlay
            && !self.show_lyrics_overlay
            && !self.bili_video_stage.open
            && !self.show_queue_popover
            && !self.show_more_popover
            && !self.show_output_device_popover
    }

    /// Asks for the name of a new playlist, where the current source has playlists of its own.
    fn new_playlist_from_shortcut(&mut self) -> bool {
        if self.has_blocking_modal() || self.minimal_mode || self.show_settings_overlay {
            return false;
        }
        let ask = match self.settings.playback_backend {
            PlaybackBackend::Local => {
                UiAction::LocalPlaylist(LocalPlaylistAction::New(Vec::new()))
            }
            PlaybackBackend::NetEase
                if netease_api::has_music_u_cookie(&self.settings.netease_cookie) =>
            {
                UiAction::OpenNetEaseCreatePlaylist
            }
            _ => return false,
        };
        self.close_menus();
        self.search_focused = false;
        self.execute_action(ask);
        true
    }
}
