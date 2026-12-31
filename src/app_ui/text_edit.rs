//! Single-line text editing shared by the main search box and every other text field.

use super::*;

pub(in crate::app_ui) fn clamp_idx(text: &str, raw: usize) -> usize {
    let mut idx = raw.min(text.len());
    while idx > 0 && !text.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

/// Whether a character belongs to the one before it: accents, emoji variants and joiners.
fn is_joined_on(ch: char) -> bool {
    matches!(ch,
        '\u{0300}'..='\u{036F}' | '\u{0483}'..='\u{0489}' | '\u{1160}'..='\u{11FF}'
        | '\u{1AB0}'..='\u{1AFF}' | '\u{1DC0}'..='\u{1DFF}' | '\u{200C}' | '\u{200D}'
        | '\u{20D0}'..='\u{20FF}' | '\u{3099}' | '\u{309A}' | '\u{FE00}'..='\u{FE0F}'
        | '\u{FE20}'..='\u{FE2F}' | '\u{1F3FB}'..='\u{1F3FF}' | '\u{E0020}'..='\u{E007F}'
        | '\u{E0100}'..='\u{E01EF}')
}

fn is_flag_half(ch: char) -> bool {
    matches!(ch, '\u{1F1E6}'..='\u{1F1FF}')
}

/// End of the character at `cur` as people see it, so an emoji made of several parts counts once.
fn next_char(text: &str, cur: usize) -> usize {
    let c = clamp_idx(text, cur);
    let mut chars = text[c..].char_indices();
    let Some((_, first)) = chars.next() else {
        return text.len();
    };
    let mut half_flag = is_flag_half(first);
    let mut after_joiner = false;
    for (i, ch) in chars {
        let second_half = half_flag && is_flag_half(ch);
        if !(second_half || after_joiner || is_joined_on(ch)) {
            return c + i;
        }
        half_flag &= !second_half;
        after_joiner = ch == '\u{200D}';
    }
    text.len()
}

/// Start of the character that `idx` lies in or at.
fn char_start(text: &str, idx: usize) -> usize {
    let idx = clamp_idx(text, idx);
    let mut at = 0;
    while at < idx {
        let next = next_char(text, at);
        if next > idx {
            break;
        }
        at = next;
    }
    at
}

fn prev_char(text: &str, cur: usize) -> usize {
    let c = clamp_idx(text, cur);
    text[..c].char_indices().next_back().map_or(0, |(i, _)| char_start(text, i))
}

/// What a word is made of. Chinese and Japanese put no spaces between words, so there every run
/// of one script counts as one.
#[derive(Clone, Copy, PartialEq, Eq)]
enum CharKind {
    Space,
    Letters,
    Han,
    Hiragana,
    Katakana,
    Symbols,
}

fn char_kind(ch: char) -> CharKind {
    match ch {
        '\u{3041}'..='\u{309F}' => CharKind::Hiragana,
        '\u{30A0}'..='\u{30FF}' | '\u{31F0}'..='\u{31FF}' | '\u{FF66}'..='\u{FF9F}' => {
            CharKind::Katakana
        }
        '々' | '〇' | '\u{3400}'..='\u{4DBF}' | '\u{4E00}'..='\u{9FFF}'
        | '\u{F900}'..='\u{FAFF}' | '\u{20000}'..='\u{3FFFF}' => CharKind::Han,
        '_' | '\'' | '’' => CharKind::Letters,
        c if c.is_whitespace() => CharKind::Space,
        c if c.is_alphanumeric() => CharKind::Letters,
        _ => CharKind::Symbols,
    }
}

/// Start and kind of every character.
fn chars_with_kind(text: &str) -> Vec<(usize, CharKind)> {
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(ch) = text[at..].chars().next() {
        out.push((at, char_kind(ch)));
        at = next_char(text, at);
    }
    out
}

fn prev_word(text: &str, cur: usize) -> usize {
    let c = clamp_idx(text, cur);
    let chars = chars_with_kind(&text[..c]);
    let mut before = chars.iter().rev().skip_while(|(_, kind)| *kind == CharKind::Space);
    let Some(&(mut start, word)) = before.next() else {
        return 0;
    };
    for &(i, kind) in before {
        if kind != word {
            break;
        }
        start = i;
    }
    start
}

fn next_word(text: &str, cur: usize) -> usize {
    let c = clamp_idx(text, cur);
    let mut after = chars_with_kind(&text[c..]).into_iter();
    let Some((_, first)) = after.next() else {
        return text.len();
    };
    let mut in_word = first != CharKind::Space;
    after
        .find(|(_, kind)| {
            in_word &= *kind == first;
            !in_word && *kind != CharKind::Space
        })
        .map_or(text.len(), |(i, _)| c + i)
}

/// The word that a double click at `idx` chooses.
fn word_at(text: &str, idx: usize) -> (usize, usize) {
    let chars = chars_with_kind(text);
    let Some(at) = chars.iter().rposition(|(i, _)| *i <= idx) else {
        return (0, 0);
    };
    let other = |(_, kind): &(usize, CharKind)| *kind != chars[at].1;
    let from = chars[..at].iter().rposition(other).map_or(0, |p| p + 1);
    let to = chars[at..].iter().position(other).map(|p| chars[at + p].0);
    (chars[from].0, to.unwrap_or(text.len()))
}

/// The char boundary nearest to `x`.
fn nearest_idx(char_xs: &[(usize, f32)], x: f32) -> usize {
    char_xs
        .iter()
        .min_by(|a, b| (a.1 - x).abs().total_cmp(&(b.1 - x).abs()))
        .map_or(0, |&(idx, _)| idx)
}

/// The character that `x` lies on.
fn idx_under(char_xs: &[(usize, f32)], x: f32) -> usize {
    char_xs.iter().rev().find(|&&(_, left)| left <= x).map_or(0, |&(idx, _)| idx)
}

/// How long the second click of a double click may take.
fn double_click_time() -> std::time::Duration {
    let ms = unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime() };
    std::time::Duration::from_millis(u64::from(ms))
}

