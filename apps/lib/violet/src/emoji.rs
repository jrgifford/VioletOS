//! The shared, lazy 12px color-emoji atlas. Its glyphs are drawn directly on Canvas.
use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::OnceLock;

use crate::{Canvas, Color, Rect};

#[derive(Clone, Copy, Debug)]
pub(crate) struct Entry {
    pub text: &'static str,
    pub name: &'static str,
    pub keywords: &'static str,
    pub group: u8,
    pub glyph: u16,
}

struct Atlas {
    entries: Vec<Entry>,
    lookup: HashMap<&'static str, u16>,
    offsets: &'static [u8],
    images: &'static [u8],
    max_bytes: usize,
}

fn u16_at(data: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(data.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(data: &[u8], at: usize) -> Option<usize> {
    Some(u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?) as usize)
}

impl Atlas {
    fn parse(data: &'static [u8]) -> Option<Self> {
        if data.get(..4)? != b"VEM1" { return None; }
        let count = u16_at(data, 4)? as usize;
        let glyphs = u16_at(data, 6)? as usize;
        let end = 12usize.checked_add(u32_at(data, 8)?)?;
        let records = data.get(12..end)?;
        let images_at = end.checked_add((glyphs + 1) * 4)?;
        let offsets = data.get(end..images_at)?;
        let images = data.get(images_at..)?;
        if u32_at(offsets, glyphs * 4)? != images.len() { return None; }
        let mut entries = Vec::new();
        let mut lookup = HashMap::with_capacity(count);
        let mut max_bytes = 0;
        let mut at = 0;
        for _ in 0..count {
            let glyph = u16_at(records, at)?;
            if glyph as usize >= glyphs { return None; }
            let group = *records.get(at + 2)?;
            let size = *records.get(at + 3)? as usize;
            let name_size = u16_at(records, at + 4)? as usize;
            let words_size = u16_at(records, at + 6)? as usize;
            at += 8;
            let text = std::str::from_utf8(records.get(at..at + size)?).ok()?;
            at += size;
            let name = std::str::from_utf8(records.get(at..at + name_size)?).ok()?;
            at += name_size;
            let keywords = std::str::from_utf8(records.get(at..at + words_size)?).ok()?;
            at += words_size;
            if text.is_empty() || lookup.insert(text, glyph).is_some() { return None; }
            max_bytes = max_bytes.max(text.len());
            if group < 9 { entries.push(Entry { text, name, keywords, group, glyph }); }
        }
        if at != records.len() { return None; }
        Some(Self { entries, lookup, offsets, images, max_bytes })
    }

    fn bitmap(&self, glyph: u16) -> Option<(&[u8], &[u8])> {
        let at = glyph as usize * 4;
        let record = self.images.get(u32_at(self.offsets, at)?..u32_at(self.offsets, at + 4)?)?;
        let palette_end = 1 + *record.first()? as usize * 3;
        let palette = record.get(1..palette_end)?;
        let pixels = record.get(palette_end..)?;
        (pixels.len() == 144).then_some((palette, pixels))
    }

    fn prefix(&self, text: &str) -> Option<(usize, u16)> {
        let mut best = None;
        for (at, ch) in text.char_indices() {
            let end = at + ch.len_utf8();
            if end > self.max_bytes { break; }
            if let Some(&glyph) = self.lookup.get(&text[..end]) {
                if !text[end..].starts_with('\u{fe0e}') { best = Some((end, glyph)); }
            }
        }
        best
    }
}

fn atlas() -> Option<&'static Atlas> {
    static DATA: OnceLock<Option<Cow<'static, [u8]>>> = OnceLock::new();
    static ATLAS: OnceLock<Option<Atlas>> = OnceLock::new();
    ATLAS.get_or_init(|| {
        let data = DATA.get_or_init(|| {
            #[cfg(all(feature = "image-fonts", not(test)))]
            { std::fs::read("/etc/fonts/emoji/emoji.bin").ok().map(Cow::Owned) }
            #[cfg(any(not(feature = "image-fonts"), test))]
            { Some(Cow::Borrowed(include_bytes!("../fonts/emoji/emoji.bin"))) }
        }).as_ref()?;
        Atlas::parse(data)
    }).as_ref()
}

pub(crate) fn available() -> bool { atlas().is_some() }

pub(crate) fn entries() -> &'static [Entry] {
    atlas().map_or(&[], |a| &a.entries)
}

