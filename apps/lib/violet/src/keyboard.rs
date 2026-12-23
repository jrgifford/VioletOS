//! The system's keyboard (HANDOFF 5.7; src/components/keyboard.js in the Faceplate
//! reference): four rows on measured proportions, and a touch model in which no touch is
//! lost, a touch is weighed rather than taken at its word, and a letter is written when
//! the finger lifts. Every printable ASCII character can be typed: the reference's two
//! layers and, behind the `#+=` key it draws, the signs they leave out.
use std::cell::OnceCell;
use std::time::{Duration, Instant};

use crate::device::{TOUCH_DOWN, TOUCH_MOVE, TOUCH_UP};
use crate::faceplate::{self as fp, interactions::keyboard as ik, tokens::{device, layout as grid, size, space}, Typography};
use crate::{Canvas, Fonts, Rect, W};
mod emoji_picker;
use emoji_picker::Picker;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Key {
    Char(char),
    /// A character from a Bluetooth keyboard, as typed (its case is its own).
    Typed(char),
    Emoji(&'static str),
    Shift,
    Back,
    /// Delete held on: the word before the caret, and the spaces after it.
    BackWord,
    Space,
    Go,
    Page(Page),
}

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum Page {
    #[default]
    Letters,
    Numbers,
    Symbols,
    Emoji,
}

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum Shift {
    #[default]
    Off,
    /// The next letter is a capital. It lets go after one letter.
    Once,
}

/// A finger that is down.
#[derive(Clone, Copy, Debug)]
struct Held {
    /// The key it will write, or act on; none once it has slid off the top of the tray.
    key: Option<Key>,
    /// Where it came down and where it was last seen, in logical pixels of the tray.
    from: (f32, f32),
    last: (f32, f32),
    /// It has slid: from then on it takes the letter under it, with no weighing.
    aimed: bool,
    /// When delete repeats next.
    repeat: Option<Instant>,
    /// From when a held delete takes whole words.
    words: Option<Instant>,
    /// It has slid off the top of the tray: nothing is written, even if it comes back.
    gone: bool,
}

#[derive(Default)]
pub struct Keyboard {
    address: bool,
    typeface: OnceCell<Typography>,
    action: Option<&'static str>,
    pub page: Page,
    pub shift: Shift,
    /// Take every touch at its word: codes and passwords.
    pub exact: bool,
    held: Option<Held>,
    /// The letter above the finger stays a moment after the finger has lifted.
    shown: Option<(Key, Instant)>,
    /// The key under the finger, for applications that draw a press themselves.
    pub pressed: Option<Key>,
    /// How far the tray is still down, 1 to 0 (0: up, where a new keyboard stands).
    sunk: fp::spring::Glide,
    /// `show` or `hide` has been called: the application moves it.
    shown_once: bool,
    emoji: Picker,
    emoji_disabled: bool,
    /// What rides on the tray's top edge, logical px (`carrying`): the tray travels that much
    /// further, so what stands on it comes up from under the bottom edge with it.
    carry: f32,
    /// When the space just written was written: a second one soon after ends the sentence.
    last_space: Option<Instant>,
    /// Shift is on because a sentence ended, not because it was pressed: delete lets it go.
    auto_shift: bool,
}

// The proportions (the reference's keyboard.js): the gap is a fifth of a key, rows are twice
// the gap apart, so ten columns of key + gap fill the width. Round 18: 8 at each side (half a
// gap before), a letter key 29 wide.
// (8 Dec) Studio's keyboard (faceplate owner-agent-typing, os/looks.css `[data-form="studio"] fp-keyboard`):
// keys 40 high, 8 apart and 8 from the sides, rows 12 apart, corners 12; the tray 224 high
// (9 Dec, the owner: "a 1:1 clone of the iPhone keyboard, only the colours ours; keys connected when
// tapping; more top padding") the iPhone 17's keyboard measured in the iOS 27 simulator and scaled to
// 360 (faceplate os/interactions.js › keyboard): keys 30 x 38.5, 5.4 apart, rows 9.85 apart, 6 at the
// sides, 20 above the keys and 14 under them; shift and delete 41 wide, 12.2 from the letters
// (the numbers are the generated `fp::interactions::keyboard`)
const GAP: f32 = ik::GAP;
const SIDE: f32 = ik::SIDE;
const KEY_W: f32 = (device::HANDSET.width - 2.0 * SIDE - 9.0 * GAP) / 10.0;
const KEY_H: f32 = ik::KEY[1];
const ROW_GAP: f32 = ik::ROW_GAP;
const PAD_TOP: f32 = ik::TOP;
const PAD_BOTTOM: f32 = ik::BOTTOM;
const SIDE_KEY: f32 = ik::SIDE_KEY;
const SIDE_GAP: f32 = ik::SIDE_GAP;
/// The callout joined to its key (the iPhone's balloon): its head `BALLOON` wide and high, flaring out
/// of the key over `NECK`, its corner `BALLOON_R`, the letter `BALLOON_LETTER` px; it keeps `EDGE` from
/// the screen's sides
const BALLOON: (f32, f32) = (ik::balloon::WIDTH, ik::balloon::HEIGHT);
const NECK: f32 = ik::balloon::NECK;
const BALLOON_R: f32 = ik::balloon::CORNER;
const BALLOON_LETTER: f32 = ik::balloon::LETTER;
const EDGE: f32 = ik::balloon::EDGE;
pub const HEIGHT: f32 = PAD_TOP + 4.0 * KEY_H + 3.0 * ROW_GAP + PAD_BOTTOM + device::HANDSET.safe_bottom;
pub const TOP: i32 = ((device::HANDSET.height - HEIGHT) * fp::SCALE) as i32;
/// The tray's two top corners (device px): a key's corner plus the room between the keys and
/// the tray's edge (Faceplate c4a31a6). What is under them is whatever the keyboard is drawn
/// over: a keyboard drawn apart and put in place must have that under its corners first.
pub const TRAY_CORNER: i32 = ((CORNER + PAD_TOP) * fp::SCALE) as i32;
/// A thumb lands a little under what it aims at: a touch is read this much higher than it fell.
const LIFT: f32 = 2.0;
/// A finger that has travelled this far since it came down is aiming again.
const AIM: f32 = 6.0;
/// The letter above the finger stays this long after the finger has lifted.
const LINGER: Duration = Duration::from_millis(40); // (9 Dec: the iPhone's callout is gone ~40 ms after the finger)
const REPEAT_AFTER: Duration = Duration::from_millis(400);
const REPEAT_EVERY: Duration = Duration::from_millis(60);
/// Delete held this long takes whole words (about twenty letters one at a time first), one
/// every `WORD_EVERY`: slower than letters, so the eye can follow each word go.
const WORDS_AFTER: Duration = Duration::from_millis(1600);
const WORD_EVERY: Duration = Duration::from_millis(150);
/// A second space within this of the first ends the sentence (a double tap's usual limit).
const DOUBLE_SPACE: Duration = Duration::from_millis(500);
/// The handset's touch reports one finger. A second thumb that comes down while the first
/// is still there shows as one jump of the point: farther than this in one step is taken as
/// a second finger (two columns of keys; no finger slides that far between two reports).
const SECOND_FINGER: f32 = 2.0 * (KEY_W + GAP);
const WORDS: &str = include_str!("faceplate/keyboard_words.txt");

fn tray_top() -> f32 {
    device::HANDSET.height - HEIGHT
}

/// Every key on a page and its rectangle in logical pixels of the screen.
fn keys(page: Page, address: bool, emoji: bool) -> Vec<(Key, f32, f32, f32, f32)> {
    let letters: [&str; 3] = match page {
        Page::Letters => ["qwertyuiop", "asdfghjkl", "zxcvbnm"],
        Page::Numbers => ["1234567890", "-/:;()&@\"", ".,?!'#+"],
        Page::Symbols => ["[]{}%^*=_\\", "|~<>$`", ".,?!'#+"],
        Page::Emoji => return Vec::new(),
    };
    let width = device::HANDSET.width;
    let row_y = |row: usize| tray_top() + PAD_TOP + row as f32 * (KEY_H + ROW_GAP);
    let mut out = Vec::new();
    for (row, line) in letters.iter().enumerate().take(2) {
        let count = line.chars().count() as f32;
        let mut x = (width - count * KEY_W - (count - 1.0) * GAP) / 2.0;
        for c in line.chars() {
            out.push((Key::Char(c), x, row_y(row), KEY_W, KEY_H));
            x += KEY_W + GAP;
        }
    }
    // shift and delete: what the third row leaves, less twice the gap towards the letters
    let side = SIDE_KEY;
    let left = match page {
        Page::Letters => Key::Shift,
        Page::Numbers => Key::Page(Page::Symbols),
        Page::Symbols => Key::Page(Page::Numbers),
        Page::Emoji => unreachable!(),
    };
    out.push((left, SIDE, row_y(2), side, KEY_H));
    let mut x = SIDE + side + SIDE_GAP;
    for c in letters[2].chars() {
        out.push((Key::Char(c), x, row_y(2), KEY_W, KEY_H));
        x += KEY_W + GAP;
    }
    out.push((Key::Back, width - SIDE - side, row_y(2), side, KEY_H));
    // the bottom row is symmetric: two and a half columns, what is left, two and a half
    let wide = 2.5 * KEY_W + 1.5 * GAP;
    let layer = Key::Page(if page == Page::Letters { Page::Numbers } else { Page::Letters });
    if emoji && !address {
        out.push((layer, SIDE, row_y(3), wide - KEY_W - GAP, KEY_H));
        out.push((Key::Page(Page::Emoji), SIDE + wide - KEY_W, row_y(3), KEY_W, KEY_H));
    } else {
        out.push((layer, SIDE, row_y(3), wide, KEY_H));
    }
    let (space_x, mut space_w) = (SIDE + wide + GAP, width - 2.0 * SIDE - 2.0 * wide - 2.0 * GAP);
    if address {
        // a field for an address has the point and the stroke beside the space bar
        space_w -= 2.0 * (KEY_W + GAP);
        out.push((Key::Char('.'), space_x + space_w + GAP, row_y(3), KEY_W, KEY_H));
        out.push((Key::Char('/'), space_x + space_w + 2.0 * GAP + KEY_W, row_y(3), KEY_W, KEY_H));
    }
    out.push((Key::Space, space_x, row_y(3), space_w, KEY_H));
    out.push((Key::Go, width - SIDE - wide, row_y(3), wide, KEY_H));
    out
}

/// Every key on the page and where it is, in device pixels (for the tests and the Mac host's
/// typed keys).
#[cfg(any(test, all(target_os = "macos", violet_mac_host)))]
fn layout(page: Page, address: bool, emoji: bool) -> Vec<(Key, Rect)> {
    keys(page, address, emoji).into_iter().map(|(key, x, y, w, h)| (key, fp::bounds(x, y, w, h))).collect()
}

fn is_letter(key: Key) -> bool {
    matches!(key, Key::Char(_))
}

/// `nearest()` of the reference: the key the point is in, else the key whose edge is closest.
/// With this no touch on the tray is lost.
fn nearest(keys: &[(Key, f32, f32, f32, f32)], x: f32, y: f32, letters_only: bool) -> Option<Key> {
    let mut best = None;
    let mut top = f32::INFINITY;
    for &(key, kx, ky, w, h) in keys {
        if letters_only && !is_letter(key) {
            continue;
        }
        let dx = (kx - x).max(0.0).max(x - (kx + w));
        let dy = (ky - y).max(0.0).max(y - (ky + h));
        let d = dx * dx + dy * dy;
        if d < top {
            top = d;
            best = Some(key);
        }
    }
    best
}

/// `likely()` of the reference: how likely each letter is to come next after what is
/// written, from the most used words (most used first).
fn likely(context: &str) -> Option<[f32; 26]> {
    let prefix = context.rsplit(|c: char| !c.is_ascii_alphabetic()).next().unwrap_or("").to_ascii_lowercase();
    let mut weights = [0.0f32; 26];
    for (rank, word) in WORDS.split_ascii_whitespace().enumerate() {
        if let Some(next) = word.strip_prefix(prefix.as_str()).and_then(|rest| rest.bytes().next()).filter(u8::is_ascii_lowercase) {
            weights[(next - b'a') as usize] += 1.0 / (rank + 12) as f32;
        }
    }
    let total: f32 = weights.iter().sum();
    (total > 0.0).then(|| weights.map(|w| w / total))
}

/// `meant()` of the reference: among the letter keys, the one that is nearest the touch and
/// likeliest to come next. A touch within the middle 56 % of a key is that key.
fn meant(keys: &[(Key, f32, f32, f32, f32)], x: f32, y: f32, prior: Option<&[f32; 26]>) -> Option<Key> {
    let mut best = None;
    let mut top = 0.0;
    for &(key, kx, ky, w, h) in keys {
        let Key::Char(ch) = key else { continue };
        let (dx, dy) = ((x - (kx + w / 2.0)) / w, (y - (ky + h / 2.0)) / h);
        if dx.abs() < 0.28 && dy.abs() < 0.28 {
            return Some(key);
        }
        let near = (-(dx * dx) / (2.0 * 0.62 * 0.62) - (dy * dy) / (2.0 * 0.58 * 0.58)).exp();
        let p = prior.filter(|_| ch.is_ascii_lowercase()).map_or(0.0, |p| p[ch as usize - 'a' as usize]);
        let score = near * (0.35 + 2.4 * p);
        if score > top {
            top = score;
            best = Some(key);
        }
    }
    best
}

/// A second space after a word ends the sentence: "word " becomes "word. ". Only after a plain
/// word: letters and digits, with the apostrophe and hyphen of "don't" and "well-known", and an
/// opening bracket or quote before it. Not after punctuation, a second space, or a word with
/// `.`, `/`, `:`, `@` or `_` in it (an address, a path, code). False, and the text untouched,
/// where it does not apply.
fn end_sentence(text: &mut String) -> bool {
    let Some(before) = text.strip_suffix(' ') else { return false };
    let word = before.rsplit(char::is_whitespace).next().unwrap_or("");
    let word = word.trim_start_matches(['(', '[', '"', '\'', '“', '‘']);
    let plain = word.chars().all(|c| c.is_alphanumeric() || matches!(c, '\'' | '’' | '-'));
    if !plain || !word.chars().last().is_some_and(char::is_alphanumeric) {
        return false;
    }
    // (the space is one byte, so the point goes on a character boundary)
    text.insert(text.len() - 1, '.');
    true
}

/// Delete held on takes the word before the caret and any spaces after it, and never more: the
/// space before the word stays. False on text that is empty.
fn delete_word(text: &mut String) -> bool {
    if text.is_empty() {
        return false;
    }
    let kept = text.trim_end_matches(char::is_whitespace);
    let start = kept.char_indices().rev().find(|(_, c)| c.is_whitespace()).map_or(0, |(i, c)| i + c.len_utf8());
    text.truncate(start);
    true
}

// The tray rises and falls on the one movement (round 27, `glide`): x(t) = 1 − e^(−t / tau),
// tau 0.085 s up and 0.07 s down; full speed at once, a long soft end, never past its place.
// (Round 18's springs, 0.4 up and 0.32 down from standstill, are gone.)
/// The keys keep their own corner whatever the look says: "round" does not reach the keyboard.
const CORNER: f32 = ik::CORNER; // (9 Dec: the iPhone's, ~9 pt at 402)

/// The room under a screen's deck while the keyboard is `up` (0 to 1): the bottom safe area
/// closes to one small step, so the large key rides on the keyboard's top edge.
pub fn foot(up: f32) -> f32 {
    let safe = device::HANDSET.safe_bottom;
    safe - (safe - space::S8) * up.clamp(0.0, 1.0)
}

/// The height of the large key at the foot of a screen while the keyboard is `up`: a module
/// at rest, a control's height with the keyboard up, and between the two the same movement.
pub fn key_height(module: f32, up: f32) -> f32 {
    module - (module - size::CONTROL_MD) * up.clamp(0.0, 1.0)
}

impl Keyboard {
    /// Bring the tray up from the bottom edge. An application that never calls `show` or
    /// `hide` has its keyboard standing, as before.
    pub fn show(&mut self) {
        if !self.sunk.moving() && self.sunk.value == 0.0 && self.sunk.target == 0.0 && !self.shown_once {
            self.sunk.set(1.0);
        }
        self.shown_once = true;
        self.glide(0.0);
    }

    /// Let it fall back under the edge.
    pub fn hide(&mut self) {
        self.shown_once = true;
        if self.page == Page::Emoji { self.page = Page::Letters; self.emoji.cancel_touch(); }
        self.glide(1.0);
    }

    /// Up (0) opens, down (1) closes; asked again for where it is already going, it goes on.
    fn glide(&mut self, to: f32) {
        if self.sunk.target != to || (!self.sunk.moving() && self.sunk.value != to) {
            self.sunk.to(to, to == 0.0, 0.0, crate::frame::time());
        }
    }

    /// (9 Dec) A part `px` high (logical) rides on the tray's top edge, as Settings › Wi-Fi's
    /// password card does 12 over the keys: the tray rises from that much further under the
    /// bottom edge and falls as far, on its own movement (the glide, 0.35 s up and 0.32 down),
    /// so the part comes and goes with it and never stands on the screen before the tray comes
    /// (iOS: the card and the keyboard rise together). `up` is the share of that way.
    pub fn carrying(mut self, px: f32) -> Self {
        self.carry = px.max(0.0);
        self
    }

    /// Where the tray's top edge is drawn now, logical px from the top of the screen, on whole
    /// device pixels as it is drawn: `TOP` when it is up, lower while it rises or falls.
    pub fn top(&self) -> f32 {
        TOP as f32 / fp::SCALE + fp::snap(self.drop())
    }

    /// Stand up at once, with no movement.
    pub fn stand(&mut self) {
        self.shown_once = true;
        self.sunk.set(0.0);
    }

    /// How far it is up, 0 to 1 (`--kbp` in the reference).
    pub fn up(&self) -> f32 {
        (1.0 - self.sunk.value).clamp(0.0, 1.0)
    }

    /// Whether any of it is in view.
    pub fn in_view(&self) -> bool {
        self.sunk.value < 0.999
    }

    pub fn moving(&self) -> bool {
        self.sunk.moving()
    }

    /// One frame of its rise or fall.
    pub fn advance(&mut self, now: Instant) {
        self.sunk.advance(now);
    }

    /// How far it is drawn below its place, in logical pixels.
    fn drop(&self) -> f32 {
        self.sunk.value.max(0.0) * (HEIGHT + self.carry)
    }

    pub fn address() -> Self {
        Self { address: true, action: Some("go"), exact: true, ..Self::default() }
    }

    pub fn with_action(label: &'static str) -> Self {
        Self { action: Some(label), ..Self::default() }
    }

    /// Keep the original keyboard layout for fields which only accept ordinary text.
    pub fn without_emoji(mut self) -> Self { self.emoji_disabled = true; self }

    fn emoji_allowed(&self) -> bool { !self.exact && !self.address && !self.emoji_disabled && crate::emoji::available() }

    /// Exact targets: the key under a point, with no weighing (device pixels).
    pub fn key_at(&self, x: i32, y: i32) -> Option<Key> {
        if y < TOP {
            return None;
        }
        nearest(&keys(self.page, self.address, self.emoji_allowed()), x as f32 / fp::SCALE, y as f32 / fp::SCALE, false)
    }

    /// The key a touch at a point means, given the text before the caret (device pixels).
    pub fn key_for_text(&self, x: i32, y: i32, context: &str) -> Option<Key> {
        if y < TOP {
            return None;
        }
        self.read(x as f32 / fp::SCALE, y as f32 / fp::SCALE, context)
    }

    /// Which key a touch that fell at (x, y) meant: steps 1 to 5 of HANDOFF 5.7.
    fn read(&self, x: f32, y: f32, context: &str) -> Option<Key> {
        let all = keys(self.page, self.address, self.emoji_allowed());
        let y = if self.exact { y } else { y - LIFT };
        let hit = nearest(&all, x, y, false)?;
        if is_letter(hit) && self.page == Page::Letters && !self.exact {
            return meant(&all, x, y, likely(context).as_ref()).or(Some(hit));
        }
        Some(hit)
    }

    /// A touch on the keyboard. Hand it every touch that begins on the tray (device pixels)
    /// and the text before the caret; it returns the keys to apply with `press`, in order: a
    /// letter when the finger lifts (or when a second finger comes down), space, delete and
    /// the action key at once. Shift and the layer key are handled here and not returned.
    pub fn touch(&mut self, kind: u16, x: i32, y: i32, context: &str) -> Vec<Key> {
        // (read against the keys where they are drawn: while the tray rises they are lower)
        let (x, y) = (x as f32 / fp::SCALE, y as f32 / fp::SCALE - self.drop());
        if self.page == Page::Emoji {
            if !self.emoji_allowed() { self.page = Page::Letters; }
            else {
                return match self.emoji.touch(kind, x, y) {
                    Some(Key::Page(page)) => { self.page = page; Vec::new() }
                    Some(key) => vec![key],
                    None => Vec::new(),
                };
            }
        }
        let mut out = Vec::new();
        let now = Instant::now();
        match kind {
            TOUCH_DOWN => self.down(x, y, context, now, &mut out),
            TOUCH_MOVE => {
                let Some(held) = self.held else { return out };
                // (only a touch that lands on the tray is a second thumb: one that jumps above it
                // is the same finger sliding away, and types nothing)
                if (x - held.last.0).hypot(y - held.last.1) > SECOND_FINGER && y >= tray_top() {
                    // a second thumb: the letter under the first is written at once
                    self.down(x, y, context, now, &mut out);
                    return out;
                }
                let mut held = Held { last: (x, y), ..held };
                if held.key.is_none_or(is_letter) && (held.aimed || (x - held.from.0).hypot(y - held.from.1) >= AIM) {
                    held.aimed = true;
                    held.gone |= y - tray_top() < -HEIGHT * 0.2;
                    let was = held.key;
                    held.key = if held.gone {
                        None // off the top: nothing will be written, even if it comes back
                    } else {
                        nearest(&keys(self.page, self.address, self.emoji_allowed()), x, y, true)
                    };
                    // the finger has slid onto another letter: it is felt, as a key is
                    if held.key.is_some() && held.key != was {
                        fp::feel::haptic("tick");
                    }
                }
                self.held = Some(held);
                self.pressed = held.key;
                if let Some(key) = held.key.filter(|k| is_letter(*k)) {
                    self.shown = Some((key, now + Duration::from_secs(3600)));
                } else if held.aimed {
                    self.shown = None;
                }
            }
            TOUCH_UP => {
                if let Some(held) = self.held.take() {
                    if let Some(key) = held.key.filter(|k| is_letter(*k)) {
                        out.push(key);
                        self.shown = Some((key, now + LINGER));
                    }
                }
                self.pressed = None;
            }
            _ => {}
        }
        out
    }

    /// An emoji page owns its gestures while it is open, including search and paging.
    pub fn emoji_open(&self) -> bool { self.page == Page::Emoji && self.emoji_allowed() }

    pub fn cancel_emoji_touch(&mut self) { self.emoji.cancel_touch(); }

    /// Route hardware keys to the picker's private search before applying an app action.
    pub fn emoji_search_input(&mut self, key: Key) -> bool {
        self.emoji_open() && self.emoji.search_key(key)
    }

    fn down(&mut self, x: f32, y: f32, context: &str, now: Instant, out: &mut Vec<Key>) {
        // the letter still under a finger is written first, so fast typing never drops or swaps
        if let Some(key) = self.held.take().and_then(|h| h.key).filter(|k| is_letter(*k)) {
            out.push(key);
        }
        // (what has just been written counts for the weighing of this touch)
        let written: String = out.iter().filter_map(|k| if let Key::Char(c) = k { Some(*c) } else { None }).collect();
        let Some(key) = self.read(x, y, &format!("{context}{written}")) else { return };
        // every key is felt as it goes down (keyboard.js: one tick on pointerdown)
        fp::feel::haptic("tick");
        let mut held = Held { key: Some(key), from: (x, y), last: (x, y), aimed: false, repeat: None, words: None, gone: false };
        self.pressed = Some(key);
        self.shown = None;
        match key {
            Key::Shift => {
                self.shift = if self.shift == Shift::Off { Shift::Once } else { Shift::Off };
                self.auto_shift = false;
            }
            Key::Page(Page::Emoji) => {
                self.page = Page::Emoji;
                self.emoji.open();
                self.pressed = None;
                return;
            }
            Key::Page(page) => self.page = page,
            Key::Char(_) => self.shown = Some((key, now + Duration::from_secs(3600))),
            Key::Back => {
                out.push(key);
                held.repeat = Some(now + REPEAT_AFTER);
                held.words = Some(now + WORDS_AFTER);
            }
            _ => out.push(key),
        }
        self.held = Some(held);
    }

    /// Call while the keyboard is up: delete repeats while it is held, and the letter above
    /// the finger goes when its moment is over. Returns keys to apply, and whether the
    /// keyboard needs to be drawn again.
    pub fn tick(&mut self) -> (Vec<Key>, bool) {
        self.tick_at(Instant::now())
    }

    /// `tick` as at `now`: an application's tests drive a held key with it, with no sleep.
    pub fn tick_at(&mut self, now: Instant) -> (Vec<Key>, bool) {
        if self.emoji_open() { return self.emoji.tick_at(now); }
        let mut out = Vec::new();
        let mut redraw = false;
        if let Some(held) = self.held.as_mut() {
            // letters at first, then whole words: each repeat is one or the other, by when it falls
            while let Some(at) = held.repeat.filter(|at| *at <= now) {
                let words = held.words.is_some_and(|from| at >= from);
                out.push(if words { Key::BackWord } else { Key::Back });
                held.repeat = Some(at + if words { WORD_EVERY } else { REPEAT_EVERY });
            }
        }
        if self.held.is_none() && self.shown.is_some_and(|(_, until)| until <= now) {
            self.shown = None;
            redraw = true;
        }
        (out, redraw)
    }

    /// The finger was taken away with no lift (Home's gesture, the screen lost the front): the
    /// key under it is let go and writes nothing, and a held delete stops.
    pub fn cancel(&mut self) {
        self.emoji.cancel_touch();
        self.held = None;
        self.pressed = None;
        self.shown = None;
    }

    /// When `tick` next has something to do, if it has.
    pub fn next_tick(&self) -> Option<Instant> {
        if self.emoji_open() { return self.emoji.next_tick(); }
        let repeat = self.held.and_then(|h| h.repeat);
        let linger = self.shown.filter(|_| self.held.is_none()).map(|(_, until)| until);
        [repeat, linger].into_iter().flatten().min()
    }

    /// Apply a key to the text. Returns false for a key that changed nothing.
    pub fn press(&mut self, key: Key, text: &mut String, max: usize) -> bool {
        self.press_at(key, text, max, Instant::now())
    }

    fn press_at(&mut self, key: Key, text: &mut String, max: usize, now: Instant) -> bool {
        if self.emoji_search_input(key) {
            return true;
        }
        // (only a space right after a space ends a sentence)
        let last_space = if key == Key::Space { self.last_space.take() } else { None };
        if !matches!(key, Key::Shift | Key::Page(_)) {
            self.last_space = None;
        }
        // a capital the keyboard chose goes with the full stop that brought it
        if matches!(key, Key::Back | Key::BackWord) && std::mem::take(&mut self.auto_shift) {
            self.shift = Shift::Off;
        }
        match key {
            Key::Char(c) => {
                if text.len() + c.len_utf8() > max {
                    return false;
                }
                let upper = self.page == Page::Letters && self.shift != Shift::Off;
                text.push(if upper { c.to_ascii_uppercase() } else { c });
                self.shift = Shift::Off;
                self.auto_shift = false;
            }
            Key::Space => {
                if text.len() >= max {
                    return false;
                }
                // (codes, passwords and addresses are taken as typed)
                let sentences = !self.exact && !self.address;
                if sentences && last_space.is_some_and(|at| now.saturating_duration_since(at) <= DOUBLE_SPACE) && end_sentence(text) {
                    self.shift = Shift::Once;
                    self.auto_shift = true;
                } else {
                    text.push(' ');
                    self.last_space = Some(now);
                }
            }
            Key::Typed(c) => {
                if text.len() + c.len_utf8() > max {
                    return false;
                }
                text.push(c);
                // the sentence has begun on the hardware keyboard, in its own case: the capital
                // the full stop asked for is no longer owed to the next tap
                if c.is_alphanumeric() && std::mem::take(&mut self.auto_shift) {
                    self.shift = Shift::Off;
                }
            }
            Key::Emoji(value) => {
                if !self.emoji_allowed() || text.len() + value.len() > max ||
                    crate::emoji::prefix(value).is_none_or(|(size, _)| size != value.len()) { return false; }
                text.push_str(value);
                self.emoji.remember(value);
            }
            Key::Back => return if self.emoji_allowed() { crate::emoji::pop(text) } else { text.pop().is_some() },
            Key::BackWord => return delete_word(text),
            Key::Go => return false,
            Key::Shift => {
                self.shift = if self.shift == Shift::Off { Shift::Once } else { Shift::Off };
                self.auto_shift = false;
            }
            Key::Page(Page::Emoji) => {
                if !self.emoji_allowed() { return false; }
                self.page = Page::Emoji;
                self.emoji.open();
            }
            Key::Page(p) => self.page = p,
        }
        true
    }

    pub fn draw(&self, c: &mut Canvas, _fonts: &Fonts) { self.draw_with_appearance(c, false, false); }
    /// (9 Dec) Home's search, in Studio: the keyboard on its grey tray (#C8C8C8, keys #F0F0F0), as the
    /// design draws it there (owner-keyboard); everywhere else the light tray (owner-rename, the agent).
    pub fn draw_grey(&self, c: &mut Canvas, _fonts: &Fonts) { self.draw_with_appearance(c, false, true); }
    /// Under the agent's screen the keyboard takes the agent's appearance.
    pub fn draw_dark(&self, c: &mut Canvas, _fonts: &Fonts) { self.draw_with_appearance(c, true, false); }
    fn draw_with_appearance(&self, c: &mut Canvas, opposite: bool, grey: bool) {
        // The keyboard is a part: every tone of it is the boxes' dress (`ctx()` in the
        // reference), the tray their recess. (Its tray was the ground's recess, which under a
        // chosen dark dress is the tone of the letter keys: the keys vanished into it.) Under the
        // agent's screen all of it is the agent's dress.
        let look = fp::look();
        // (8 Dec) in Studio the keyboard is the same light tray everywhere, under the agent's black
        // screen too (faceplate owner-agent-typing): #E8E8E8, white letters, flat function keys,
        // the key that sends near black
        // (9 Dec, the owner: "some screens have the updated keyboard, other search bars don't") the
        // phone's keyboard is the iPhone's in every app, whatever look an app has read
        let studio = look.settings.studio() || crate::faceplate::look::on_phone();
        // (9 Dec) under the agent's black screen the light tray (#E8E8E8, white keys); on a white page the
        // grey one (#C8C8C8, keys in the tiles' #F0F0F0, function keys #D4D4D4): both as the design draws them
        // (owner-agent-typing, owner-keyboard)
        let _ = grey; // (the grey tray and the light one are the same in Studio)
        // (the dark keyboard: asked for, `draw_dark`, under the agent's screen)
        let asked_dark = opposite;
        let opposite = opposite && !studio;
        let (ground, boxes) = if opposite { (&look.opposite_part, &look.opposite_part) } else { (&look.boxes, &look.boxes) };
        #[cfg(all(target_os = "macos", violet_mac_host))]
        mac_synth::record_draw(self.page, self.address, self.shift, self.emoji_allowed());
        let fonts = self.typeface.get_or_init(Typography::load);
        // on its way up or down on whole device pixels, its letters moved with their keys pixel
        // for pixel (diag-look: they stepped a logical pixel at a time against them)
        let drop = fp::snap(self.drop());
        let shift = c.shift_by(fp::px(drop));
        // the tray, its two top corners round (Faceplate c4a31a6, the owner: "rounded corners at
        // the top edge instead of just a straight hard edge"): a key's corner plus the room
        // between the keys and the tray's edge, so the tray's corner and the first key's corner
        // are concentric
        let top = TOP + (drop * fp::SCALE) as i32;
        let r = TRAY_CORNER;
        // (9 Dec, night, the owner: "on the agent screen the keyboard should have a darker tone, because the
        // agent is dark"; faceplate a9811ff) under the agent's screen, the iPhone's dark keyboard
        let dark = studio && asked_dark;
        let tray = if dark { DARK.tray } else if studio { 0xFFE8E8E8 } else { ground.recess }; // (as the design renders it: owner-wifi-password's tray rgb 232)
        c.round_rect(Rect::new(0, top, W as i32, top + 2 * r), r as f32, tray);
        c.fill(Rect::new(0, top + r, W as i32, c.bounds().y1), tray);
        if self.emoji_open() {
            let (ink, field, pressed, muted) = if dark { (0xffffffff, DARK.key, DARK.pressed, 0xffb8b8b8) }
                else if studio { (0xff0f0f0f, 0xffffffff, 0xffd4d4d4, 0xff656565) }
                else { (boxes.ink_1, boxes.key, boxes.key_pressed, boxes.ink_2) };
            self.emoji.draw(c, fonts, drop, ink, field, pressed, muted);
            c.set_shift_y(shift);
            return;
        }
        let upper = self.page == Page::Letters && self.shift != Shift::Off;
        let page = if self.page == Page::Emoji { Page::Letters } else { self.page };
        let all = keys(page, self.address, self.emoji_allowed());
        for &(key, x, y, w, h) in &all {
            let y = y + drop;
            let down = self.pressed == Some(key);
            // (9 Dec) in Studio shift stays a white key when on, its arrow filled (the iPhone's)
            let strong = key == Key::Go || (key == Key::Shift && self.shift != Shift::Off && !studio);
            let function = !matches!(key, Key::Char(_) | Key::Space);
            let bg = if studio {
                // (9 Dec) the iPhone's: every key white on the grey tray, pressed #D4D4D4, the one black key
                match (strong, down, dark) {
                    (true, true, true) => 0xFFD4D4D4,
                    (true, false, true) => 0xFFFFFFFF,
                    (false, true, true) => DARK.pressed,
                    (false, false, true) if function => DARK.function,
                    (false, false, true) => DARK.key,
                    (true, true, _) => 0xFF424242,
                    (true, false, _) => 0xFF1C1C1C, // (the design's black key renders rgb 28)
                    (false, true, _) => 0xFFD4D4D4,
                    (false, false, _) => 0xFFFFFFFF,
                }
            } else {
                match (strong, function, down) {
                    (true, _, true) => ground.strong_pressed,
                    (true, _, _) => ground.strong,
                    // shift, delete and the layer key have their own tone (Round 22, key-quiet),
                    // `level` pressed
                    (_, true, true) => boxes.level,
                    (_, _, true) => boxes.key_pressed,
                    (_, true, _) => boxes.key_quiet,
                    _ => boxes.key,
                }
            };
            let ink = if dark { if strong { 0xFF000000 } else { 0xFFFFFFFF } } else if studio { if strong { 0xFFFFFFFF } else { 0xFF0F0F0F } } else if strong { ground.on_strong } else if function && down { boxes.on_level } else { boxes.ink_1 };
            // a pressed key is drawn a little smaller and is still the same target
            let k = if down && !studio { 0.94 } else { 1.0 }; // (Studio: no shrink, the callout says it)
            c.round_rect(fp::bounds(x + w * (1.0 - k) / 2.0, y + h * (1.0 - k) / 2.0, w * k, h * k), CORNER * fp::SCALE, bg);
            let (mx, my) = (x + w / 2.0, y + h / 2.0);
            if studio && matches!(key, Key::Shift | Key::Back) {
                if key == Key::Shift { shift_glyph(c, mx, my, self.shift != Shift::Off, ink); } else { delete_glyph(c, mx, my, ink); }
                continue;
            }
            let symbol = match key { Key::Shift => Some("arrow-up"), Key::Back => Some("arrow-left"), _ => None };
            if let Some(name) = symbol {
                fp::icon(c, name, mx - size::ICON_SM / 2.0, my - size::ICON_SM / 2.0, size::ICON_SM, ink);
                continue;
            }
            // (a letter is written into a small buffer: the keyboard is drawn at every frame it
            // rises or falls, and a string a key was thirty allocations a frame, perf-12)
            let mut one = [0u8; 4];
            let go;
            let label: &str = match key {
                Key::Char(ch) if upper => ch.to_ascii_uppercase().encode_utf8(&mut one),
                Key::Char(ch) => ch.encode_utf8(&mut one),
                Key::Page(Page::Letters) => "abc",
                Key::Page(Page::Numbers) => "123",
                Key::Page(Page::Symbols) => "#+=",
                Key::Page(Page::Emoji) => "😊",
                Key::Go => {
                    go = self.action.unwrap_or("return").to_ascii_lowercase();
                    &go
                }
                _ => continue,
            };
            // a letter stands in the middle of its key by its body, not by its line: 1 px up
            let (style, lift) = if studio { (fp::Style { mono: false, size: if function { ik::FN_LETTER } else { ik::LETTER }, line: 24.0, weight: 400, tracking_em: 0.0, uppercase: false }, if function { 0.0 } else { 2.0 }) } // (letters' line box 5.25 under the key's top, as owner-wifi-password measures)
                else if function { (fp::t().caption.into(), 0.0) } else { (fp::t().heading.into(), grid::SEAM_TIGHT / 2.0) };
            fonts.label_mid(c, style, label, x, x + w, my - style.line / 2.0 - lift, ink);
        }
        // the letter under the finger, shown above it: the finger hides the key it is on
        if let Some((key, _)) = self.shown {
            if studio {
                if let (Some(&(_, x, y, w, h)), Key::Char(ch)) = (all.iter().find(|k| k.0 == key), key) {
                    let text = if upper { ch.to_ascii_uppercase().to_string() } else { ch.to_string() };
                    balloon(c, fonts, x, y + drop, w, h, &text, studio && asked_dark);
                }
                c.set_shift_y(shift);
                return;
            }
            if let Some(&(_, x, y, w, _)) = all.iter().find(|k| k.0 == key) {
                let (pw, ph) = (KEY_H, size::TARGET + grid::SEAM);
                let px = (x + w / 2.0 - pw / 2.0).clamp(SIDE, device::HANDSET.width - pw - SIDE);
                let py = y + drop - GAP - ph;
                c.round_rect(fp::bounds(px, py, pw, ph), CORNER * fp::SCALE, ground.strong);
                if let Key::Char(ch) = key {
                    let text = if upper { ch.to_ascii_uppercase().to_string() } else { ch.to_string() };
                    fonts.label_mid(c, fp::t().title, &text, px, px + pw, py + (ph - fp::t().title.line) / 2.0, ground.on_strong);
                }
            }
        }
        c.set_shift_y(shift);
    }
}

/// The iPhone's shift: an outlined arrow, filled while shift is on (faceplate keyboard.js `.ig`, 24 px
/// box, stroke 1.5).
fn shift_glyph(c: &mut Canvas, mx: f32, my: f32, on: bool, ink: crate::canvas::Color) {
    let s = fp::SCALE;
    let p = |x: f32, y: f32| ((mx + (x - 12.0)) * s, (my + (y - 12.0)) * s);
    let pts = [p(12.0, 3.5), p(20.5, 12.0), p(16.0, 12.0), p(16.0, 20.0), p(8.0, 20.0), p(8.0, 12.0), p(3.5, 12.0)];
    if on {
        let (a, b, c0, d, e, f, g) = (pts[0], pts[1], pts[2], pts[3], pts[4], pts[5], pts[6]);
        c.triangle([[a.0, a.1], [b.0, b.1], [g.0, g.1]], ink);
        c.triangle([[f.0, f.1], [c0.0, c0.1], [d.0, d.1]], ink);
        c.triangle([[f.0, f.1], [d.0, d.1], [e.0, e.1]], ink);
    }
    for i in 0..pts.len() {
        let (a, b) = (pts[i], pts[(i + 1) % pts.len()]);
        c.line(a.0, a.1, b.0, b.1, 1.5 * s, ink);
    }
}

/// The iPhone's delete: the tag pointing left with its cross.
fn delete_glyph(c: &mut Canvas, mx: f32, my: f32, ink: crate::canvas::Color) {
    let s = fp::SCALE;
    let p = |x: f32, y: f32| ((mx + (x - 12.0)) * s, (my + (y - 12.0)) * s);
    let tag = [p(8.5, 5.0), p(19.5, 5.0), p(21.0, 6.5), p(21.0, 17.5), p(19.5, 19.0), p(8.5, 19.0), p(2.5, 12.0)];
    for i in 0..tag.len() {
        let (a, b) = (tag[i], tag[(i + 1) % tag.len()]);
        c.line(a.0, a.1, b.0, b.1, 1.5 * s, ink);
    }
    for (a, b) in [(p(11.0, 9.2), p(16.6, 14.8)), (p(16.6, 9.2), p(11.0, 14.8))] {
        c.line(a.0, a.1, b.0, b.1, 1.5 * s, ink);
    }
}

/// The callout joined to its key (faceplate keyboard.js `.balloon`): one white shape, the key, a neck
/// that flares out of its top over `NECK`, and the head above it with the letter large; a soft shadow
/// round it. Keys at the edges lean their head inward.
/// (9 Dec, night) The iPhone's dark keyboard under the agent's screen (faceplate a9811ff).
struct Dark { tray: u32, key: u32, function: u32, pressed: u32 }
const DARK: Dark = Dark { tray: 0xFF1C1C1E, key: 0xFF4A4A4C, function: 0xFF333335, pressed: 0xFF6C6C6E };

fn balloon(c: &mut Canvas, fonts: &Typography, kx: f32, ky: f32, kw: f32, kh: f32, text: &str, dark: bool) {
    let s = fp::SCALE;
    let (bw, bh) = BALLOON;
    let hx = (kx + kw / 2.0 - bw / 2.0).clamp(EDGE, device::HANDSET.width - EDGE - bw);
    let hb = ky - NECK;
    let ht = hb - bh;
    // (under the agent's dark screen the callout is the dark keyboard's pressed grey, its letter white)
    let white = if dark { DARK.pressed } else { 0xFFFFFFFFu32 };
    // (9 Dec, the owner: "the keyboard has this weird grey box around the typing thing") the shadow
    // only round the head, as soft as the browser's drop-shadow: one device px at a time out to 5 px,
    // each a little fainter, so no edge of it can be seen (the key's own part casts none)
    for step in (1..=10).rev() {
        let grow = step as f32 / s;
        let a = 0.016 * (1.0 - step as f32 / 11.0);
        c.round_rect_alpha(fp::bounds(hx - grow, ht - grow + 1.0, bw + 2.0 * grow, bh + 2.0 * grow), (BALLOON_R + grow) * s, 0xFF000000, a);
    }
    // the head (its bottom corners square: the neck runs on from them) and the key (its top corners square)
    c.round_rect(fp::bounds(hx, ht, bw, bh), BALLOON_R * s, white);
    c.fill(fp::bounds(hx, hb - BALLOON_R, bw, BALLOON_R), white);
    c.round_rect(fp::bounds(kx, ky, kw, kh), CORNER * s, white);
    c.fill(fp::bounds(kx, ky, kw, CORNER), white);
    // the neck, row by device row: from the key's width at its top to the head's at its bottom, eased
    let (y0, y1) = ((hb * s).floor() as i32, (ky * s).ceil() as i32);
    for y in y0..y1 {
        let t = 1.0 - ((y as f32 + 0.5) / s - hb) / NECK; // 0 at the key, 1 at the head
        let e = t * t * (3.0 - 2.0 * t);
        let (l, r) = ((kx + (hx - kx) * e) * s, ((kx + kw) + (hx + bw - kx - kw) * e) * s);
        let (li, ri) = (l.ceil() as i32, r.floor() as i32);
        c.fill(Rect::new(li, y, ri, y + 1), white);
        c.blend(li - 1, y, white, li as f32 - l);
        c.blend(ri, y, white, r - ri as f32);
    }
    let style = fp::Style { mono: false, size: BALLOON_LETTER, line: 40.0, weight: 400, tracking_em: 0.0, uppercase: false };
    fonts.label_mid(c, style, text, hx, hx + bw, ht + (bh - style.line) / 2.0 - 1.0, if dark { 0xFFFFFFFF } else { 0xFF000000 });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(key: Key) -> (i32, i32) {
        let (_, r) = layout(Page::Letters, false, true).into_iter().find(|(k, _)| *k == key).unwrap();
        ((r.x0 + r.x1) / 2, (r.y0 + r.y1) / 2)
    }

    #[test]
    fn emoji_page_types_sequences_atomically_and_keeps_search_private() {
        let mut kb = Keyboard::default();
        let (x, y) = at(Key::Page(Page::Emoji));
        assert!(kb.touch(TOUCH_DOWN, x, y, "").is_empty());
        assert!(kb.emoji_open());
        assert!(kb.touch(TOUCH_UP, x, y, "").is_empty());
        let x = fp::px(27.0);
        let y = fp::px(tray_top() + 66.0);
        assert!(kb.touch(TOUCH_DOWN, x, y, "").is_empty());
        let picked = kb.touch(TOUCH_UP, x, y, "");
        assert_eq!(picked, vec![Key::Emoji("😀")]);
        let mut text = String::from("a");
        assert!(!kb.press(picked[0], &mut text, 4));
        assert_eq!(text, "a");
        assert!(kb.press(Key::Emoji("👨‍👩‍👧‍👦"), &mut text, 128));
        assert!(kb.press(Key::Back, &mut text, 128));
        assert_eq!(text, "a");
        let query_y = fp::px(tray_top() + 20.0);
        kb.touch(TOUCH_DOWN, fp::px(30.0), query_y, "a");
        kb.touch(TOUCH_UP, fp::px(30.0), query_y, "a");
        for ch in "heart red".chars() { assert!(kb.emoji_search_input(Key::Typed(ch))); }
        // The new whole-word key must be consumed by the picker, not the draft.
        assert!(kb.press(Key::BackWord, &mut text, 128));
        assert_eq!(text, "a");
        assert!(kb.emoji_search_input(Key::Go));
        let (back_x, back_y) = (fp::px(device::HANDSET.width - SIDE - SIDE_KEY / 2.0), fp::px(tray_top() + PAD_TOP + 3.0 * (KEY_H + ROW_GAP) + KEY_H / 2.0));
        assert_eq!(kb.touch(TOUCH_DOWN, back_x, back_y, "a"), vec![Key::Back]);
        let next = kb.next_tick().unwrap();
        assert_eq!(kb.tick_at(next).0, vec![Key::Back]);
        kb.cancel();
        assert_eq!(kb.next_tick(), None);
        assert!(kb.tick_at(next + Duration::from_secs(2)).0.is_empty());
        assert_eq!(text, "a");
        let mut secure = Keyboard::default().without_emoji();
        assert!(!secure.press(Key::Page(Page::Emoji), &mut text, 128));
        assert!(!secure.press(Key::Emoji("😀"), &mut text, 128));
        text = "❤️".to_string();
        assert!(secure.press(Key::Back, &mut text, 128));
        assert_eq!(text, "❤");
    }

    #[test]
    fn the_keys_measure_as_the_handoff_says() {
        // (9 Dec, the iPhone 17's keyboard at 360: faceplate os/interactions.js › keyboard) keys 29.94 x 38.5,
        // 5.4 apart, 6 at the sides, rows 9.85 apart, 20 above the keys and 14 under them
        let near = |a: (f32, f32), b: (f32, f32)| (a.0 - b.0).abs() < 0.02 && (a.1 - b.1).abs() < 0.02;
        assert!((KEY_W - 29.94).abs() < 0.01 && KEY_H == 38.5 && GAP == 5.4 && SIDE == 6.0);
        assert!((HEIGHT - (20.0 + 4.0 * 38.5 + 3.0 * 9.85 + 14.0 + device::HANDSET.safe_bottom)).abs() < 0.01);
        let all = keys(Page::Letters, false, false);
        let x_of = |key| all.iter().find(|k| k.0 == key).map(|k| (k.1, k.3)).unwrap();
        for (key, want) in [(Key::Char('q'), (6.0, 29.94)), (Key::Char('a'), (23.67, 29.94)), (Key::Shift, (6.0, 41.0)), (Key::Char('z'), (59.2, 29.94)),
            (Key::Back, (313.0, 41.0)), (Key::Page(Page::Numbers), (6.0, 82.95)), (Key::Space, (94.35, 171.3)), (Key::Go, (271.05, 82.95))] {
            assert!(near(x_of(key), want), "{key:?}: {:?} {want:?}", x_of(key));
        }
    }



    #[test]
    fn it_rises_on_the_glide_without_a_bounce_and_the_large_key_moves_with_it() {
        let kb = Keyboard::default();
        // an application that never moves it has it standing
        assert_eq!((kb.up(), kb.in_view()), (1.0, true));
        let mut kb = Keyboard::default();
        // (from the instant the glide begins at: the frame clock's, as below)
        let t0 = crate::frame::time();
        kb.show();
        assert!(kb.up() < 0.01);
        let (open, close) = (fp::spring::GLIDE_OPEN, fp::spring::GLIDE_CLOSE);
        let (mut last, mut t) = (0.0, 0.0);
        let (mut first, mut at_response) = (None, None);
        while kb.moving() && t < 2.0 {
            t += 1.0 / 120.0;
            kb.advance(t0 + Duration::from_secs_f32(t));
            assert!(kb.up() >= last && kb.up() <= 1.0, "no bounce");
            if first.is_none() && t >= 1.0 / 60.0 {
                first = Some(kb.up());
            }
            if at_response.is_none() && t >= open {
                at_response = Some(kb.up());
            }
            last = kb.up();
        }
        // from rest: under a tenth of the way at the first frame, nine tenths or more after one
        // response (0.35 s), all of it within two
        assert!(first.is_some_and(|v| v < 0.1), "{first:?}");
        assert!(at_response.is_some_and(|v| v >= 0.9), "{at_response:?}");
        assert!(kb.up() == 1.0 && t < 2.0 * open, "{t}");
        // down on the closing glide, on its own response (0.32 s); from the instant the glide
        // begins at, the frame clock's (it is on the panel's grid, up to a frame before now: from
        // `Instant::now()` the first 16 ms were up to 32 and it was under 0.9 now and then)
        let t1 = crate::frame::time();
        kb.hide();
        kb.advance(t1 + Duration::from_millis(16));
        assert!(kb.up() > 0.9 && kb.up() < 1.0, "{}", kb.up());
        kb.advance(t1 + Duration::from_secs_f32(close));
        assert!(kb.up() <= 0.1 && kb.moving(), "{}", kb.up());
        // asked again on its way, it does not begin again
        let mid = kb.up();
        kb.hide();
        assert!((kb.up() - mid).abs() < 0.02);
        kb.show();
        // the key above it: a module at rest, a control's height up; the room under it 12 to 8
        assert_eq!((key_height(81.0, 0.0), key_height(81.0, 1.0), key_height(81.0, 0.5)), (81.0, 48.0, 64.5));
        assert_eq!((foot(0.0), foot(1.0)), (device::HANDSET.safe_bottom, 8.0));
        kb.hide();
        assert!(kb.moving() && kb.sunk.target == 1.0);
    }

    #[test]
    fn a_finger_that_slides_off_the_top_writes_nothing_even_if_it_comes_back() {
        let mut kb = Keyboard::default();
        let (qx, qy) = at(Key::Char('g'));
        kb.touch(TOUCH_DOWN, qx, qy, "");
        // up and back down again, the way a finger slides: in small steps
        let high = TOP - fp::px(120.0);
        let steps = 40;
        for k in (1..=steps).chain((0..steps).rev()) {
            assert!(kb.touch(TOUCH_MOVE, qx, qy + (high - qy) * k / steps, "").is_empty());
        }
        assert!(kb.touch(TOUCH_UP, qx, qy, "").is_empty());
    }

    #[test]
    fn a_jump_above_the_tray_is_not_a_second_thumb() {
        let mut kb = Keyboard::default();
        let (x, y) = at(Key::Char('v'));
        kb.touch(TOUCH_DOWN, x, y, "");
        // the swipe Home's finger leaving upward in one report
        assert!(kb.touch(TOUCH_MOVE, x, TOP - fp::px(300.0), "").is_empty());
        assert!(kb.touch(TOUCH_UP, x, TOP - fp::px(300.0), "").is_empty());
    }

    #[test]
    fn while_it_rises_a_touch_is_read_where_the_keys_are_drawn() {
        let mut kb = Keyboard::default();
        kb.show();
        kb.sunk.set(0.5);
        let (x, y) = at(Key::Char('g'));
        let drawn = y + fp::px(HEIGHT * 0.5);
        kb.touch(TOUCH_DOWN, x, drawn, "");
        assert_eq!(kb.touch(TOUCH_UP, x, drawn, ""), vec![Key::Char('g')]);
    }

    #[test]
    fn every_printable_character_can_be_typed() {
        let mut typed = std::collections::HashSet::new();
        for page in [Page::Letters, Page::Numbers, Page::Symbols] {
            for (key, r) in layout(page, false, true) {
                assert!(r.x0 >= 0 && r.x1 <= W as i32, "{key:?} is off screen");
                if let Key::Char(c) = key {
                    typed.insert(c);
                    typed.insert(c.to_ascii_uppercase());
                }
            }
        }
        typed.insert(' ');
        for b in 32u8..127 {
            assert!(typed.contains(&(b as char)), "{:?} cannot be typed", b as char);
        }
    }

    #[test]
    fn keys_are_found_where_they_are_drawn() {
        let k = Keyboard::default();
        for (key, r) in layout(Page::Letters, false, true) {
            assert_eq!(k.key_at((r.x0 + r.x1) / 2, (r.y0 + r.y1) / 2), Some(key));
        }
        assert_eq!(k.key_at(360, 900), None);
    }

    #[test]
    fn no_touch_on_the_tray_is_lost() {
        let k = Keyboard::default();
        // the gap between q and w, the room beside the second row, the padding at the foot
        let (qx, qy) = at(Key::Char('q'));
        assert!(matches!(k.key_at(qx + 32, qy), Some(Key::Char('q' | 'w'))));
        let (ax, ay) = at(Key::Char('a'));
        assert_eq!(k.key_at(ax - 60, ay), Some(Key::Char('a')));
        assert_eq!(k.key_at(360, 1598), Some(Key::Space));
    }

    #[test]
    fn address_keys_are_visible_and_tappable_on_every_page() {
        for page in [Page::Letters, Page::Numbers, Page::Symbols] {
            let keyboard = Keyboard { page, ..Keyboard::address() };
            for key in [Key::Char('.'), Key::Char('/'), Key::Go] {
                let (_, r) = layout(page, true, false).into_iter().rev().find(|(k, _)| *k == key).unwrap();
                assert!(r.x0 >= 0 && r.x1 <= W as i32);
                assert_eq!(keyboard.key_at((r.x0 + r.x1) / 2, (r.y0 + r.y1) / 2), Some(key));
            }
        }
    }

    #[test]
    fn shift_capitalises_one_letter_and_lets_go() {
        let mut k = Keyboard::default();
        let mut s = String::new();
        for key in [Key::Shift, Key::Char('a'), Key::Char('b'), Key::Shift, Key::Shift, Key::Char('c'), Key::Shift, Key::Char('d')] {
            k.press(key, &mut s, 63);
        }
        assert_eq!(s, "AbcD");
        k.press(Key::Back, &mut s, 63);
        assert_eq!(s, "Abc");
    }

    #[test]
    fn a_letter_is_written_when_the_finger_lifts() {
        let mut k = Keyboard::default();
        let (x, y) = at(Key::Char('h'));
        assert!(k.touch(TOUCH_DOWN, x, y, "").is_empty());
        assert_eq!(k.shown.map(|s| s.0), Some(Key::Char('h')), "the letter stands above the finger");
        assert_eq!(k.touch(TOUCH_UP, x, y, ""), vec![Key::Char('h')]);
        // space acts on touch-down
        let (sx, sy) = at(Key::Space);
        assert_eq!(k.touch(TOUCH_DOWN, sx, sy, "h"), vec![Key::Space]);
        assert!(k.touch(TOUCH_UP, sx, sy, "h ").is_empty());
    }

    #[test]
    fn a_finger_that_slides_is_aiming_again() {
        let mut k = Keyboard::default();
        let (x, y) = at(Key::Char('h'));
        let (jx, jy) = at(Key::Char('j'));
        k.touch(TOUCH_DOWN, x, y, "");
        // under 6 px nothing changes
        k.touch(TOUCH_MOVE, x + 8, y, "");
        assert_eq!(k.pressed, Some(Key::Char('h')));
        for step in 1..=6 {
            k.touch(TOUCH_MOVE, x + (jx - x) * step / 6, jy, "");
        }
        assert_eq!(k.touch(TOUCH_UP, jx, jy, ""), vec![Key::Char('j')]);
        // sliding off the top of the tray writes nothing
        k.touch(TOUCH_DOWN, x, y, "");
        for step in 1..=20 {
            k.touch(TOUCH_MOVE, x, y - step * 40, "");
        }
        assert!(k.touch(TOUCH_UP, x, TOP - 400, "").is_empty());
    }

    /// keyboard.js: a key is felt as it goes down, and again as a sliding finger reaches
    /// another letter; nothing as it lifts.
    #[test]
    fn a_key_ticks_as_it_goes_down_and_as_the_finger_slides_onto_another() {
        use crate::faceplate::feel;
        feel::record(true);
        let mut k = Keyboard::default();
        let (x, y) = at(Key::Char('h'));
        let (jx, jy) = at(Key::Char('j'));
        k.touch(TOUCH_DOWN, x, y, "");
        assert_eq!(feel::take(), ["tick"]);
        k.touch(TOUCH_MOVE, x + 8, y, "");
        assert_eq!(feel::take(), Vec::<&str>::new(), "aiming within the key: nothing");
        let mut felt = Vec::new();
        for step in 1..=6 {
            k.touch(TOUCH_MOVE, x + (jx - x) * step / 6, jy, "");
            felt.extend(feel::take());
        }
        assert_eq!(felt, ["tick"], "one letter reached, one tick");
        k.touch(TOUCH_UP, jx, jy, "");
        assert_eq!(feel::take(), Vec::<&str>::new());
        feel::record(false);
    }

    #[test]
    fn a_second_thumb_writes_the_first_letter_at_once() {
        let mut k = Keyboard::default();
        let (tx, ty) = at(Key::Char('t'));
        let (hx, hy) = at(Key::Char('h'));
        k.touch(TOUCH_DOWN, tx, ty, "");
        // a second finger down while the first is still there
        assert_eq!(k.touch(TOUCH_DOWN, hx, hy, ""), vec![Key::Char('t')]);
        assert_eq!(k.touch(TOUCH_UP, hx, hy, "t"), vec![Key::Char('h')]);
        // the same when the handset shows it as one jump of the point
        let (ex, ey) = at(Key::Char('e'));
        let (px, py) = at(Key::Char('p'));
        k.touch(TOUCH_DOWN, ex, ey, "");
        assert_eq!(k.touch(TOUCH_MOVE, px, py, ""), vec![Key::Char('e')]);
        assert_eq!(k.touch(TOUCH_UP, px, py, "e"), vec![Key::Char('p')]);
    }

    #[test]
    fn a_touch_is_weighed_by_what_is_likely_to_come_next() {
        let k = Keyboard::default();
        // on the edge between "r" and "e": after "wat" the likelier letter wins …
        let (rx, ry) = at(Key::Char('r'));
        let (ex, _) = at(Key::Char('e'));
        let edge = (rx + ex) / 2 + 2;
        assert_eq!(k.key_for_text(edge, ry, "wat"), Some(Key::Char('e')));
        // … but a touch in the heart of a key is always that key, so any word can be written
        assert_eq!(k.key_for_text(rx, ry, "wat"), Some(Key::Char('r')));
        // and with `exact` (codes, passwords) nothing is weighed
        let exact = Keyboard { exact: true, ..Keyboard::default() };
        assert_eq!(exact.key_for_text(edge, ry, "wat"), Some(Key::Char('r')));
    }

    #[test]
    fn delete_repeats_while_it_is_held() {
        let mut k = Keyboard::default();
        let (x, y) = at(Key::Back);
        assert_eq!(k.touch(TOUCH_DOWN, x, y, "abc"), vec![Key::Back]);
        assert!(k.next_tick().is_some());
        k.held.as_mut().unwrap().repeat = Some(Instant::now() - Duration::from_millis(130));
        let (keys, _) = k.tick();
        assert_eq!(keys.len(), 3, "one at once and one every 60 ms since");
        k.touch(TOUCH_UP, x, y, "");
        assert!(k.tick().0.is_empty());
    }

    /// Two spaces typed into `text` on `kb`, `apart` from each other.
    fn two_spaces(kb: &mut Keyboard, text: &str, apart: Duration) -> String {
        let mut s = text.to_string();
        let t0 = Instant::now();
        kb.press_at(Key::Space, &mut s, 256, t0);
        kb.press_at(Key::Space, &mut s, 256, t0 + apart);
        s
    }

    const QUICK: Duration = Duration::from_millis(200);

    #[test]
    fn two_quick_spaces_after_a_word_end_the_sentence_and_the_next_letter_is_a_capital() {
        let mut k = Keyboard::default();
        let mut s = two_spaces(&mut k, "hello", QUICK);
        assert_eq!(s, "hello. ");
        assert_eq!(k.shift, Shift::Once);
        for key in [Key::Char('w'), Key::Char('e')] {
            k.press(key, &mut s, 256);
        }
        assert_eq!(s, "hello. We", "one capital, then it lets go");
        // the full stop ends a sentence once: a third space is a space
        let mut k = Keyboard::default();
        let mut s = two_spaces(&mut k, "hello", QUICK);
        k.press(Key::Space, &mut s, 256);
        assert_eq!(s, "hello.  ");
    }

    #[test]
    fn two_slow_spaces_are_two_spaces() {
        let mut k = Keyboard::default();
        assert_eq!(two_spaces(&mut k, "hello", DOUBLE_SPACE + Duration::from_millis(1)), "hello  ");
        assert_eq!(k.shift, Shift::Off);
        // and at the limit it is still a double tap
        assert_eq!(two_spaces(&mut Keyboard::default(), "hello", DOUBLE_SPACE), "hello. ");
    }

    #[test]
    fn a_short_word_or_one_of_any_script_ends_a_sentence_too() {
        for (text, want) in [("I", "I. "), ("ok 2", "ok 2. "), ("don't", "don't. "), ("well-known", "well-known. "), ("(café", "(café. "),
            ("“naïve", "“naïve. "), ("日本語", "日本語. "), ("ελληνικά", "ελληνικά. "), ("line\nend", "line\nend. ")] {
            assert_eq!(two_spaces(&mut Keyboard::default(), text, QUICK), want, "{text:?}");
        }
    }

    #[test]
    fn never_after_punctuation_more_spaces_an_address_a_path_or_code() {
        for text in ["", " ", "hi  ", "Hi!", "end.", "what?", "so,", "(aside)", "\"quoted\"", "see:", "👋", "example.com", "www.violet.io",
            "~/src/app", "C:\\Users", "user@mail", "snake_case", "http://x", "v1.2", "-"] {
            assert_eq!(two_spaces(&mut Keyboard::default(), text, QUICK), format!("{text}  "), "{text:?}");
        }
    }

    #[test]
    fn codes_passwords_addresses_and_a_bluetooth_keyboard_are_taken_as_typed() {
        let mut exact = Keyboard { exact: true, ..Keyboard::default() };
        assert_eq!(two_spaces(&mut exact, "pass", QUICK), "pass  ");
        assert_eq!(two_spaces(&mut Keyboard::address(), "find", QUICK), "find  ");
        // a hardware keyboard has its own full stop
        let mut k = Keyboard::default();
        let mut s = "hello".to_string();
        k.press(Key::Typed(' '), &mut s, 256);
        k.press(Key::Typed(' '), &mut s, 256);
        assert_eq!(s, "hello  ");
    }

    #[test]
    fn anything_typed_between_the_spaces_lets_the_first_go() {
        let t0 = Instant::now();
        for between in [Key::Back, Key::Char('a'), Key::Typed('b'), Key::Go] {
            let mut k = Keyboard::default();
            let mut s = "hello".to_string();
            k.press_at(Key::Space, &mut s, 256, t0);
            k.press_at(between, &mut s, 256, t0);
            let before = s.clone();
            k.press_at(Key::Space, &mut s, 256, t0 + QUICK);
            assert_eq!(s, format!("{before} "), "{between:?}");
        }
        // shift and the layer key write nothing, so the double tap goes on through them
        let mut k = Keyboard::default();
        let mut s = "hello".to_string();
        for key in [Key::Space, Key::Page(Page::Numbers), Key::Page(Page::Letters), Key::Space] {
            k.press_at(key, &mut s, 256, t0);
        }
        assert_eq!(s, "hello. ");
    }

    #[test]
    fn a_letter_from_a_bluetooth_keyboard_takes_the_full_stops_capital() {
        // (PR #353 review) two spaces tapped, a lowercase `w` on Bluetooth, an `o` tapped
        let mut k = Keyboard::default();
        let mut s = two_spaces(&mut k, "hello", QUICK);
        k.press(Key::Typed('w'), &mut s, 256);
        k.press(Key::Char('o'), &mut s, 256);
        assert_eq!(s, "hello. wo", "the hardware letter keeps its case, the tap is not a capital");
        // a capital on the hardware keyboard is its own too
        let mut k = Keyboard::default();
        let mut s = two_spaces(&mut k, "hello", QUICK);
        for key in [Key::Typed('W'), Key::Char('e')] {
            k.press(key, &mut s, 256);
        }
        assert_eq!(s, "hello. We");
        // punctuation typed on it leaves the capital owed: `. "Hi`
        let mut k = Keyboard::default();
        let mut s = two_spaces(&mut k, "hello", QUICK);
        for key in [Key::Typed('"'), Key::Char('h')] {
            k.press(key, &mut s, 256);
        }
        assert_eq!(s, "hello. \"H");
        // and a shift the writer pressed is theirs: a hardware letter does not take it
        let mut k = Keyboard::default();
        let mut s = String::from("a");
        for key in [Key::Shift, Key::Typed('b'), Key::Char('c')] {
            k.press(key, &mut s, 256);
        }
        assert_eq!(s, "abC");
    }

    #[test]
    fn the_full_stop_keeps_to_the_fields_length() {
        let mut k = Keyboard::default();
        let mut s = "abc".to_string();
        let t0 = Instant::now();
        assert!(k.press_at(Key::Space, &mut s, 4, t0));
        assert!(!k.press_at(Key::Space, &mut s, 4, t0 + QUICK), "full: nothing changes");
        assert_eq!((s.as_str(), k.shift), ("abc ", Shift::Off));
        let mut s = "abc".to_string();
        k.press_at(Key::Space, &mut s, 5, t0);
        assert!(k.press_at(Key::Space, &mut s, 5, t0 + QUICK));
        assert_eq!(s, "abc. ");
    }

    #[test]
    fn delete_takes_back_the_capital_the_full_stop_brought_but_not_one_pressed() {
        let mut k = Keyboard::default();
        let mut s = two_spaces(&mut k, "hello", QUICK);
        assert!(k.press(Key::Back, &mut s, 256));
        assert_eq!((s.as_str(), k.shift), ("hello.", Shift::Off));
        // once it is let go, a shift pressed afterwards is the writer's own
        k.press(Key::Shift, &mut s, 256);
        k.press(Key::Back, &mut s, 256);
        assert_eq!((s.as_str(), k.shift), ("hello", Shift::Once));
        // and a shift pressed over the full stop's makes it theirs
        let mut k = Keyboard::default();
        let mut s = two_spaces(&mut k, "hello", QUICK);
        k.press(Key::Shift, &mut s, 256);
        k.press(Key::Shift, &mut s, 256);
        k.press(Key::Back, &mut s, 256);
        assert_eq!(k.shift, Shift::Once);
    }

    #[test]
    fn a_word_is_deleted_back_to_the_space_before_it_and_never_further() {
        for (text, want) in [("hello", ""), ("hello world", "hello "), ("hello world   ", "hello "), ("one  two", "one  "), ("   ", ""),
            ("a", ""), ("Hi. There", "Hi. "), ("line\nnext", "line\n"), ("café crème", "café "), ("hi 👋🏽", "hi "), ("日本 語", "日本 "),
            ("x\u{a0}y", "x\u{a0}")] {
            let mut s = text.to_string();
            assert!(delete_word(&mut s), "{text:?}");
            assert_eq!(s, want, "{text:?}");
        }
        let mut empty = String::new();
        assert!(!delete_word(&mut empty) && empty.is_empty());
        assert!(!Keyboard::default().press(Key::BackWord, &mut empty, 256));
    }

    #[test]
    fn delete_held_takes_letters_at_first_then_whole_words() {
        let mut k = Keyboard::default();
        let (x, y) = at(Key::Back);
        assert_eq!(k.touch(TOUCH_DOWN, x, y, "text"), vec![Key::Back]);
        let t0 = k.held.unwrap().repeat.unwrap() - REPEAT_AFTER;
        // letters every 60 ms from 400 ms: twenty of them before words begin
        let (keys, _) = k.tick_at(t0 + WORDS_AFTER - Duration::from_millis(1));
        assert_eq!(keys, vec![Key::Back; 20]);
        // from then on a word every 150 ms
        let (keys, _) = k.tick_at(t0 + WORDS_AFTER + 2 * WORD_EVERY);
        assert_eq!(keys, vec![Key::BackWord; 3]);
        assert_eq!(k.next_tick(), Some(t0 + WORDS_AFTER + 3 * WORD_EVERY));
        // lifted, it stops; held again, it starts with letters again
        k.touch(TOUCH_UP, x, y, "");
        assert!(k.tick_at(t0 + Duration::from_secs(10)).0.is_empty());
        k.touch(TOUCH_DOWN, x, y, "text");
        let t1 = k.held.unwrap().repeat.unwrap() - REPEAT_AFTER;
        assert_eq!(k.tick_at(t1 + REPEAT_AFTER).0, vec![Key::Back]);
    }

    #[test]
    fn delete_held_over_any_text_empties_it_and_stops_there() {
        let mut k = Keyboard::default();
        let (x, y) = at(Key::Back);
        let mut s = String::from("Grüße aus 東京 👋🏽, the quick brown fox  jumps\nover the lazy dog. Again and again and again");
        for key in k.touch(TOUCH_DOWN, x, y, &s) {
            k.press(key, &mut s, 256);
        }
        let t0 = k.held.unwrap().repeat.unwrap() - REPEAT_AFTER;
        let mut was = s.chars().count();
        let mut t = t0;
        while t < t0 + Duration::from_secs(30) {
            t += Duration::from_millis(16);
            for key in k.tick_at(t).0 {
                let changed = k.press(key, &mut s, 256);
                assert_eq!(changed, was > 0, "{key:?} at {:?}", t - t0);
                let now = s.chars().count();
                assert!(now < was || was == 0, "each delete takes something while there is text");
                was = now;
            }
        }
        assert!(s.is_empty());
    }
}

/// A Bluetooth keyboard's event as a key of this keyboard, for the same
/// text field: a typed character (EVENT_TEXT), Backspace and Enter. Its
/// other keys and every touch are None.
pub fn from_event(e: &crate::Event) -> Option<Key> {
    #[cfg(all(target_os = "macos", violet_mac_host))]
    mac_synth::mark_handles_hw();
    use crate::device::{KEY_BACKSPACE, KEY_DOWN, KEY_ENTER, TEXT};
    match (e.kind, e.code) {
        (TEXT, _) => char::from_u32(e.value as u32).filter(|c| !c.is_control()).map(Key::Typed),
        (KEY_DOWN, KEY_BACKSPACE) => Some(Key::Back),
        (KEY_DOWN, KEY_ENTER) => Some(Key::Go),
        _ => None,
    }
}

#[cfg(all(target_os = "macos", violet_mac_host))]
pub(crate) mod mac_synth {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Mutex;

    use super::{layout, Key, Page, Shift, TOP};
    use crate::canvas::Rect;
    use crate::device::{Event, KEY_BACKSPACE, KEY_DOWN, KEY_ENTER, TEXT};

    static HANDLES_HW: AtomicBool = AtomicBool::new(false);
    static DREW_THIS_FRAME: AtomicBool = AtomicBool::new(false);

    struct DrawnKb {
        page: Page,
        address: bool,
        shift: Shift,
        emoji: bool,
    }

    static ACTIVE_KB: Mutex<Option<DrawnKb>> = Mutex::new(None);

    pub fn mark_handles_hw() {
        HANDLES_HW.store(true, Ordering::Relaxed);
    }

    pub fn record_draw(page: Page, address: bool, shift: Shift, emoji: bool) {
        DREW_THIS_FRAME.store(true, Ordering::Relaxed);
        if let Ok(mut g) = ACTIVE_KB.lock() {
            *g = Some(DrawnKb { page, address, shift, emoji });
        }
    }

    /// Called by `mac_host::Screen::show` after presenting a region.
    /// If the keyboard area was redrawn without calling `Keyboard::draw`, clear `ACTIVE_KB`
    /// so subsequent keystrokes never synthesize phantom touches after the keyboard closes.
    pub fn on_present(r: Rect) {
        let drew = DREW_THIS_FRAME.swap(false, Ordering::Relaxed);
        if !drew && r.y0 <= TOP && r.y1 >= TOP + 200 {
            if let Ok(mut g) = ACTIVE_KB.lock() {
                *g = None;
            }
        }
    }

    fn key_center(page: Page, address: bool, emoji: bool, target: Key) -> Option<(i32, i32)> {
        layout(page, address, emoji)
            .into_iter()
            .find(|(k, _)| *k == target)
            .map(|(_, r)| ((r.x0 + r.x1) / 2, (r.y0 + r.y1) / 2))
    }

    pub fn translate(e: &Event) -> Option<Vec<(i32, i32)>> {
        if HANDLES_HW.load(Ordering::Relaxed) {
            return None;
        }
        let mut guard = ACTIVE_KB.lock().ok()?;
        let st = guard.as_mut()?;
        if st.page == Page::Emoji { return None; }
        let mut taps = Vec::new();

        let switch_page = |cur: &mut DrawnKb, want: Page, out: &mut Vec<(i32, i32)>| -> bool {
            if cur.page == want {
                return true;
            }
            if let Some(pt) = key_center(cur.page, cur.address, cur.emoji, Key::Page(want)) {
                out.push(pt);
                cur.page = want;
                return true;
            }
            let mid = if cur.page == Page::Letters { Page::Numbers } else { Page::Letters };
            if let Some(pt1) = key_center(cur.page, cur.address, cur.emoji, Key::Page(mid)) {
                out.push(pt1);
                cur.page = mid;
                if let Some(pt2) = key_center(cur.page, cur.address, cur.emoji, Key::Page(want)) {
                    out.push(pt2);
                    cur.page = want;
                    return true;
                }
            }
            false
        };

        match (e.kind, e.code) {
            (KEY_DOWN, KEY_BACKSPACE) => {
                if let Some(pt) = key_center(st.page, st.address, st.emoji, Key::Back) {
                    taps.push(pt);
                    return Some(taps);
                }
                if switch_page(st, Page::Letters, &mut taps) {
                    if let Some(pt) = key_center(st.page, st.address, st.emoji, Key::Back) {
                        taps.push(pt);
                        return Some(taps);
                    }
                }
                None
            }
            (KEY_DOWN, KEY_ENTER) => {
                key_center(st.page, st.address, st.emoji, Key::Go).map(|pt| vec![pt])
            }
            (TEXT, _) => {
                let ch = char::from_u32(e.value as u32)?;
                if ch == ' ' {
                    return key_center(st.page, st.address, st.emoji, Key::Space).map(|pt| vec![pt]);
                }
                if ch.is_ascii_alphabetic() {
                    if !switch_page(st, Page::Letters, &mut taps) {
                        return None;
                    }
                    let want_upper = ch.is_ascii_uppercase();
                    if want_upper != (st.shift != Shift::Off) {
                        if let Some(sp) = key_center(Page::Letters, st.address, st.emoji, Key::Shift) {
                            taps.push(sp);
                            st.shift = if st.shift == Shift::Off { Shift::Once } else { Shift::Off };
                        }
                    }
                    if let Some(pt) = key_center(Page::Letters, st.address, st.emoji, Key::Char(ch.to_ascii_lowercase())) {
                        taps.push(pt);
                        if st.shift == Shift::Once {
                            st.shift = Shift::Off;
                        }
                        return Some(taps);
                    }
                    return None;
                }
                for page in [st.page, Page::Numbers, Page::Symbols, Page::Letters] {
                    if let Some(pt) = key_center(page, st.address, st.emoji, Key::Char(ch)) {
                        if switch_page(st, page, &mut taps) {
                            taps.push(pt);
                            return Some(taps);
                        }
                    }
                }
                None
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod hardware {
    use super::*;
    #[test]
    fn a_bluetooth_keyboard_types_into_the_same_field() {
        let ev = |kind, code, value| crate::Event { t_us: 0, kind, code, x: 0, y: 0, value };
        let mut k = Keyboard::default();
        let mut text = String::new();
        for e in [ev(8, 0, 'H' as i32), ev(8, 0, 'i' as i32), ev(4, 0x12a, 0), ev(8, 0, '!' as i32), ev(8, 0, 9)] {
            if let Some(key) = from_event(&e) {
                k.press(key, &mut text, 63);
            }
        }
        assert_eq!(text, "H!");
        assert_eq!(from_event(&ev(4, 0x128, 0)), Some(Key::Go));
        assert_eq!(from_event(&ev(1, 0, 0)), None);
    }
}