/// Selecting with the pointer: one click places the caret, two choose a word, three everything.
#[derive(Clone, Debug, Default)]
pub(in crate::app_ui) struct PointerSelect {
    last: Option<(Instant, f32, f32)>,
    clicks: u8,
    /// What the click chose. Dragging on extends the selection by whole words.
    chosen: Option<(usize, usize)>,
}

impl PointerSelect {
    pub fn note_click(&mut self, x: f32, y: f32) {
        let again = self.last.is_some_and(|(at, lx, ly)| {
            at.elapsed() <= double_click_time() && (x - lx).abs() <= 4.0 && (y - ly).abs() <= 4.0
        });
        self.clicks = if again { self.clicks % 3 + 1 } else { 1 };
        self.last = Some((Instant::now(), x, y));
        self.chosen = None;
    }

    /// A press on `text`, `x` to the right of its start; `char_xs` tells where its characters are.
    pub fn press(
        &mut self,
        text: &str,
        (cursor, anchor): (&mut usize, &mut Option<usize>),
        char_xs: &[(usize, f32)],
        x: f32,
        extend: bool,
    ) {
        self.chosen = match self.clicks {
            2 => Some(word_at(text, idx_under(char_xs, x))),
            3 => Some((0, text.len())),
            _ => None,
        };
        if let Some((a, b)) = self.chosen {
            (*anchor, *cursor) = (Some(a), b);
            return;
        }
        let from = anchor.filter(|_| extend).unwrap_or(*cursor);
        *cursor = char_start(text, nearest_idx(char_xs, x));
        *anchor = Some(if extend { from } else { *cursor });
    }

    pub fn drag(
        &self,
        text: &str,
        (cursor, anchor): (&mut usize, &mut Option<usize>),
        char_xs: &[(usize, f32)],
        x: f32,
    ) {
        let Some((a, b)) = self.chosen else {
            anchor.get_or_insert(*cursor);
            *cursor = char_start(text, nearest_idx(char_xs, x));
            return;
        };
        let (c, d) = word_at(text, idx_under(char_xs, x));
        (*anchor, *cursor) = if c < a { (Some(b), c) } else { (Some(a), d.max(b)) };
    }
}

/// What Ctrl+Z and Ctrl+Y go back and forth between.
#[derive(Clone, Debug, Default)]
pub(in crate::app_ui) struct History {
    undo: Vec<(String, usize)>,
    redo: Vec<(String, usize)>,
    /// What the last edit left. Another text since then came from elsewhere, not from typing.
    left: String,
    /// Where typing would go on; all of it is undone in one step.
    typing_at: Option<usize>,
}

impl History {
    const MAX: usize = 64;

    fn note(&mut self, (text, cursor): (String, usize), now: &str, now_cursor: usize) {
        if text != self.left {
            *self = Self::default();
        }
        let typed = now.get(cursor..now_cursor).filter(|_| now.len() > text.len());
        let one_char = typed.is_some_and(|t| t.chars().count() == 1);
        let new_word = typed.is_some_and(|t| t.starts_with(char::is_whitespace));
        if !one_char || new_word || self.typing_at != Some(cursor) {
            self.undo.push((text, cursor));
            if self.undo.len() > Self::MAX {
                self.undo.remove(0);
            }
        }
        self.redo.clear();
        self.left.clear();
        self.left.push_str(now);
        self.typing_at = one_char.then_some(now_cursor);
    }

    fn step(&mut self, edit: &mut TextEdit, back: bool) {
        if *edit.text != self.left {
            return;
        }
        let (from, to) =
            if back { (&mut self.undo, &mut self.redo) } else { (&mut self.redo, &mut self.undo) };
        let Some((text, cursor)) = from.pop() else {
            return;
        };
        to.push((std::mem::replace(edit.text, text), *edit.cursor));
        (*edit.cursor, *edit.anchor) = (cursor, None);
        edit.edited = true;
        self.left.clone_from(edit.text);
        self.typing_at = None;
    }

    /// Runs an edit and remembers what was there before it. Ctrl+Z and Ctrl+Y are edits of their own.
    pub fn track<T>(&mut self, edit: &mut TextEdit, run: impl FnOnce(&mut TextEdit) -> T) -> T {
        let before = (edit.text.clone(), *edit.cursor);
        let out = run(edit);
        if edit.edited {
            self.note(before, edit.text, *edit.cursor);
        }
        out
    }

    /// Whether the key undid or redid something, or would have if there were anything to undo.
    pub fn key_down(&mut self, edit: &mut TextEdit, vk: u16, ctrl: bool, shift: bool) -> bool {
        let back = match vk {
            0x5A /* Z */ if ctrl => !shift,
            0x59 /* Y */ if ctrl => false,
            _ => return false,
        };
        self.step(edit, back);
        true
    }
}

/// Blinking of the caret in the main window. It shows steadily after every change, and stops
/// blinking when nobody types for a while, so an open field does not keep the app awake.
#[derive(Clone, Debug, Default)]
pub(in crate::app_ui) struct CaretBlink {
    /// Where the caret is, and since when.
    at: Option<(u64, Instant)>,
    pub hidden: bool,
    next: Option<Instant>,
}

impl CaretBlink {
    const TIMES: u32 = 10;

