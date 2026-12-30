use super::*;

#[path = "alpha_index_table.rs"]
mod table;

/// Total number of canonical A–Z + `#` index buckets (`0..=25` = `A..=Z`, `26` = `#`).
pub const ALPHA_BUCKET_COUNT: usize = 27;

/// Display labels for the 27 canonical index buckets.
pub const ALPHA_LABELS: [&str; ALPHA_BUCKET_COUNT] = [
    "A", "B", "C", "D", "E", "F", "G", "H", "I", "J", "K", "L", "M", "N", "O", "P", "Q", "R",
    "S", "T", "U", "V", "W", "X", "Y", "Z", "#",
];

/// Section header height (DIP) for A–Z grouped song lists (`LibSongs`).
pub const ALPHA_SONG_SECTION_HDR_H: f32 = 30.0;
/// Bottom spacing (DIP) after each A–Z grouped song section.
pub const ALPHA_SONG_SECTION_GAP_H: f32 = 10.0;
/// Visual width (DIP) of the right-edge A–Z scrubber strip.
pub const ALPHA_STRIP_VISUAL_W_DIP: f32 = 18.0;
/// Interactive hit width (DIP) flush with the right edge of `content_area`.
pub const ALPHA_STRIP_HIT_W_DIP: f32 = 22.0;
/// Extra right-edge content padding (DIP) reserved on A–Z Library pages so cards/rows never
/// collide with the adjacent scrollbar or the right-edge A–Z scrubber.
pub const ALPHA_CONTENT_EXTRA_RIGHT_PAD_DIP: f32 = 18.0;
/// Minimum vertical pitch (DIP) per uncompressed index row before switching to compact `•` mode.
pub const ALPHA_FULL_ROW_PITCH_DIP: f32 = 15.5;

/// Side length (DIP) of the letter bubble next to the strip while scrubbing.
const BUBBLE_SIZE: f32 = 58.0;
/// Size the bubble grows from and shrinks to.
const BUBBLE_HIDDEN_SCALE: f32 = 0.55;

/// Returns the display label (`"A"`..`"Z"` or `"#"`) for bucket index `0..=26`.
#[inline]
pub fn alpha_bucket_label(bucket: usize) -> &'static str {
    ALPHA_LABELS.get(bucket).copied().unwrap_or("#")
}

/// A single visual row rendered inside the vertical right-edge A–Z index strip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AlphaStripSlot {
    /// Representative bucket index (`0..=26`).
    pub bucket: usize,
    /// When `true`, renders a compact accent dot `•` representing compressed intermediate letters
    /// (matching iPadOS Apple Music when viewport height is tight).
    pub is_dot: bool,
}

/// Runtime state for the clickable & draggable Library A–Z `#` alphabet index scrubber.
#[derive(Clone, Debug)]
pub struct AlphaIndexState {
    /// `true` during the current frame when on Library Artists / Albums (grid) / Songs with items.
    pub visible: bool,
    /// Exact scroll-Y targets (`content_y - start_y`) for each populated bucket `0..=26`.
    pub section_offsets: [Option<f32>; ALPHA_BUCKET_COUNT],
    /// Visual strip rectangle (`A..#`) rendered along the right edge.
    pub strip_rect: RectF,
    /// Generous right-edge hit rectangle for click and drag scrubbing.
    pub hit_rect: RectF,
    /// Currently targeted bucket while scrubbing (retained briefly during pill fade-out).
    pub active_bucket: Option<usize>,
    /// Pointer-aligned Y coordinate (DIP) for the floating Liquid Glass letter pill indicator.
    pub indicator_y: f32,
    /// Smooth opacity (`0.0..=1.0`) for the floating Liquid Glass letter pill indicator.
    pub indicator_alpha: f32,
    /// Size of the letter bubble (`1.0` = full), with a little bounce when it appears.
    bubble_scale: lyrics::Spring1D,
    /// Centre of the letter bubble; follows `indicator_y` without jumping from row to row.
    bubble_y: lyrics::Spring1D,
    /// Currently hovered bucket (for subtle accent emphasis).
    pub hover_bucket: Option<usize>,
}

impl Default for AlphaIndexState {
    fn default() -> Self {
        Self {
            visible: false,
            section_offsets: [None; ALPHA_BUCKET_COUNT],
            strip_rect: RectF::default(),
            hit_rect: RectF::default(),
            active_bucket: None,
            indicator_y: 0.0,
            indicator_alpha: 0.0,
            bubble_scale: lyrics::Spring1D::paced(BUBBLE_HIDDEN_SCALE, pace::MENU_IN),
            bubble_y: lyrics::Spring1D::paced(0.0, pace::FOLLOW),
            hover_bucket: None,
        }
    }
}

