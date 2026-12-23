use super::{tray_top, Key, Page, HEIGHT, SIDE, SIDE_KEY};
use std::time::Instant;
use crate::device::{TOUCH_DOWN, TOUCH_MOVE, TOUCH_UP};
use crate::emoji::{self, Entry};
use crate::faceplate::{self as fp, tokens::device, Typography};
use crate::{Canvas, Color};

const WIDTH: f32 = device::HANDSET.width;
const BOTTOM: f32 = HEIGHT - device::HANDSET.safe_bottom;
const COLUMNS: usize = 8;
const RECENT: u8 = 9;
const ICONS: [&str; 10] = ["😀", "👋", "🐻", "🍎", "🚗", "⚽", "💡", "❤️", "🇺🇸", "🕘"];
const NAMES: [&str; 10] = ["Smileys", "People", "Animals", "Food", "Travel", "Activities", "Objects", "Symbols", "Flags", "Recent"];

#[derive(Clone, Copy, Debug, PartialEq)]
enum Target { Search, Clear, Previous, Next, Result(usize), Group(u8), Letters, Back, Done, Numbers, Char(char) }

#[derive(Default)]
pub(super) struct Picker {
    group: u8,
    query: String,
    searching: bool,
    numbers: bool,
    page: usize,
    results: Vec<Entry>,
    recent: Vec<Entry>,
    down: Option<(Target, f32, f32)>,
    pressed: Option<Target>,
    repeat: Option<Instant>,
}

impl Picker {
    pub(super) fn open(&mut self) {
        self.query.clear();
        self.searching = false;
        self.numbers = false;
        self.group = if self.recent.is_empty() { 0 } else { RECENT };
        self.cancel_touch();
        self.refresh();
    }

    fn refresh(&mut self) {
        self.page = 0;
        self.results.clear();
        let words: Vec<_> = self.query.split(|c: char| !c.is_alphanumeric()).filter(|s| !s.is_empty()).collect();
        if words.is_empty() && self.group == RECENT {
            self.results.extend_from_slice(&self.recent);
            return;
        }
        self.results.extend(emoji::entries().iter().copied().filter(|entry| {
            if words.is_empty() { return entry.group == self.group; }
            words.iter().all(|word| entry.name.split(|c: char| !c.is_alphanumeric()).any(|part| part.starts_with(word)) ||
                entry.keywords.split_whitespace().any(|part| part.starts_with(word)))
        }));
        // Prefer the named base emoji to its tone and gender variants, then keep Unicode order.
        if !words.is_empty() {
            self.results.sort_by_key(|entry| {
                (!entry.name.starts_with(&self.query), entry.text.chars().filter(|c| !matches!(c, '\u{fe0f}')).count())
            });
        }
    }

    fn per_page(&self) -> usize { if self.searching { COLUMNS } else { COLUMNS * 3 } }

    fn move_page(&mut self, next: bool) {
        let last = self.results.len().saturating_sub(1) / self.per_page();
        self.page = if next { (self.page + 1).min(last) } else { self.page.saturating_sub(1) };
    }

    fn visible(&self) -> &[Entry] {
        let start = (self.page * self.per_page()).min(self.results.len());
        &self.results[start..(start + self.per_page()).min(self.results.len())]
    }