    /// `every` is how long it shows and how long it stays away; `None` keeps it steady.
    fn tick(&mut self, place: Option<u64>, now: Instant, every: Option<std::time::Duration>) {
        let (Some(place), Some(every)) = (place, every) else {
            *self = Self::default();
            return;
        };
        let since = match self.at {
            Some((same, since)) if same == place => since,
            _ => self.at.insert((place, now)).1,
        };
        let halves = (now.saturating_duration_since(since).as_millis() / every.as_millis().max(1)) as u32;
        self.hidden = halves < Self::TIMES && halves % 2 == 1;
        self.next = (halves < Self::TIMES).then(|| since + every * (halves + 1));
    }

    pub fn wake_ms(&self) -> Option<u32> {
        let left = self.next?.saturating_duration_since(Instant::now());
        Some(left.as_millis() as u32 + 1)
    }
}

/// Blink time set in Windows. Tests look at pictures, which must not depend on the clock.
fn caret_blink_time() -> Option<std::time::Duration> {
    let ms = unsafe { windows::Win32::UI::WindowsAndMessaging::GetCaretBlinkTime() };
    (!cfg!(test) && ms != 0 && ms != u32::MAX)
        .then(|| std::time::Duration::from_millis(u64::from(ms.max(200))))
}

/// Text that an input method is still working on.
#[derive(Clone, Debug, Default, Hash)]
struct Composing {
    text: String,
    caret: usize,
}

thread_local! {
    /// Only one field at a time has the keyboard, so there is only one of these for all windows.
    static COMPOSING: std::cell::RefCell<Composing> = std::cell::RefCell::default();
}

/// Sets the text being composed and the byte in it that the caret stands before.
pub fn set_composing(text: &str, caret: usize) {
    COMPOSING.with_borrow_mut(|c| {
        c.text.clear();
        c.text.push_str(text);
        c.caret = clamp_idx(text, caret);
    });
}

pub fn is_composing() -> bool {
    COMPOSING.with_borrow(|c| !c.text.is_empty())
}

/// For fields that only ever type at their end.
pub(in crate::app_ui) fn composing_text() -> String {
    COMPOSING.with_borrow(|c| c.text.clone())
}

pub(in crate::app_ui) fn hash_composing(h: &mut impl std::hash::Hasher) {
    COMPOSING.with_borrow(|c| std::hash::Hash::hash(c, h));
}

/// The text of a field together with what is being composed in it.
#[derive(Debug, PartialEq)]
pub(in crate::app_ui) struct Composed {
    pub text: String,
    pub caret: usize,
    /// The part to underline.
    pub mark: (usize, usize),
}

/// What a field shows while something is composed at its caret, in place of its selection.
pub(in crate::app_ui) fn composed(
    text: &str,
    cursor: usize,
    anchor: Option<usize>,
) -> Option<Composed> {
    COMPOSING.with_borrow(|c| {
        let at = clamp_idx(text, cursor);
        let (a, b) = selection(text, cursor, anchor).unwrap_or((at, at));
        (!c.text.is_empty()).then(|| Composed {
            text: [&text[..a], c.text.as_str(), &text[b..]].concat(),
            caret: a + c.caret,
            mark: (a, a + c.text.len()),
        })
    })
}

pub(in crate::app_ui) fn selection(
    text: &str,
    cursor: usize,
    anchor: Option<usize>,
) -> Option<(usize, usize)> {
    let anchor = clamp_idx(text, anchor?);
    let cursor = clamp_idx(text, cursor);
    (anchor != cursor).then(|| (anchor.min(cursor), anchor.max(cursor)))
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(in crate::app_ui) struct KeyOutcome {
    pub handled: bool,
    pub copied: Option<String>,
}

/// Borrowed view of one text field while an edit is applied to it.
pub(in crate::app_ui) struct TextEdit<'a> {
    pub text: &'a mut String,
    pub cursor: &'a mut usize,
    pub anchor: &'a mut Option<usize>,
    pub edited: bool,
}

impl<'a> TextEdit<'a> {
    pub fn new(
        text: &'a mut String,
        cursor: &'a mut usize,
        anchor: &'a mut Option<usize>,
    ) -> Self {
        *cursor = clamp_idx(text, *cursor);
        *anchor = anchor.map(|a| clamp_idx(text, a));
        Self {
            text,
            cursor,
            anchor,
            edited: false,
        }
    }

    pub fn selection(&self) -> Option<(usize, usize)> {
        selection(self.text, *self.cursor, *self.anchor)
    }

    pub fn delete_selection(&mut self) -> bool {
        let range = self.selection();
        *self.anchor = None;
        let Some((a, b)) = range else {
            return false;
        };
        self.remove(a, b);
        true
    }

    fn remove(&mut self, a: usize, b: usize) {
        if a < b {
            self.text.replace_range(a..b, "");
            *self.cursor = a;
            self.edited = true;
        }
    }

    pub fn insert(&mut self, s: &str) {
        if s.is_empty() {
            return;
        }
        self.delete_selection();
        self.text.insert_str(*self.cursor, s);
        *self.cursor += s.len();
        self.edited = true;
    }

    pub fn backspace(&mut self) {
        if !self.delete_selection() {
            self.remove(prev_char(self.text, *self.cursor), *self.cursor);
        }
    }

    fn move_to(&mut self, to: usize, extend: bool) {
        if extend {
            self.anchor.get_or_insert(*self.cursor);
        } else {
            *self.anchor = None;
        }
        *self.cursor = to;
    }