impl AlphaIndexState {
    /// Clears transient scrubber visuals on route transitions.
    pub fn reset_for_route(&mut self) {
        self.visible = false;
        self.section_offsets = [None; ALPHA_BUCKET_COUNT];
        self.strip_rect = RectF::default();
        self.hit_rect = RectF::default();
        self.active_bucket = None;
        self.indicator_alpha = 0.0;
        self.hover_bucket = None;
    }

    /// Returns `true` only while the floating letter pill indicator is actively fading in/out.
    /// Settles cleanly to `false` once released and faded (`0%` idle CPU).
    #[inline]
    pub fn is_animating(&self, is_dragging: bool) -> bool {
        if is_dragging {
            (1.0 - self.indicator_alpha).abs() > 0.005 || !self.bubble_at_rest()
        } else {
            self.indicator_alpha > 0.005
        }
    }

    fn bubble_at_rest(&self) -> bool {
        self.bubble_scale.is_settled_norm() && self.bubble_y.is_settled()
    }

    /// Steps the floating Liquid Glass letter pill opacity (`0.0 <-> 1.0`).
    pub fn step(&mut self, dt: f32, is_dragging: bool, reduce_motion: bool) {
        let target = if is_dragging && self.visible && self.active_bucket.is_some() {
            1.0f32
        } else {
            0.0f32
        };
        if reduce_motion || (target > 0.0 && self.indicator_alpha <= 0.0) {
            self.bubble_y.snap(self.indicator_y);
        }
        if reduce_motion {
            self.indicator_alpha = target;
            self.bubble_scale.snap(if target > 0.0 { 1.0 } else { BUBBLE_HIDDEN_SCALE });
            if target <= 0.0 {
                self.active_bucket = None;
            }
            return;
        }
        self.bubble_scale.target = if target > 0.0 { 1.0 } else { BUBBLE_HIDDEN_SCALE };
        self.bubble_y.target = self.indicator_y;
        for spring in [&mut self.bubble_scale, &mut self.bubble_y] {
            spring.step(dt);
        }
        if self.bubble_at_rest() {
            self.bubble_scale.snap(self.bubble_scale.target);
            self.bubble_y.snap(self.bubble_y.target);
        }
        let rate = if target > self.indicator_alpha {
            24.0
        } else {
            14.0
        };
        let k = 1.0 - (-rate * dt).exp();
        self.indicator_alpha += (target - self.indicator_alpha) * k;
        if (target - self.indicator_alpha).abs() < 0.004 {
            self.indicator_alpha = target;
            if target <= 0.0 {
                self.active_bucket = None;
                self.bubble_scale.snap(BUBBLE_HIDDEN_SCALE);
            }
        }
    }
}

/// Returns `true` when `route` displays the right-edge `A–Z #` Library index scrubber.
#[inline]
pub fn route_supports_alpha_index(route: &PageRoute, albums_cover_flow: bool) -> bool {
    match route {
        PageRoute::LibArtists | PageRoute::LibSongs => true,
        PageRoute::LibAlbums => !albums_cover_flow,
        _ => false,
    }
}

#[inline]
fn is_japanese_kana(ch: char) -> bool {
    matches!(ch, '\u{3041}'..='\u{3096}' | '\u{30A1}'..='\u{30FA}' | '\u{FF66}'..='\u{FF9D}')
}

#[inline]
fn ascii_letter_to_bucket(b: u8) -> Option<usize> {
    match b {
        b'A'..=b'Z' => Some((b - b'A') as usize),
        b'a'..=b'z' => Some((b - b'a') as usize),
        _ => None,
    }
}

/// Maps accented Latin characters (`À..ÿ` and common Latin Extended-A) to their base ASCII bucket.
fn latin_extended_bucket(ch: char) -> Option<usize> {
    let base = match ch {
        'À'..='Å' | 'à'..='å' | 'Ā'..='Ą' | 'ā'..='ą' => b'A',
        'Ç' | 'ç' | 'Ć'..='Č' | 'ć'..='č' => b'C',
        'Ď' | 'ď' | 'Đ' | 'đ' | 'Ð' | 'ð' => b'D',
        'È'..='Ë' | 'è'..='ë' | 'Ē'..='Ě' | 'ē'..='ě' => b'E',
        'Ĝ'..='Ģ' | 'ĝ'..='ģ' => b'G',
        'Ĥ'..='Ħ' | 'ĥ'..='ħ' => b'H',
        'Ì'..='Ï' | 'ì'..='ï' | 'Ĩ'..='Į' | 'ĩ'..='į' => b'I',
        'Ĵ' | 'ĵ' => b'J',
        'Ķ' | 'ķ' => b'K',
        'Ĺ'..='Ł' | 'ĺ'..='ł' => b'L',
        'Ñ' | 'ñ' | 'Ń'..='Ň' | 'ń'..='ň' => b'N',
        'Ò'..='Ö' | 'Ø' | 'ò'..='ö' | 'ø' | 'Ō'..='Ő' | 'ō'..='ő' | 'Œ' | 'œ' => b'O',
        'Ŕ'..='Ř' | 'ŕ'..='ř' => b'R',
        'Ś'..='Š' | 'ś'..='š' | 'ß' => b'S',
        'Ţ'..='Ŧ' | 'ţ'..='ŧ' => b'T',
        'Ù'..='Ü' | 'ù'..='ü' | 'Ũ'..='Ű' | 'ũ'..='ű' => b'U',
        'Ŵ' | 'ŵ' => b'W',
        'Ý' | 'Ÿ' | 'ý' | 'ÿ' | 'Ŷ' | 'ŷ' => b'Y',
        'Ź'..='Ž' | 'ź'..='ž' => b'Z',
        'Æ' | 'æ' => b'A',
        _ => return None,
    };
    Some((base - b'A') as usize)
}