    fn controls(&self) -> Vec<(Target, f32, f32, f32, f32)> {
        let mut keys = vec![(Target::Search, 8.0, 8.0, if self.query.is_empty() { 272.0 } else { 244.0 }, 32.0),
            (Target::Previous, 284.0, 8.0, 32.0, 32.0),
            (Target::Next, 320.0, 8.0, 32.0, 32.0)];
        if !self.query.is_empty() { keys.push((Target::Clear, 252.0, 8.0, 28.0, 32.0)); }
        let cell = (WIDTH - 12.0) / COLUMNS as f32;
        for i in 0..self.visible().len() {
            keys.push((Target::Result(i), 6.0 + (i % COLUMNS) as f32 * cell,
                46.0 + (i / COLUMNS) as f32 * 40.0, cell, 40.0));
        }
        if self.searching {
            let rows = if self.numbers { ["1234567890", "-/:;()&@\"", ".,?!'#+*"] }
                else { ["qwertyuiop", "asdfghjkl", "zxcvbnm"] };
            for (row, letters) in rows.into_iter().enumerate() {
                let width = 34.0;
                let mut x = (WIDTH - letters.len() as f32 * width) / 2.0;
                for ch in letters.chars() {
                    keys.push((Target::Char(ch), x, 90.0 + row as f32 * 31.0, width - 3.0, 28.0));
                    x += width;
                }
            }
            keys.extend([(Target::Done, 8.0, BOTTOM - 31.0, 64.0, 28.0),
                (Target::Numbers, 76.0, BOTTOM - 31.0, 55.0, 28.0),
                (Target::Char(' '), 135.0, BOTTOM - 31.0, 137.0, 28.0),
                (Target::Back, 276.0, BOTTOM - 31.0, 76.0, 28.0)]);
        } else {
            // Match the alphabet keyboard's side margins and function-key widths.
            let cell = (WIDTH - 2.0 * (SIDE + SIDE_KEY)) / ICONS.len() as f32;
            keys.push((Target::Letters, SIDE, BOTTOM - 40.0, SIDE_KEY, 40.0));
            for (i, group) in std::iter::once(RECENT).chain(0..9).enumerate() {
                keys.push((Target::Group(group), SIDE + SIDE_KEY + i as f32 * cell, BOTTOM - 40.0, cell, 40.0));
            }
            keys.push((Target::Back, WIDTH - SIDE - SIDE_KEY, BOTTOM - 40.0, SIDE_KEY, 40.0));
        }
        keys
    }

    fn hit(&self, x: f32, y: f32) -> Option<Target> {
        self.controls().into_iter().find(|&(_, a, b, w, h)| x >= a && x < a + w && y >= b && y < b + h).map(|key| key.0)
    }

    pub(super) fn touch(&mut self, kind: u16, x: f32, y: f32) -> Option<Key> {
        let y = y - tray_top();
        match kind {
            TOUCH_DOWN => {
                self.repeat = None;
                self.pressed = self.hit(x, y);
                self.down = self.pressed.map(|hit| (hit, x, y));
                if self.pressed.is_some() { fp::feel::haptic("tick"); }
                if self.pressed == Some(Target::Back) {
                    self.repeat = Some(Instant::now() + super::REPEAT_AFTER);
                    return self.act(Target::Back);
                }
            }
            TOUCH_MOVE => {
                self.pressed = self.down.map(|d| d.0).filter(|&hit| self.hit(x, y) == Some(hit));
                if self.pressed != Some(Target::Back) { self.repeat = None; }
            }
            TOUCH_UP => {
                let (hit, sx, sy) = self.down.take()?;
                self.pressed = None;
                self.repeat = None;
                if matches!(hit, Target::Result(_)) && (x - sx).abs().max((y - sy).abs()) > 28.0 {
                    self.move_page(if (x - sx).abs() > (y - sy).abs() { x < sx } else { y < sy });
                    return None;
                }
                if hit == Target::Back || self.hit(x, y) != Some(hit) { return None; }
                return self.act(hit);
            }
            _ => {}
        }
        None
    }

    fn act(&mut self, target: Target) -> Option<Key> {
        match target {
            Target::Search => { self.searching = true; self.numbers = false; self.page = 0; }
            Target::Clear => { self.query.clear(); self.refresh(); }
            Target::Previous => self.move_page(false),
            Target::Next => self.move_page(true),
            Target::Result(i) => {
                let entry = *self.visible().get(i)?;
                return Some(Key::Emoji(entry.text));
            }
            Target::Group(group) => { self.group = group; self.query.clear(); self.refresh(); }
            Target::Letters => return Some(Key::Page(Page::Letters)),
            Target::Back if self.searching => { self.query.pop(); self.refresh(); }
            Target::Back => return Some(Key::Back),
            Target::Done => { self.searching = false; self.page = 0; }
            Target::Numbers => self.numbers = !self.numbers,
            Target::Char(ch) => {
                if !ch.is_control() && self.query.len() + ch.len_utf8() <= 80 {
                    self.query.extend(ch.to_lowercase()); self.refresh();
                }
            }
        }
        None
    }