    /// Caret, selection, clipboard and delete keys. `secret` fields never hand out their text.
    pub fn key_down(&mut self, vk: u16, ctrl: bool, shift: bool, secret: bool) -> KeyOutcome {
        const A: u16 = b'A' as u16;
        const C: u16 = b'C' as u16;
        const X: u16 = b'X' as u16;
        const INSERT: u16 = 0x2D;
        const DELETE: u16 = 0x2E;
        let mut copied = None;
        match vk {
            A if ctrl => {
                *self.anchor = Some(0);
                *self.cursor = self.text.len();
            }
            C | X | INSERT if ctrl => {
                if !secret {
                    copied = self.selection().map(|(a, b)| self.text[a..b].to_string());
                    if vk == X && copied.is_some() {
                        self.delete_selection();
                    }
                }
            }
            DELETE if shift && !ctrl && !secret && self.selection().is_some() => {
                copied = self.selection().map(|(a, b)| self.text[a..b].to_string());
                self.delete_selection();
            }
            0x08 /* VK_BACK */ if ctrl => {
                if !self.delete_selection() {
                    self.remove(prev_word(self.text, *self.cursor), *self.cursor);
                }
            }
            0x25 /* VK_LEFT */ => {
                let to = match self.selection() {
                    Some((a, _)) if !shift => a,
                    _ if ctrl => prev_word(self.text, *self.cursor),
                    _ => prev_char(self.text, *self.cursor),
                };
                self.move_to(to, shift);
            }
            0x27 /* VK_RIGHT */ => {
                let to = match self.selection() {
                    Some((_, b)) if !shift => b,
                    _ if ctrl => next_word(self.text, *self.cursor),
                    _ => next_char(self.text, *self.cursor),
                };
                self.move_to(to, shift);
            }
            0x24 /* VK_HOME */ => self.move_to(0, shift),
            0x23 /* VK_END */ => self.move_to(self.text.len(), shift),
            DELETE => {
                if !self.delete_selection() {
                    let to = if ctrl {
                        next_word(self.text, *self.cursor)
                    } else {
                        next_char(self.text, *self.cursor)
                    };
                    self.remove(*self.cursor, to);
                }
            }
            _ => return KeyOutcome::default(),
        }
        KeyOutcome {
            handled: true,
            copied,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::app_ui) enum TextFieldId {
    SettingsSearch,
    LocalFilter,
    DetailFilter,
    Proxy(NetworkProxyTarget),
    Nas(u8),
    CustomSourceUrl,
    Danmaku,
    PlaylistName,
    DanmakuBlocklistInput,
    NetEaseMessage,
    NetEasePlaylistName,
    /// A field on the plugin page.
    Plugin { key: u64, secret: bool },
}

impl TextFieldId {
    fn max_len(self) -> usize {
        match self {
            Self::SettingsSearch | Self::LocalFilter | Self::DetailFilter => 256,
            Self::Proxy(_) => 512,
            Self::Nas(_) | Self::CustomSourceUrl => 1024,
            Self::Danmaku => bilibili_api::BILI_DANMAKU_MAX_CHARS,
            Self::PlaylistName => local_playlists::MAX_NAME_CHARS,
            Self::DanmakuBlocklistInput => 128,
            Self::NetEaseMessage => 280,
            Self::NetEasePlaylistName => 40,
            Self::Plugin { .. } => page_plugins::MAX_FIELD_INPUT_BYTES,
        }
    }

    fn counts_chars(self) -> bool {
        matches!(
            self,
            Self::Danmaku | Self::PlaylistName | Self::NetEaseMessage | Self::NetEasePlaylistName
        )
    }

    /// What counts towards `max_len`: characters where a site or a person counts, else bytes.
    fn len_of(self, text: &str) -> usize {
        if self.counts_chars() {
            text.chars().count()
        } else {
            text.len()
        }
    }

    fn is_secret(self) -> bool {
        matches!(self, Self::Nas(2) | Self::Plugin { secret: true, .. })
    }
}

/// Look of a focused field's text, so the caret lines up with what the field drew before.
#[derive(Clone, Copy)]
pub(in crate::app_ui) struct FieldTextStyle {
    pub size: f32,
    pub weight: u16,
    pub color: Color,
    pub accent: Color,
    pub mono: bool,
}

/// Caret, selection and scroll of the one text field that has focus on a surface.
#[derive(Clone, Debug, Default)]
pub(in crate::app_ui) struct FieldEdit {
    field: Option<TextFieldId>,
    pub cursor: usize,
    pub anchor: Option<usize>,
    scroll_x: f32,
    /// `(byte index, x)` for every char boundary, measured when the field was last drawn.
    char_xs: Vec<(usize, f32)>,
    /// Cache key for `char_xs`: non-secret text (empty for secret), secret char count, style bits.
    char_xs_text: String,
    char_xs_key: (usize, u32, u16, bool, bool),
    text_rect: RectF,
    /// Bottom-left of the caret on this surface; the IME composition window goes here.
    caret_pos: Option<(f32, f32)>,
    pending_click: Option<(f32, f32)>,
    pointer: PointerSelect,
    history: History,
    /// The caret is blinking and out of sight just now.
    pub caret_hidden: bool,
}

impl FieldEdit {
    fn attach(&mut self, id: TextFieldId, text: &str) {
        if self.field != Some(id) {
            *self = Self {
                field: Some(id),
                cursor: text.len(),
                pending_click: self.pending_click,
                pointer: std::mem::take(&mut self.pointer),
                ..Self::default()
            };
        }
    }

    pub fn select_all(&mut self, id: TextFieldId, text: &str) {
        self.attach(id, text);
        self.anchor = Some(0);
        self.cursor = text.len();
        self.pending_click = None;
    }

    /// Remembers where the pointer went down; the caret moves there once the field is measured.
    pub fn note_click(&mut self, x: f32, y: f32) {
        self.pending_click = Some((x, y));
        self.pointer.note_click(x, y);
    }

    /// Puts the caret under the pointer and starts a selection, if `id` was drawn there.
    fn begin_select(&mut self, id: TextFieldId, text: &str, x: f32, y: f32, extend: bool) -> bool {
        if self.field != Some(id) || !self.text_rect.contains(x, y) {
            return false;
        }
        self.pending_click = None;
        self.press(text, x, extend);
        true
    }

    fn press(&mut self, text: &str, x: f32, extend: bool) {
        if self.field.is_some_and(TextFieldId::is_secret) && self.pointer.clicks == 2 {
            // Where the words of a password end is nobody's business.
            self.pointer.clicks = 3;
        }
        let x = x - self.text_rect.x + self.scroll_x;
        self.pointer.press(text, (&mut self.cursor, &mut self.anchor), &self.char_xs, x, extend);
    }

    fn drag_to(&mut self, text: &str, x: f32) {
        let x = x - self.text_rect.x + self.scroll_x;
        self.pointer.drag(text, (&mut self.cursor, &mut self.anchor), &self.char_xs, x);
    }

    fn x_of(&self, idx: usize) -> f32 {
        self.char_xs
            .iter()
            .rev()
            .find(|&&(b, _)| b <= idx)
            .map_or(0.0, |&(_, x)| x)
    }

    pub fn edit<T>(
        &mut self,
        id: TextFieldId,
        text: &mut String,
        run: impl FnOnce(&mut TextEdit) -> T,
    ) -> (T, bool) {
        self.attach(id, text);
        let mut edit = TextEdit::new(text, &mut self.cursor, &mut self.anchor);
        // A password leaves no copies of itself behind.
        let out =
            if id.is_secret() { run(&mut edit) } else { self.history.track(&mut edit, run) };
        (out, edit.edited)
    }

    pub fn type_char(&mut self, id: TextFieldId, text: &mut String, ch: char) -> Option<bool> {
        if ch == '\u{08}' {
            return Some(self.edit(id, text, |e| e.backspace()).1);
        }
        if ch.is_control() {
            return None;
        }
        self.attach(id, text);
        let selected = selection(text, self.cursor, self.anchor)
            .map_or(0, |(a, b)| id.len_of(&text[a..b]));
        if id.len_of(text) - selected >= id.max_len() {
            return None;
        }
        Some(self.edit(id, text, |e| e.insert(ch.encode_utf8(&mut [0; 4]))).1)
    }

    /// Inserts pasted text at the caret, cut to what the field can still hold.
    pub fn paste(&mut self, id: TextFieldId, text: &mut String, pasted: &str) -> bool {
        self.attach(id, text);
        let clean: String = pasted.trim().chars().filter(|c| !c.is_control()).collect();
        let selected = selection(text, self.cursor, self.anchor)
            .map_or(0, |(a, b)| id.len_of(&text[a..b]));
        let room = id.max_len().saturating_sub(id.len_of(text) - selected);
        let fit = if id.counts_chars() {
            clean.char_indices().nth(room).map_or(clean.len(), |(i, _)| i)
        } else {
            clamp_idx(&clean, room)
        };
        self.edit(id, text, |e| e.insert(&clean[..fit])).1
    }

    pub fn key_down(
        &mut self,
        id: TextFieldId,
        text: &mut String,
        vk: u16,
        ctrl: bool,
        shift: bool,
    ) -> (KeyOutcome, bool) {
        self.attach(id, text);
        let mut edit = TextEdit::new(text, &mut self.cursor, &mut self.anchor);
        if self.history.key_down(&mut edit, vk, ctrl, shift) {
            return (KeyOutcome { handled: true, copied: None }, edit.edited);
        }
        self.edit(id, text, |e| e.key_down(vk, ctrl, shift, id.is_secret()))
    }

    /// Draws the text, selection and caret of the focused field inside `rect`.
    pub fn draw(
        &mut self,
        r: &mut D2DRenderer,
        id: TextFieldId,
        text: &str,
        rect: RectF,
        style: FieldTextStyle,
    ) {
        self.attach(id, text);
        self.cursor = clamp_idx(text, self.cursor);
        self.text_rect = rect;
        let composed = composed(text, self.cursor, self.anchor);
        let text = composed.as_ref().map_or(text, |c| c.text.as_str());
        let is_secret = id.is_secret();
        let char_count = if is_secret { text.chars().count() } else { text.len() };
        let shown: std::borrow::Cow<'_, str> = if is_secret {
            std::borrow::Cow::Owned("•".repeat(char_count))
        } else {
            std::borrow::Cow::Borrowed(text)
        };
        let style_key = (
            char_count,
            style.size.to_bits(),
            style.weight,
            style.mono,
            is_secret,
        );
        let cache_hit = !self.char_xs.is_empty()
            && self.char_xs_key == style_key
            && (is_secret || self.char_xs_text == text);
        if !cache_hit {
            self.char_xs =
                r.compute_single_line_char_xs_ex(&shown, style.size, style.weight, style.mono);
            self.char_xs_key = style_key;
            self.char_xs_text.clear();
            if !is_secret {
                self.char_xs_text.push_str(text);
            }
        }
        if is_secret {
            let real = text.char_indices().map(|(i, _)| i).chain([text.len()]);
            for (slot, idx) in self.char_xs.iter_mut().zip(real) {
                slot.0 = idx;
            }
        }
        let total = self.char_xs.last().map_or(0.0, |&(_, x)| x);
        self.scroll_x = self.scroll_x.clamp(0.0, (total - rect.w + 6.0).max(0.0));
        if let Some((x, y)) = self.pending_click.take() {
            if rect.contains(x, y) {
                self.press(text, x, false);
            }
        }
        let caret = self.x_of(composed.as_ref().map_or(self.cursor, |c| c.caret));
        if caret - self.scroll_x > rect.w - 6.0 {
            self.scroll_x = caret - (rect.w - 6.0);
        } else if caret - self.scroll_x < 2.0 {
            self.scroll_x = (caret - 2.0).max(0.0);
        }

        r.push_clip(rect);
        let line_h = (style.size + 4.0).min(rect.h);
        let line_y = rect.y + (rect.h - line_h) * 0.5;
        if let Some(c) = &composed {
            let (xa, xb) = (self.x_of(c.mark.0), self.x_of(c.mark.1));
            let line = RectF::new(rect.x + xa - self.scroll_x, line_y + line_h, xb - xa, 1.2);
            r.fill_rounded_rect(line, 0.6, style.color);
        } else if let Some((a, b)) = selection(text, self.cursor, self.anchor) {
            let (xa, xb) = (self.x_of(a), self.x_of(b));
            r.fill_rounded_rect(
                RectF::new(rect.x + xa - self.scroll_x, line_y - 1.0, (xb - xa).max(2.0), line_h + 2.0),
                4.0,
                style.accent.with_alpha(0.38),
            );
        }
        let text_r = RectF::new(rect.x - self.scroll_x, rect.y, total.max(rect.w) + 12.0, rect.h);
        if style.mono {
            r.draw_mono_text_raw(&shown, text_r, style.size, style.weight, style.color);
        } else {
            r.draw_text_raw(
                &shown,
                text_r,
                style.size,
                style.weight,
                style.color,
                TextAlign::Left,
                true,
                false,
            );
        }
        let caret_x = (rect.x + caret - self.scroll_x).clamp(rect.x, (rect.right() - 1.6).max(rect.x));
        if !self.caret_hidden {
            r.fill_rounded_rect(RectF::new(caret_x, line_y, 1.6, line_h), 0.8, style.accent);
        }
        r.pop_clip();
        self.caret_pos = Some((caret_x, line_y + line_h + 2.0));
    }

    /// Feeds what the caret looks like into a cached layer's key.
    pub fn hash_view(&self, h: &mut impl std::hash::Hasher) {
        use std::hash::Hash;
        self.cursor.hash(h);
        self.anchor.hash(h);
        self.caret_hidden.hash(h);
        hash_composing(h);
        self.pending_click.is_some().hash(h);
    }

    /// Where the field was last drawn.
    pub fn rect(&self, id: TextFieldId) -> Option<RectF> {
        (self.field == Some(id)).then_some(self.text_rect)
    }

    pub fn caret_pos(&self, id: TextFieldId) -> Option<(f32, f32)> {
        self.caret_pos.filter(|_| self.field == Some(id))
    }
}

impl AppUi {
    /// Once per frame, before anything asks whether the picture has changed.
    pub(in crate::app_ui) fn tick_caret(&mut self) {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        let place = if self.search_focused {
            (self.search_query.as_str(), self.search_cursor, self.search_sel_anchor).hash(&mut h);
            Some(())
        } else {
            self.focused_text_field().map(|id| {
                std::mem::discriminant(&id).hash(&mut h);
                (self.field_edit.cursor, self.field_edit.anchor).hash(&mut h);
                self.field_edit.char_xs_text.hash(&mut h);
            })
        };
        hash_composing(&mut h);
        let place = place.filter(|()| self.is_window_focused).map(|()| h.finish());
        let every = caret_blink_time().filter(|_| !self.settings.reduce_motion);
        self.caret_blink.tick(place, Instant::now(), every);
        self.field_edit.caret_hidden = self.caret_blink.hidden;
    }