/// Maps Hiragana/Katakana (and halfwidth Katakana) to its canonical romaji/gojūon initial bucket
/// (`A / K / S / T / N / H / M / Y / R / W`, plus voiced `G / Z / D / B / P`).
fn japanese_kana_bucket(ch: char) -> Option<usize> {
    let hira = match ch {
        '\u{3041}'..='\u{3096}' => ch,
        '\u{30A1}'..='\u{30F6}' => char::from_u32((ch as u32) - 0x60)?,
        // Halfwidth Katakana -> canonical bucket directly
        '\u{FF67}'..='\u{FF6B}' | '\u{FF71}'..='\u{FF75}' => return Some((b'A' - b'A') as usize),
        '\u{FF76}'..='\u{FF7A}' => return Some((b'K' - b'A') as usize),
        '\u{FF7B}'..='\u{FF7F}' => return Some((b'S' - b'A') as usize),
        '\u{FF80}'..='\u{FF84}' | '\u{FF6F}' => return Some((b'T' - b'A') as usize),
        '\u{FF85}'..='\u{FF89}' | '\u{FF9D}' => return Some((b'N' - b'A') as usize),
        '\u{FF8A}'..='\u{FF8E}' => return Some((b'H' - b'A') as usize),
        '\u{FF8F}'..='\u{FF93}' => return Some((b'M' - b'A') as usize),
        '\u{FF94}'..='\u{FF96}' | '\u{FF6C}'..='\u{FF6E}' => return Some((b'Y' - b'A') as usize),
        '\u{FF97}'..='\u{FF9B}' => return Some((b'R' - b'A') as usize),
        '\u{FF9C}' | '\u{FF66}' => return Some((b'W' - b'A') as usize),
        _ => return None,
    };

    let letter = match hira {
        // あ行 -> A
        'ぁ' | 'あ' | 'ぃ' | 'い' | 'ぅ' | 'う' | 'ぇ' | 'え' | 'ぉ' | 'お' | 'ゔ' => b'A',
        // か行 / が行
        'か' | 'き' | 'く' | 'け' | 'こ' | 'ゕ' | 'ゖ' => b'K',
        'が' | 'ぎ' | 'ぐ' | 'げ' | 'ご' => b'G',
        // さ行 / ざ行
        'さ' | 'し' | 'す' | 'せ' | 'そ' => b'S',
        'ざ' | 'じ' | 'ず' | 'ぜ' | 'ぞ' => b'Z',
        // た行 / だ行
        'た' | 'ち' | 'っ' | 'つ' | 'て' | 'と' => b'T',
        'だ' | 'ぢ' | 'づ' | 'で' | 'ど' => b'D',
        // な行 + ん
        'な' | 'に' | 'ぬ' | 'ね' | 'の' | 'ん' => b'N',
        // は行 / ば行 / ぱ行
        'は' | 'ひ' | 'ふ' | 'へ' | 'ほ' => b'H',
        'ば' | 'び' | 'ぶ' | 'べ' | 'ぼ' => b'B',
        'ぱ' | 'ぴ' | 'ぷ' | 'ぺ' | 'ぽ' => b'P',
        // ま行
        'ま' | 'み' | 'む' | 'め' | 'も' => b'M',
        // や行
        'ゃ' | 'や' | 'ゅ' | 'ゆ' | 'ょ' | 'よ' => b'Y',
        // ら行
        'ら' | 'り' | 'る' | 'れ' | 'ろ' => b'R',
        // わ行
        'ゎ' | 'わ' | 'ゐ' | 'ゑ' | 'を' => b'W',
        _ => return None,
    };
    Some((letter - b'A') as usize)
}