    pub(super) fn search_key(&mut self, key: Key) -> bool {
        if !self.searching { return false; }
        if key == Key::BackWord {
            super::delete_word(&mut self.query);
            self.refresh();
            return true;
        }
        let target = match key {
            Key::Char(ch) | Key::Typed(ch) => Target::Char(ch),
            Key::Space => Target::Char(' '),
            Key::Back => Target::Back,
            Key::Go => Target::Done,
            _ => return false,
        };
        self.act(target);
        true
    }

    pub(super) fn remember(&mut self, text: &str) {
        if let Some(entry) = emoji::entries().iter().find(|e| e.text == text).copied() {
            self.recent.retain(|e| e.text != entry.text);
            self.recent.insert(0, entry);
            self.recent.truncate(48);
            if self.query.is_empty() && self.group == RECENT { self.refresh(); }
        }
    }

    pub(super) fn cancel_touch(&mut self) { self.down = None; self.pressed = None; self.repeat = None; }

    pub(super) fn tick_at(&mut self, now: Instant) -> (Vec<Key>, bool) {
        let mut keys = Vec::new();
        let mut redraw = false;
        while self.repeat.is_some_and(|at| at <= now) {
            self.repeat = self.repeat.map(|at| at + super::REPEAT_EVERY);
            if let Some(key) = self.act(Target::Back) { keys.push(key); }
            redraw = true;
        }
        (keys, redraw)
    }

    pub(super) fn next_tick(&self) -> Option<Instant> { self.repeat }