    /// The text field that keyboard input goes to, apart from the main search box.
    pub(in crate::app_ui) fn focused_text_field(&self) -> Option<TextFieldId> {
        if let Some(dialog) = &self.local_playlist_dialog {
            return (dialog.edits_name() && !self.key_focus.left_field)
                .then_some(TextFieldId::PlaylistName);
        }
        if self.ne_inbox.create_playlist_open {
            return (!self.key_focus.left_field).then_some(TextFieldId::NetEasePlaylistName);
        }
        if self.ne_inbox.open {
            return (self.ne_inbox.active_thread.is_some() && self.ne_inbox.composer_focused)
                .then_some(TextFieldId::NetEaseMessage);
        }
        if self.has_blocking_modal() {
            // The fields that follow lie below the dialog.
            return None;
        }
        if self.language_picker_focused() {
            return None;
        }
        if self.plugins_ui.focused_input.is_some() {
            return self.plugins_ui.focused_text_field();
        }
        if let Some((target, _)) = self.network_proxy_editor.as_ref() {
            return Some(TextFieldId::Proxy(*target));
        }
        if self.custom_source_ui.url_focused {
            return Some(TextFieldId::CustomSourceUrl);
        }
        if self.has_nas_editor_focus() {
            return self.nas_editor.focused_field.map(TextFieldId::Nas);
        }
        if self.filter_field_focused() {
            return Some(TextFieldId::LocalFilter);
        }
        if self.detail_filter_focused() {
            return Some(TextFieldId::DetailFilter);
        }
        if self.bili_video_stage.open
            && self.bili_video_stage.active_popover == Some(BiliVideoPopover::DanmakuSettings)
            && self.bili_video_stage.dm_block_focused
        {
            return Some(TextFieldId::DanmakuBlocklistInput);
        }
        (self.bili_video_stage.open
            && self.bili_video_stage.active_popover.is_none()
            && self.bili_video_stage.danmaku_focused)
            .then_some(TextFieldId::Danmaku)
    }