/// Maps Korean Hangul syllables (`U+AC00..=U+D7A3`) and Jamo consonants to their Revised
/// Romanization initial Latin bucket (`G/N/D/R/M/B/S/J/C/K/T/P/H`, or vowel initial for `ㅇ`).
fn korean_hangul_bucket(ch: char) -> Option<usize> {
    let cp = ch as u32;
    if (0xAC00..=0xD7A3).contains(&cp) {
        let s_index = cp - 0xAC00;
        let choseong = s_index / 588;
        let jungseong = (s_index % 588) / 28;
        let letter = match choseong {
            0 | 1 => b'G',   // ㄱ, ㄲ
            2 => b'N',       // ㄴ
            3 | 4 => b'D',   // ㄷ, ㄸ
            5 => b'R',       // ㄹ
            6 => b'M',       // ㅁ
            7 | 8 => b'B',   // ㅂ, ㅃ
            9 | 10 => b'S',  // ㅅ, ㅆ
            11 => match jungseong {
                // ㅇ (silent initial -> vowel initial)
                0 | 1 | 2 | 3 => b'A',                // ㅏ ㅐ ㅑ ㅒ
                4 | 5 | 6 | 7 | 18 | 19 => b'E',      // ㅓ ㅔ ㅕ ㅖ ㅡ ㅢ
                8 | 9 | 10 | 11 | 12 => b'O',         // ㅗ ㅘ ㅙ ㅚ ㅛ
                13 | 14 | 15 | 16 | 17 => b'U',       // ㅜ ㅝ ㅞ ㅟ ㅠ
                20 => b'I',                           // ㅣ
                _ => b'A',
            },
            12 | 13 => b'J', // ㅈ, ㅉ
            14 => b'C',      // ㅊ
            15 => b'K',      // ㅋ
            16 => b'T',      // ㅌ
            17 => b'P',      // ㅍ
            18 => b'H',      // ㅎ
            _ => return None,
        };
        return Some((letter - b'A') as usize);
    }
    let letter = match ch {
        '\u{1100}' | '\u{1101}' | '\u{3131}' | '\u{3132}' => b'G',
        '\u{1102}' | '\u{3134}' => b'N',
        '\u{1103}' | '\u{1104}' | '\u{3137}' | '\u{3138}' => b'D',
        '\u{1105}' | '\u{3139}' => b'R',
        '\u{1106}' | '\u{3141}' => b'M',
        '\u{1107}' | '\u{1108}' | '\u{3142}' | '\u{3143}' => b'B',
        '\u{1109}' | '\u{110A}' | '\u{3145}' | '\u{3146}' => b'S',
        '\u{110B}' | '\u{3147}' => b'A',
        '\u{110C}' | '\u{110D}' | '\u{3148}' | '\u{3149}' => b'J',
        '\u{110E}' | '\u{314A}' => b'C',
        '\u{110F}' | '\u{314B}' => b'K',
        '\u{1110}' | '\u{314C}' => b'T',
        '\u{1111}' | '\u{314D}' => b'P',
        '\u{1112}' | '\u{314E}' => b'H',
        _ => return None,
    };
    Some((letter - b'A') as usize)
}

/// Japanese Kanji initial reading overrides applied ONLY when the label clearly contains Japanese
/// Kana (e.g. `"誰か、海を。"` -> `D` for `だれか`, `"夢の続き"` -> `Y` for `ゆめ`). Pure Chinese
/// titles (without Kana) use the authoritative Unicode Pinyin table directly.
fn japanese_context_kanji_initial(ch: char) -> Option<u8> {
    Some(match ch {
        '誰' => b'D', // だれ (誰か、海を。)
        '桜' | '櫻' | '空' | '白' | '世' | '瞬' | '寂' | '死' | '島' | '外' => b'S',
        '夢' | '夜' | '雪' | '優' | '約' | '弱' | '山' | '勇' => b'Y',
        '恋' | '戀' | '風' | '君' | '黒' | '黑' | '心' | '声' | '聲' | '悲' | '孤' | '川' | '河'
        | '鍵' | '鏡' | '言' | '希' | '記' | '奇' | '北' | '木' | '氷' | '神' | '過' => b'K',
        '愛' | '雨' | '青' | '蒼' | '秋' | '朝' | '暁' | '明' | '新' => b'A',
        '星' | '花' | '光' | '春' | '昼' | '炎' | '火' | '林' | '始' | '走' | '秘' | '日' => {
            b'H'
        }
        '海' | '歌' | '上' | '後' | '美' | '運' | '宇' => b'U',
        '月' | '時' | '天' | '旅' | '扉' | '遠' | '強' | '高' | '魂' | '太' | '東' | '飛' | '年' => {
            b'T'
        }
        '僕' | '秒' => b'B',
        '私' | '忘' | '笑' | '悪' => b'W',
        '今' | '生' | '命' | '家' | '祈' | '偽' => b'I',
        '夏' | '涙' | '淚' | '泣' | '願' | '西' | '中' | '長' => b'N',
        '冬' | '分' => b'F',
        '俺' | '思' | '音' | '終' | '大' | '鬼' => b'O',
        '未' | '真' | '水' | '森' | '街' | '町' | '道' | '窓' | '物' | '魔' | '南' | '前' | '右' => {
            b'M'
        }
        '永' => b'E',
        '絶' | '善' => b'Z',
        '銀' => b'G',
        '地' | '近' | '小' => b'C',
        _ => return None,
    })
}