    pub(super) fn draw(&self, c: &mut Canvas, fonts: &Typography, drop: f32,
                        ink: Color, field: Color, pressed: Color, muted: Color) {
        let top = tray_top() + drop;
        let label = |c: &mut Canvas, text: &str, x, y, w, h, size, color| {
            let style = fp::Style { size, line: size + 4.0, weight: 400, mono: false, tracking_em: 0.0, uppercase: false };
            fonts.label_mid(c, style, text, x, x + w, top + y + (h - style.line) / 2.0, color);
        };
        c.round_rect(fp::bounds(8.0, top + 8.0, 272.0, 32.0), 12.0 * fp::SCALE, field);
        let style = fp::t().body;
        let query = if self.query.is_empty() { "Search emoji".to_owned() } else { fonts.fit(style, &self.query, 224.0) };
        fonts.label(c, style, &query, 20.0, top + 14.0, if self.query.is_empty() { muted } else { ink });
        if self.searching {
            let width = if self.query.is_empty() { 0.0 } else { fonts.width(style, &query) };
            c.fill(fp::bounds(20.0 + width.min(222.0), top + 14.0, 1.0, style.line), ink);
        }
        if !self.query.is_empty() { label(c, "×", 252.0, 8.0, 28.0, 32.0, 18.0, muted); }
        for (target, x, y, w, h) in self.controls() {
            let down = self.pressed == Some(target);
            let inset = if !self.searching && matches!(target, Target::Letters | Target::Back) { 0.0 } else { 1.0 };
            match target {
                Target::Search | Target::Clear => {}
                Target::Result(i) => {
                    if down { c.round_rect(fp::bounds(x + 2.0, top + y + 2.0, w - 4.0, h - 4.0), 8.0 * fp::SCALE, pressed); }
                    let size = fp::px(30.0);
                    emoji::draw(c, self.visible()[i].glyph, fp::px(x + (w - 30.0) / 2.0), fp::px(top + y + 5.0), size, ink);
                }
                Target::Group(group) => {
                    if group == self.group && self.query.is_empty() {
                        c.round_rect(fp::bounds(x + 2.0, top + y + 4.0, w - 4.0, h - 8.0), 8.0 * fp::SCALE, field);
                    }
                    label(c, ICONS[group as usize], x, y, w, h, 18.0, ink);
                }
                Target::Back => {
                    c.round_rect(fp::bounds(x + inset, top + y + 1.0, w - 2.0 * inset, h - 2.0), 8.0 * fp::SCALE, if down { pressed } else { field });
                    super::delete_glyph(c, x + w / 2.0, top + y + h / 2.0, ink);
                }
                _ => {
                    let mut one = [0; 4];
                    let text = match target { Target::Previous => "‹", Target::Next => "›", Target::Letters => "ABC",
                        Target::Done => "Done", Target::Numbers => if self.numbers { "ABC" } else { "123" },
                        Target::Char(' ') => "space", Target::Char(ch) => ch.encode_utf8(&mut one), _ => "" };
                    c.round_rect(fp::bounds(x + inset, top + y + 1.0, w - 2.0 * inset, h - 2.0), 8.0 * fp::SCALE, if down { pressed } else { field });
                    let disabled = (target == Target::Previous && self.page == 0) ||
                        (target == Target::Next && (self.page + 1) * self.per_page() >= self.results.len());
                    label(c, text, x, y, w, h, if matches!(target, Target::Letters | Target::Done | Target::Numbers | Target::Char(' ')) { 13.0 } else { 18.0 }, if disabled { muted } else { ink });
                }
            }
        }
        if self.results.is_empty() { label(c, "No emoji found", 0.0, 46.0, WIDTH, 40.0, 14.0, muted); }
        if !self.searching && !self.results.is_empty() {
            let name = if self.query.is_empty() { NAMES[self.group as usize] } else { "Results" };
            let count = format!("{name}  ·  {} / {}", self.page + 1, self.results.len().div_ceil(self.per_page()));
            label(c, &count, 0.0, 166.0, WIDTH, 10.0, 10.0, muted);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn category_row_uses_letter_keyboard_margins_and_keeps_every_group_reachable() {
        let picker = Picker::default();
        let letters = super::super::keys(Page::Letters, false, true);
        let shift = letters.iter().find(|key| key.0 == Key::Shift).unwrap();
        let delete = letters.iter().find(|key| key.0 == Key::Back).unwrap();
        let row: Vec<_> = picker.controls().into_iter()
            .filter(|key| matches!(key.0, Target::Letters | Target::Back | Target::Group(_)))
            .collect();
        assert_eq!(row.len(), ICONS.len() + 2);
        assert_eq!((row[0].1, row[0].3), (shift.1, shift.3));
        assert_eq!((row.last().unwrap().1, row.last().unwrap().3), (delete.1, delete.3));
        let y = row[0].2 + row[0].4 / 2.0;
        assert_eq!(picker.hit(SIDE - 0.5, y), None);
        assert_eq!(picker.hit(WIDTH - SIDE + 0.5, y), None);
        for &(target, x, _, width, _) in &row {
            assert_eq!(picker.hit(x + width / 2.0, y), Some(target));
        }
        for pair in row.windows(2) {
            assert!((pair[0].1 + pair[0].3 - pair[1].1).abs() < 0.01);
        }
        for group in 0..=RECENT {
            assert!(row.iter().any(|key| key.0 == Target::Group(group)));
        }
    }

    #[test]
    fn search_browsing_and_selection_keep_the_query_out_of_app_text() {
        let mut picker = Picker::default();
        picker.open();
        picker.act(Target::Search);
        for ch in "heart".chars() { assert!(picker.search_key(Key::Typed(ch))); }
        assert!(picker.results.iter().any(|e| e.text == "❤️"));
        let index = picker.results.iter().position(|e| e.text == "❤️").unwrap();
        picker.page = index / picker.per_page();
        assert_eq!(picker.act(Target::Result(index % picker.per_page())), Some(Key::Emoji("❤️")));
        assert_eq!(picker.query, "heart");
        for ch in " red".chars() { assert!(picker.search_key(Key::Typed(ch))); }
        assert!(picker.search_key(Key::BackWord));
        assert_eq!(picker.query, "heart ");
        assert!(picker.results.iter().any(|e| e.text == "❤️"));
        picker.remember("❤️");
        picker.open();
        assert_eq!(picker.group, RECENT);
        assert_eq!(picker.visible()[0].text, "❤️");
        picker.act(Target::Search);
        picker.act(Target::Numbers);
        assert!(picker.controls().iter().any(|key| key.0 == Target::Char('1')));
        for ch in "100".chars() { picker.act(Target::Char(ch)); }
        assert!(picker.results.iter().any(|entry| entry.text == "💯"));
    }
}