    /// True while a key press could be meant for a text field, so app shortcuts must stay quiet.
    pub fn text_input_active(&self) -> bool {
        self.search_focused
            || self.token_box_focused
            || self.spotify_token_box_focused
            || self.language_picker_focused()
            || self.plugins_ui.focused_input.is_some()
            || self.local_playlist_dialog.is_some()
            || self.focused_text_field().is_some()
            || (self.show_settings_overlay && self.settings_overlay_text_field_focused())
    }

    pub(in crate::app_ui) fn with_text_field<T>(
        &mut self,
        id: TextFieldId,
        run: impl FnOnce(&mut FieldEdit, &mut String) -> T,
    ) -> Option<T> {
        if id == TextFieldId::LocalFilter {
            // Each library page starts with an empty filter.
            self.page_filter_mut();
        }
        let text = match id {
            TextFieldId::LocalFilter if self.library_page().is_some() => &mut self.lib_filter.query,
            TextFieldId::LocalFilter => &mut self.local_filter_query,
            TextFieldId::Proxy(_) => &mut self.network_proxy_editor.as_mut()?.1,
            TextFieldId::CustomSourceUrl => &mut self.custom_source_ui.url_input,
            TextFieldId::Nas(0) => &mut self.nas_editor.path_or_url,
            TextFieldId::Nas(1) => &mut self.nas_editor.username,
            TextFieldId::Nas(2) => &mut self.nas_editor.password,
            TextFieldId::DetailFilter => &mut self.detail_ui.filter,
            TextFieldId::Danmaku => &mut self.bili_video_stage.danmaku_input,
            TextFieldId::PlaylistName => self.local_playlist_dialog.as_mut()?.name_mut(),
            TextFieldId::DanmakuBlocklistInput => &mut self.bili_video_stage.dm_block_input,
            TextFieldId::NetEaseMessage => &mut self.ne_inbox.composer_text,
            TextFieldId::NetEasePlaylistName => &mut self.ne_inbox.create_playlist_name,
            TextFieldId::Plugin { .. } => self.plugins_ui.focused_text()?,
            TextFieldId::Nas(_) | TextFieldId::SettingsSearch => return None,
        };
        Some(run(&mut self.field_edit, text))
    }