/// Extracts the canonical `0..=26` (`A..=Z`, `#`) index bucket for any artist, album, or song title.
/// Supports Latin (+ accents + fullwidth), Chinese Pinyin (all 20,992 CJK Unified Ideographs
/// `U+4E00..=U+9FFF`), Japanese Kana & Kana-context Kanji, Korean Hangul, and digits/symbols (`#`).
pub fn alpha_bucket_for_label(raw: &str) -> usize {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return 26;
    }
    let has_kana = trimmed.chars().any(is_japanese_kana);
    let mut first_char: Option<char> = None;
    for ch in trimmed.chars() {
        if ch.is_whitespace()
            || matches!(
                ch,
                '"' | '\'' | '“' | '”' | '‘' | '’' | '「' | '」' | '『' | '』' | '【' | '】'
                    | '《' | '》' | '(' | ')' | '[' | ']' | '（' | '）' | '·' | '•'
            )
        {
            continue;
        }
        first_char = Some(ch);
        break;
    }
    let Some(ch) = first_char else {
        return 26;
    };

    if ch.is_ascii() {
        return ascii_letter_to_bucket(ch as u8).unwrap_or(26);
    }
    // Fullwidth ASCII letters / digits (`Ａ..Ｚ`, `ａ..ｚ`, `０..９`)
    let cp = ch as u32;
    if (0xFF21..=0xFF3A).contains(&cp) {
        return (cp - 0xFF21) as usize;
    }
    if (0xFF41..=0xFF5A).contains(&cp) {
        return (cp - 0xFF41) as usize;
    }
    if (0xFF10..=0xFF19).contains(&cp) {
        return 26;
    }
    if let Some(b) = latin_extended_bucket(ch) {
        return b;
    }
    if let Some(b) = japanese_kana_bucket(ch) {
        return b;
    }
    if let Some(b) = korean_hangul_bucket(ch) {
        return b;
    }
    if (0x4E00..=0x9FFF).contains(&cp) {
        if has_kana {
            if let Some(jp) = japanese_context_kanji_initial(ch) {
                if let Some(b) = ascii_letter_to_bucket(jp) {
                    return b;
                }
            }
        }
        let idx = (cp - 0x4E00) as usize;
        if let Some(&b) = table::HANZI_PINYIN_INITIALS.get(idx) {
            if let Some(bucket) = ascii_letter_to_bucket(b) {
                return bucket;
            }
        }
        return 26;
    }
    26
}

/// Columns, gap, card width, card height and row pitch of a grid of square cards.
#[inline]
pub fn card_grid_metrics(w: f32) -> (usize, f32, f32, f32, f32) {
    let gap = 18.0f32;
    let cols = ((w + gap) / 184.0).floor().clamp(2.0, 7.0) as usize;
    let card_w = (w - gap * ((cols - 1) as f32)) / (cols as f32);
    let card_h = card_w + 48.0;
    (cols, gap, card_w, card_h, card_h + 14.0)
}

/// Builds the vertical display slots for the right-edge A–Z `#` strip given `avail_h` DIPs.
/// - Tall viewport (`avail_h >= 418.5 DIP`): shows all 27 labels `A B C ... Z #`.
/// - Tight viewport (`avail_h < 418.5 DIP`): compresses alternating intermediate letters into `•`
///   bullets while preserving `A`, `Z`, and `#` (matching iPadOS Apple Music Artists view).
pub fn build_alpha_strip_slots(avail_h: f32) -> Vec<AlphaStripSlot> {
    if !avail_h.is_finite() || avail_h <= 1.0 {
        return Vec::new();
    }
    if avail_h >= (ALPHA_BUCKET_COUNT as f32) * ALPHA_FULL_ROW_PITCH_DIP {
        return (0..ALPHA_BUCKET_COUNT)
            .map(|b| AlphaStripSlot {
                bucket: b,
                is_dot: false,
            })
            .collect();
    }

    // Reserve 1 slot for '#' at the bottom; remaining slots hold alternating Letter / `•` across A..=Z.
    // Every shown letter interval adds 2 slots (`•` + next letter), so count = 2*k - 1 letters/dots + 1 ('#').
    let max_total = (avail_h / 15.0).floor().clamp(6.0, 26.0) as usize;
    let az_budget = max_total.saturating_sub(1); // slots for A..=Z
    let letter_count = ((az_budget + 1) / 2).clamp(3, 13);

    // Evenly distribute `letter_count` visible letters spanning exact endpoints `0 ('A') ..= 25 ('Z')`
    let mut shown_letters: Vec<usize> = Vec::with_capacity(letter_count);
    for i in 0..letter_count {
        let b = ((i * 25) + (letter_count - 1) / 2) / (letter_count - 1);
        if shown_letters.last().copied() != Some(b) {
            shown_letters.push(b);
        }
    }
    if shown_letters.first().copied() != Some(0) {
        shown_letters.insert(0, 0);
    }
    if shown_letters.last().copied() != Some(25) {
        shown_letters.push(25);
    }

    let mut slots = Vec::with_capacity(shown_letters.len() * 2);
    for (idx, &letter_b) in shown_letters.iter().enumerate() {
        slots.push(AlphaStripSlot {
            bucket: letter_b,
            is_dot: false,
        });
        if let Some(&next_b) = shown_letters.get(idx + 1) {
            if next_b > letter_b + 1 {
                slots.push(AlphaStripSlot {
                    bucket: (letter_b + next_b) / 2,
                    is_dot: true,
                });
            }
        }
    }
    slots.push(AlphaStripSlot {
        bucket: 26,
        is_dot: false,
    });
    slots
}