/// An emoji is one square in a text run, including its supported ZWJ/flag/tone sequences.
pub(crate) enum Unit { Text(char), Emoji(u16) }

pub(crate) fn prefix(text: &str) -> Option<(usize, u16)> {
    let ch = text.chars().next()?;
    let next = &text[ch.len_utf8()..];
    let possible = matches!(ch, '\u{2300}'..='\u{27ff}' | '\u{2b00}'..='\u{2bff}' |
        '\u{1f000}'..='\u{1faff}') || next.starts_with(['\u{fe0f}', '\u{200d}', '\u{20e3}']);
    if possible { atlas().and_then(|a| a.prefix(text)) } else { None }
}

pub(crate) fn units(mut text: &str) -> impl Iterator<Item = Unit> + '_ {
    std::iter::from_fn(move || loop {
        let ch = text.chars().next()?;
        let end = ch.len_utf8();
        if let Some((end, glyph)) = prefix(text) {
            text = &text[end..];
            return Some(Unit::Emoji(glyph));
        }
        text = &text[end..];
        if !matches!(ch, '\u{fe0e}' | '\u{fe0f}' | '\u{200d}' | '\u{e0020}'..='\u{e007f}') {
            return Some(Unit::Text(ch));
        }
    })
}

/// Remove a complete supported emoji sequence, otherwise the last character.
pub(crate) fn pop(text: &mut String) -> bool {
    let Some(last) = text.chars().next_back() else { return false };
    if !last.is_ascii() {
        if let Some(atlas) = atlas() {
            let mut first = None;
            for (at, _) in text.char_indices().rev() {
                if text.len() - at > atlas.max_bytes { break; }
                if atlas.lookup.contains_key(&text[at..]) { first = Some(at); }
            }
            if let Some(at) = first { text.truncate(at); return true; }
        }
    }
    text.pop().is_some()
}

/// Draw the native pixels with nearest-neighbor scaling and the same clipping as text.
pub(crate) fn draw(c: &mut Canvas, glyph: u16, x: i32, top: i32, size: i32, ink: Color) {
    if size <= 0 || !Rect::new(x, top, x + size, top + size).touches(c.clip()) { return; }
    let Some((palette, pixels)) = atlas().and_then(|a| a.bitmap(glyph)) else { return };
    let opacity = (ink >> 24) as u8;
    for (i, &index) in pixels.iter().enumerate() {
        if index == 0 { continue; }
        let at = (index as usize - 1) * 3;
        let Some(rgb) = palette.get(at..at + 3) else { continue };
        let color = 0xff00_0000 | (rgb[0] as u32) << 16 | (rgb[1] as u32) << 8 | rgb[2] as u32;
        let (col, row) = ((i % 12) as i32, (i / 12) as i32);
        let rect = Rect::new(x + col * size / 12, top + row * size / 12,
                            x + (col + 1) * size / 12, top + (row + 1) * size / 12);
        if opacity == 0 || opacity == 255 {
            c.fill(rect, color);
        } else {
            for y in rect.y0..rect.y1 { c.blend_span8(y, rect.x0, rect.x1, color, opacity); }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pinned_atlas_has_every_unicode_17_keyboard_emoji() {
        let atlas = atlas().unwrap();
        assert_eq!(atlas.entries.len(), 3944);
        for e in &atlas.entries {
            let (palette, pixels) = atlas.bitmap(e.glyph).unwrap();
            assert!(pixels.iter().any(|&p| p != 0));
            assert!(pixels.iter().all(|&p| p as usize <= palette.len() / 3));
            assert!(!e.name.is_empty());
            assert_eq!(prefix(e.text), Some((e.text.len(), e.glyph)));
            let mut text = format!("a{}", e.text);
            assert!(pop(&mut text));
            assert_eq!(text, "a");
        }
        for s in ["😀", "👍🏽", "🇺🇸", "1️⃣", "👨‍👩‍👧‍👦", "❤️"] {
            assert!(matches!(units(s).collect::<Vec<_>>().as_slice(), [Unit::Emoji(_)]), "{s}");
            let mut text = format!("a{s}");
            assert!(pop(&mut text));
            assert_eq!(text, "a");
        }
        assert!(matches!(units("©©️⚙︎").collect::<Vec<_>>().as_slice(),
            [Unit::Text('©'), Unit::Emoji(_), Unit::Text('⚙')]));
    }
}