    fn after_text_field_edit(&mut self, id: TextFieldId, edited: bool) {
        if edited && id == TextFieldId::LocalFilter {
            self.page_filter_changed();
        }
        if edited && matches!(id, TextFieldId::Plugin { .. }) {
            self.plugins_ui.bump_rev();
        }
        if edited && id == TextFieldId::DetailFilter {
            self.detail_data_rev = self.detail_data_rev.wrapping_add(1);
            self.reveal_detail_filter();
        }
    }

    pub(in crate::app_ui) fn text_field_char(&mut self, id: TextFieldId, ch: char) -> bool {
        let edited = self
            .with_text_field(id, |edit, text| edit.type_char(id, text, ch))
            .flatten();
        self.after_text_field_edit(id, edited == Some(true));
        edited.is_some()
    }

    pub(in crate::app_ui) fn text_field_paste(&mut self, id: TextFieldId, pasted: &str) {
        let edited = self.with_text_field(id, |edit, text| edit.paste(id, text, pasted));
        self.after_text_field_edit(id, edited == Some(true));
    }

    /// A press on the field with the caret. Returns whether its text lay under the pointer.
    pub(in crate::app_ui) fn press_text_field(&mut self, id: TextFieldId, x: f32, y: f32) -> bool {
        let extend = selection_modifiers().1;
        self.with_text_field(id, |edit, text| edit.begin_select(id, text, x, y, extend))
            == Some(true)
    }

    pub(in crate::app_ui) fn drag_text_field(&mut self, x: f32) {
        if let Some(id) = self.focused_text_field() {
            self.with_text_field(id, |edit, text| edit.drag_to(text, x));
        }
    }

    /// Editing keys for whichever text field has focus. Returns `(handled, text to copy)`.
    pub fn on_text_key_down(
        &mut self,
        vk: u16,
        ctrl: bool,
        shift: bool,
    ) -> (bool, Option<String>) {
        if self.close_prompt_open {
            return (false, None);
        }
        if self.show_settings_overlay
            && !self.settings_window_view
            && self.local_playlist_dialog.is_none()
        {
            return self.settings_overlay_key_down(vk, ctrl, shift);
        }
        let Some(id) = self.focused_text_field() else {
            if self.has_blocking_modal() {
                return (false, None);
            }
            return self.on_search_key_down(vk, ctrl, shift);
        };
        self.note_user_interaction();
        let Some((outcome, edited)) =
            self.with_text_field(id, |edit, text| edit.key_down(id, text, vk, ctrl, shift))
        else {
            return (false, None);
        };
        self.after_text_field_edit(id, edited);
        (outcome.handled, outcome.copied)
    }

    pub(in crate::app_ui) fn draw_focused_text_field(
        &mut self,
        r: &mut D2DRenderer,
        id: TextFieldId,
        rect: RectF,
        style: FieldTextStyle,
    ) {
        self.with_text_field(id, |edit, text| edit.draw(r, id, text, rect, style));
    }