/// Computes the visual & hit rectangles for the right-edge A–Z `#` strip inside `content_area`,
/// staying strictly below the floating top bar and above the bottom floating MiniPlayer.
pub fn compute_alpha_strip_rects(content_area: RectF) -> Option<(RectF, RectF)> {
    let top_y = content_area.y + TOP_BAR_GUARD_H + 14.0;
    let bot_y = content_area.bottom() - Theme::MINI_PLAYER_HEIGHT - Theme::MINI_PLAYER_BOTTOM_MARGIN - 14.0;
    let avail_h = bot_y - top_y;
    if avail_h < 100.0 || content_area.w < 160.0 {
        return None;
    }
    let slots = build_alpha_strip_slots(avail_h);
    let desired_h = ((slots.len() as f32) * 16.5).min(avail_h);
    let strip_y = top_y + ((avail_h - desired_h) * 0.5).max(0.0);
    let strip_x = (content_area.right() - ALPHA_STRIP_VISUAL_W_DIP - 4.0).max(content_area.x + 2.0);
    let strip_rect = RectF::new(strip_x, strip_y, ALPHA_STRIP_VISUAL_W_DIP, desired_h);
    let hit_x = (content_area.right() - ALPHA_STRIP_HIT_W_DIP).max(content_area.x);
    let hit_rect = RectF::new(hit_x, strip_y - 6.0, ALPHA_STRIP_HIT_W_DIP, desired_h + 12.0);
    Some((strip_rect, hit_rect))
}

/// The bucket under the pointer: the letter of the row it is on, and between two letters of a
/// compressed strip one of those the dot stands for.
#[inline]
fn alpha_bucket_from_slots(slots: &[AlphaStripSlot], strip_rect: RectF, mouse_y: f32) -> usize {
    if strip_rect.h <= 1.0 || slots.is_empty() {
        return 0;
    }
    let pos = ((mouse_y - strip_rect.y) / strip_rect.h).clamp(0.0, 1.0) * slots.len() as f32;
    let row = (pos as usize).min(slots.len() - 1);
    let slot = slots[row];
    if !slot.is_dot || row == 0 || row + 1 >= slots.len() {
        return slot.bucket;
    }
    let (before, after) = (slots[row - 1].bucket, slots[row + 1].bucket);
    let hidden = after - before - 1;
    before + 1 + (((pos - row as f32) * hidden as f32) as usize).min(hidden.saturating_sub(1))
}

/// `alpha_bucket_from_slots` for the rows a strip of this height has.
#[inline]
pub fn alpha_bucket_from_strip_y(strip_rect: RectF, mouse_y: f32) -> usize {
    let slots = build_alpha_strip_slots(strip_rect.h);
    alpha_bucket_from_slots(&slots, strip_rect, mouse_y)
}

/// Resolves the scroll target for `requested_bucket` against `section_offsets`.
/// If `requested_bucket` is empty, selects the nearest populated bucket (breaking ties toward the
/// preceding bucket, matching iOS/iPadOS `UITableView` section index behavior) and clamps to `0..=max_scroll_y`.
pub fn resolve_alpha_scroll_target(
    offsets: &[Option<f32>; ALPHA_BUCKET_COUNT],
    requested_bucket: usize,
    max_scroll_y: f32,
) -> Option<(usize, f32)> {
    let req = requested_bucket.min(ALPHA_BUCKET_COUNT - 1);
    let clamp_y = |y: f32| y.clamp(0.0, max_scroll_y.max(0.0));
    if let Some(y) = offsets[req] {
        return Some((req, clamp_y(y)));
    }
    for delta in 1..ALPHA_BUCKET_COUNT {
        if let Some(prev) = req.checked_sub(delta) {
            if let Some(y) = offsets[prev] {
                return Some((prev, clamp_y(y)));
            }
        }
        let next = req + delta;
        if next < ALPHA_BUCKET_COUNT {
            if let Some(y) = offsets[next] {
                return Some((next, clamp_y(y)));
            }
        }
    }
    None
}