    /// Where the IME should show its composition text, in window coordinates (bottom of the caret).
    pub fn ime_caret_point(&self) -> (f32, f32) {
        if self.show_settings_overlay && !self.settings_window_view {
            if let Some((x, y)) = self
                .settings_overlay_surface
                .as_ref()
                .and_then(|s| s.ime_caret_point())
            {
                let panel = self.settings_overlay_rect;
                return (panel.x + x, panel.y + y);
            }
        } else if let Some(pos) = self
            .focused_text_field()
            .and_then(|id| self.field_edit.caret_pos(id))
        {
            return pos;
        }
        let sr = self.search_box_rect;
        let x = if self.search_caret_screen_x > sr.x + 12.0 {
            self.search_caret_screen_x.min(sr.right() - 12.0)
        } else {
            sr.x + 36.0
        };
        (x, sr.bottom() + 2.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_caret_blinks_while_typing_goes_on_and_then_rests() {
        let every = std::time::Duration::from_millis(500);
        let t0 = Instant::now();
        let at = |ms: u64| t0 + std::time::Duration::from_millis(ms);
        let mut c = CaretBlink::default();
        c.tick(Some(1), t0, Some(every));
        assert!(!c.hidden && c.next == Some(at(500)));
        c.tick(Some(1), at(510), Some(every));
        assert!(c.hidden && c.next == Some(at(1000)));
        c.tick(Some(2), at(520), Some(every));
        assert!(!c.hidden, "typing brings it back at once");
        c.tick(Some(2), at(5_600), Some(every));
        assert!(!c.hidden && c.next.is_none(), "it no longer wakes the app");
        c.tick(Some(2), at(600), None);
        assert!(!c.hidden && c.next.is_none());
    }

    #[test]
    fn words_end_where_the_script_changes() {
        let text = "Lemon 米津玄師が 歌う don't";
        let mut stops = vec![0];
        while *stops.last().unwrap() < text.len() {
            stops.push(next_word(text, *stops.last().unwrap()));
        }
        let words: Vec<&str> = stops.windows(2).map(|w| &text[w[0]..w[1]]).collect();
        assert_eq!(words, ["Lemon ", "米津玄師", "が ", "歌", "う ", "don't"]);
        let mut back = vec![text.len()];
        while *back.last().unwrap() > 0 {
            back.push(prev_word(text, *back.last().unwrap()));
        }
        back.reverse();
        assert_eq!(back, stops);
        let at = text.find('津').unwrap();
        let (a, b) = word_at(text, at);
        assert_eq!(&text[a..b], "米津玄師");
        assert_eq!(word_at("", 0), (0, 0));
    }

    #[test]
    fn composed_text_shows_at_the_caret_in_place_of_the_selection() {
        assert_eq!(composed("ab", 1, None), None);
        set_composing("ni'hao", 2);
        let c = composed("晴天", 3, None).unwrap();
        assert_eq!((c.text.as_str(), c.caret, c.mark), ("晴ni'hao天", 5, (3, 9)));
        let c = composed("晴天", 3, Some(0)).unwrap();
        assert_eq!((c.text.as_str(), c.caret, c.mark), ("ni'hao天", 2, (0, 6)));
        set_composing("", 0);
        assert!(!is_composing());
    }

    #[test]
    fn an_emoji_of_several_parts_is_one_character() {
        for one in ["👨‍👩‍👧", "🇯🇵", "👍🏽", "❤️", "e\u{301}"] {
            let text = format!("a{one}{one}b");
            let mut at = 1;
            for _ in 0..2 {
                at = next_char(&text, at);
            }
            assert_eq!(&text[at..], "b", "{one}");
            assert_eq!(prev_char(&text, at), 1 + one.len(), "{one}");
        }
    }

    #[test]
    fn clicks_choose_a_word_and_then_everything() {
        let text = "one two three";
        let xs: Vec<(usize, f32)> = (0..=text.len()).map(|i| (i, i as f32 * 10.0)).collect();
        let (mut cursor, mut anchor) = (0, None);
        let mut p = PointerSelect::default();
        let mut click = |x: f32, extend: bool, cursor: &mut usize, anchor: &mut Option<usize>| {
            p.note_click(x, 5.0);
            p.press(text, (cursor, anchor), &xs, x, extend);
            p.clone()
        };
        click(52.0, false, &mut cursor, &mut anchor);
        assert_eq!((cursor, anchor), (5, Some(5)));
        let double = click(52.0, false, &mut cursor, &mut anchor);
        assert_eq!((anchor, cursor), (Some(4), 7));
        double.drag(text, (&mut cursor, &mut anchor), &xs, 95.0);
        assert_eq!((anchor, cursor), (Some(4), 13), "dragging goes on by words");
        double.drag(text, (&mut cursor, &mut anchor), &xs, 5.0);
        assert_eq!((anchor, cursor), (Some(7), 0));
        click(52.0, false, &mut cursor, &mut anchor);
        assert_eq!((anchor, cursor), (Some(0), text.len()));
        click(20.0, false, &mut cursor, &mut anchor);
        click(90.0, true, &mut cursor, &mut anchor);
        assert_eq!((anchor, cursor), (Some(2), 9), "Shift extends from the caret");
    }

    #[test]
    fn undo_takes_back_a_word_at_a_time() {
        const Z: u16 = b'Z' as u16;
        const Y: u16 = b'Y' as u16;
        let mut edit = FieldEdit::default();
        let mut text = String::new();
        let id = TextFieldId::LocalFilter;
        for ch in "red moon".chars() {
            edit.edit(id, &mut text, |e| e.insert(ch.encode_utf8(&mut [0; 4])));
        }
        edit.edit(id, &mut text, |e| e.backspace());
        let mut seen = Vec::new();
        for _ in 0..4 {
            edit.key_down(id, &mut text, Z, true, false);
            seen.push(text.clone());
        }
        assert_eq!(seen, ["red moon", "red", "", ""]);
        edit.key_down(id, &mut text, Y, true, false);
        edit.key_down(id, &mut text, Z, true, true);
        assert_eq!(text, "red moon");
        text = "from elsewhere".into();
        edit.key_down(id, &mut text, Z, true, false);
        assert_eq!(text, "from elsewhere");
    }
}