impl AppUi {
    /// Draws an iPadOS-style crisp section header (`A`, `B`, ..., `#`) with subtle hairline rule.
    pub(in crate::app_ui) fn draw_alpha_section_header(
        r: &mut D2DRenderer,
        x0: f32,
        y: f32,
        w: f32,
        hdr_h: f32,
        bucket: usize,
        win_h: f32,
    ) {
        if y + hdr_h < 0.0 || y > win_h {
            return;
        }
        let lbl = alpha_bucket_label(bucket);
        r.draw_text(
            lbl,
            RectF::new(x0, y + 2.0, 48.0, hdr_h - 6.0),
            16.5,
            700,
            Theme::text_primary(),
            TextAlign::Left,
            true,
            false,
        );
        r.draw_line(
            x0,
            y + hdr_h - 4.0,
            x0 + w,
            y + hdr_h - 4.0,
            Theme::separator(),
            1.0,
        );
    }

    /// Applies an A–Z index click or vertical drag at `mouse_y` along `strip_rect`.
    pub(in crate::app_ui) fn apply_alpha_index_scrub(&mut self, strip_rect: RectF, mouse_y: f32) {
        if !self.alpha_index.visible {
            return;
        }
        let requested = alpha_bucket_from_strip_y(strip_rect, mouse_y);
        self.alpha_index.indicator_y = mouse_y.clamp(strip_rect.y, strip_rect.bottom());
        if let Some((resolved_bucket, target_y)) =
            resolve_alpha_scroll_target(&self.alpha_index.section_offsets, requested, self.max_scroll_y)
        {
            self.alpha_index.active_bucket = Some(resolved_bucket);
            self.scroll_y = target_y;
            self.scroll_target_y = target_y;
            self.scroll_vel_y = 0.0;
            self.page_scrollbar
                .note_scroll_activity(self.settings.reduce_motion);
        } else {
            self.alpha_index.active_bucket = Some(requested);
        }
    }

    /// Draws the right-edge vertical `A B C ... Z #` accent strip + floating Liquid Glass letter
    /// pill indicator when dragging, and registers its click/drag hit region.
    pub(in crate::app_ui) fn draw_alpha_index_overlay(
        &mut self,
        r: &mut D2DRenderer,
        content_area: RectF,
    ) {
        if self.show_lyrics_overlay
            || self.minimal_mode
            || !self.alpha_index.visible
            || !route_supports_alpha_index(&self.route, self.albums_cover_flow)
            || (self.settings.playback_backend == PlaybackBackend::Bilibili
                && self.route == PageRoute::LibAlbums)
        {
            self.alpha_index.strip_rect = RectF::default();
            self.alpha_index.hit_rect = RectF::default();
            self.alpha_index.hover_bucket = None;
            return;
        }

        let Some((strip_rect, hit_rect)) = compute_alpha_strip_rects(content_area) else {
            self.alpha_index.strip_rect = RectF::default();
            self.alpha_index.hit_rect = RectF::default();
            self.alpha_index.hover_bucket = None;
            return;
        };
        self.alpha_index.strip_rect = strip_rect;
        self.alpha_index.hit_rect = hit_rect;

        let slots = build_alpha_strip_slots(strip_rect.h);
        let is_dragging = matches!(self.active_drag, Some(ActiveDrag::AlphaIndexScrub(_)));
        let is_hov = hit_rect.contains(self.mouse_pos.0, self.mouse_pos.1);
        self.alpha_index.hover_bucket = if is_hov && !is_dragging {
            Some(alpha_bucket_from_slots(&slots, strip_rect, self.mouse_pos.1))
        } else {
            None
        };

        // Subtle vertical glass backing capsule only while hovering or dragging the strip
        if is_dragging || is_hov {
            let cap = RectF::new(
                strip_rect.x - 1.0,
                strip_rect.y - 4.0,
                strip_rect.w + 2.0,
                strip_rect.h + 8.0,
            );
            let bg_a = if is_dragging { 0.085 } else { 0.05 };
            r.fill_rounded_rect(cap, cap.w * 0.5, Theme::ink(bg_a));
        }

        let n = slots.len().max(1);
        let slot_h = strip_rect.h / (n as f32);
        let accent = Theme::accent();
        let active_b = self.alpha_index.active_bucket;
        let hov_b = self.alpha_index.hover_bucket;

        for (i, slot) in slots.iter().enumerate() {
            let sy = strip_rect.y + (i as f32) * slot_h;
            let row_rect = RectF::new(strip_rect.x, sy, strip_rect.w, slot_h);
            let populated = self.alpha_index.section_offsets[slot.bucket].is_some();
            let marked = if is_dragging { active_b } else { hov_b };
            let is_active = marked.is_some_and(|b| {
                if slot.is_dot {
                    i > 0 && slots[i - 1].bucket < b && slots.get(i + 1).is_some_and(|s| b < s.bucket)
                } else {
                    b == slot.bucket
                }
            });

            if slot.is_dot {
                let dot_a = if is_active { 1.0 } else { 0.72 };
                r.fill_circle(
                    row_rect.center_x(),
                    row_rect.center_y(),
                    if is_active { 2.3 } else { 1.65 },
                    accent.with_alpha(dot_a),
                );
            } else {
                if is_active {
                    let badge_sz = slot_h.clamp(13.0, 16.0);
                    r.fill_circle(
                        row_rect.center_x(),
                        row_rect.center_y(),
                        badge_sz * 0.5,
                        accent.with_alpha(0.16),
                    );
                }
                let col_a = if is_active {
                    1.0
                } else if populated {
                    0.96
                } else {
                    0.56
                };
                r.draw_text(
                    alpha_bucket_label(slot.bucket),
                    row_rect,
                    10.5,
                    if is_active { 700 } else { 600 },
                    accent.with_alpha(col_a),
                    TextAlign::Center,
                    true,
                    false,
                );
            }
        }

        // Crisp floating Liquid Glass letter pill indicator beside the cursor while dragging / fading out
        let pill_a = self.alpha_index.indicator_alpha.clamp(0.0, 1.0);
        if pill_a > 0.01 {
            if let Some(b) = self.alpha_index.active_bucket {
                // Grows out of the strip: the right edge stays where it is.
                let pill_sz = BUBBLE_SIZE * self.alpha_index.bubble_scale.value.clamp(0.3, 1.2);
                let pill_x = (strip_rect.x - 14.0 - pill_sz).max(content_area.x + 12.0);
                let min_cy = strip_rect.y + BUBBLE_SIZE * 0.5;
                let max_cy = (strip_rect.bottom() - BUBBLE_SIZE * 0.5).max(min_cy);
                let pill_cy = self.alpha_index.bubble_y.value.clamp(min_cy, max_cy);
                let pill_rect = RectF::new(pill_x, pill_cy - pill_sz * 0.5, pill_sz, pill_sz);
                let pill_rad = pill_sz * 0.33;

                let pushed = if pill_a < 0.995 {
                    r.push_opacity_layer(pill_rect.inset(-16.0, -16.0), pill_a)
                } else {
                    false
                };
                r.draw_liquid_glass_floating_button(
                    pill_rect,
                    pill_rad,
                    GlassBtnVariant::Regular,
                    false,
                    false,
                    self.mouse_pos,
                    self.glass_off(),
                );
                if !Theme::is_light() {
                    r.stroke_rounded_rect(pill_rect, pill_rad, accent.with_alpha(0.32), 1.0);
                }
                r.draw_text(
                    alpha_bucket_label(b),
                    pill_rect,
                    29.0,
                    700,
                    accent,
                    TextAlign::Center,
                    true,
                    false,
                );
                if pushed {
                    r.pop_layer();
                }
            }
        }

        self.hit_regions.push(HitRegion {
            rect: hit_rect,
            action: UiAction::ScrubAlphaIndex(strip_rect),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pointer_picks_the_letter_it_is_on() {
        for h in [620.0f32, 430.0, 300.0, 200.0] {
            let strip = RectF::new(0.0, 50.0, 18.0, h);
            let slots = build_alpha_strip_slots(h);
            let row_h = h / slots.len() as f32;
            for (i, slot) in slots.iter().enumerate().filter(|(_, s)| !s.is_dot) {
                for f in [0.05, 0.5, 0.95] {
                    let y = strip.y + (i as f32 + f) * row_h;
                    assert_eq!(alpha_bucket_from_strip_y(strip, y), slot.bucket, "h {h} row {i} at {f}");
                }
            }
            // Dragging down never goes back a letter, and every letter can be reached.
            let mut seen = [false; ALPHA_BUCKET_COUNT];
            let mut last = 0;
            for step in 0..=(h as usize * 4) {
                let b = alpha_bucket_from_strip_y(strip, strip.y + step as f32 * 0.25);
                assert!(b >= last, "h {h}: {b} after {last}");
                last = b;
                seen[b] = true;
            }
            assert!(seen.iter().all(|s| *s), "h {h}: {seen:?}");
        }
    }

    #[test]
    fn letter_bubble_settles_and_leaves_nothing_moving() {
        let mut st = AlphaIndexState { visible: true, ..Default::default() };
        st.active_bucket = Some(4);
        st.indicator_y = 300.0;
        st.step(1.0 / 120.0, true, false);
        assert_eq!(st.bubble_y.value, 300.0, "it appears where the pointer is");
        assert!(st.is_animating(true));
        for _ in 0..240 {
            st.step(1.0 / 120.0, true, false);
        }
        assert!(!st.is_animating(true));
        assert_eq!(st.bubble_scale.value, 1.0);
        st.indicator_y = 420.0;
        st.step(1.0 / 120.0, true, false);
        assert!(st.is_animating(true), "a move while dragging asks for frames");
        for _ in 0..240 {
            st.step(1.0 / 120.0, false, false);
        }
        assert!(!st.is_animating(false));
        assert_eq!((st.active_bucket, st.bubble_scale.value), (None, BUBBLE_HIDDEN_SCALE));
    }
}
