//! Text in the Go fonts (BSD licence, fonts/LICENSE), rasterized by fontdue.
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use crate::canvas::{Canvas, Color};
use crate::emoji::{self, Unit};

struct Glyph {
    metrics: fontdue::Metrics,
    coverage: Vec<u8>,
}

const MAX_GLYPH_CACHE: usize = 4096;
const MAX_ADVANCE_CACHE: usize = 4096;

/// Byte ends of text characters and complete supported emoji, for fields that wrap inside words.
pub fn cluster_ends(text: &str) -> impl Iterator<Item = usize> + '_ {
    let mut at = 0;
    std::iter::from_fn(move || {
        let rest = &text[at..];
        let first = rest.chars().next()?;
        let size = emoji::prefix(rest).map_or(first.len_utf8(), |(size, _)| size);
        at += size;
        if text[at..].starts_with(['\u{fe0e}', '\u{fe0f}']) { at += 3; }
        Some(at)
    })
}

/// One font file, parsed when text in it is first drawn (parsing every outline took most of
/// an application's start: `start:` in the log), and its rasterized glyphs.
pub(crate) struct Family {
    load: Box<dyn Fn() -> std::borrow::Cow<'static, [u8]>>,
    parsed: std::cell::OnceCell<fontdue::Font>,
    cache: RefCell<HashMap<(char, u32), Rc<Glyph>>>,
    advances: RefCell<HashMap<(char, u32), f32>>,
}

impl Family {
    fn font(&self) -> &fontdue::Font {
        self.parsed.get_or_init(|| {
            let bytes = (self.load)();
            fontdue::Font::from_bytes(&*bytes, fontdue::FontSettings::default()).expect("font")
        })
    }
}

/// The three weights, loaded once.
#[derive(Clone)]
pub struct Fonts {
    regular: Rc<Family>,
    medium: Rc<Family>,
    bold: Rc<Family>,
}

/// The family of a named font file, one for the whole application (the Faceplate faces and the
/// keyboard's fonts are the same files: they were parsed twice), parsed on first use.
pub(crate) fn family_named(key: &'static str, load: impl Fn() -> std::borrow::Cow<'static, [u8]> + 'static) -> Rc<Family> {
    thread_local! {
        static FAMILIES: RefCell<HashMap<&'static str, Rc<Family>>> = RefCell::new(HashMap::new());
    }
    FAMILIES.with(|all| {
        all.borrow_mut()
            .entry(key)
            .or_insert_with(|| Rc::new(Family {
                load: Box::new(load),
                parsed: Default::default(),
                cache: RefCell::new(HashMap::new()),
                advances: RefCell::new(HashMap::new()),
            }))
            .clone()
    })
}

// Image builds ship one copy of each font in /etc. Standalone SDK clients still embed theirs.
macro_rules! family_file {
    ($name:literal) => {{
        #[cfg(feature = "image-fonts")]
        let loaded = family_named(concat!("/etc/fonts/", $name), || {
            std::borrow::Cow::Owned(std::fs::read(concat!("/etc/fonts/", $name)).expect(concat!("missing ", $name)))
        });
        #[cfg(not(feature = "image-fonts"))]
        let loaded = family_named(concat!("/etc/fonts/", $name), || std::borrow::Cow::Borrowed(&include_bytes!(concat!("../fonts/", $name))[..]));
        loaded
    }};
}

impl Fonts {
    pub fn load() -> Fonts {
        crate::frame::start_mark("old fonts begin");
        let me = Fonts {
            regular: family_file!("Go-Regular.ttf"),
            medium: family_file!("Go-Medium.ttf"),
            bold: family_file!("Go-Bold.ttf"),
        };
        crate::frame::start_mark("old fonts");
        me
    }
    pub fn faceplate() -> Fonts {
        let medium=family_file!("faceplate/Inter-Medium.ttf");
        Fonts{regular:family_file!("faceplate/Inter-Regular.ttf"),medium:medium.clone(),bold:medium}
    }
    /// The browser uses regular for its toolbar and bold for emphasis.
    /// Share the regular family wherever UI helpers ask for medium.
    pub fn regular_and_bold() -> Fonts {
        let regular = family_file!("Go-Regular.ttf");
        Fonts {
            medium: regular.clone(),
            regular,
            bold: family_file!("Go-Bold.ttf"),
        }
    }

    pub fn regular(&self, size: f32) -> Face {
        Face { family: self.regular.clone(), size }
    }
    pub fn medium(&self, size: f32) -> Face {
        Face { family: self.medium.clone(), size }
    }
    pub fn bold(&self, size: f32) -> Face {
        Face { family: self.bold.clone(), size }
    }
}

/// A font at a pixel size.
#[derive(Clone)]
pub struct Face {
    family: Rc<Family>,
    size: f32,
}

impl Face {
    /// A named font file's face, shared and parsed on first use (`family_named`).
    pub(crate) fn named(key: &'static str, load: impl Fn() -> std::borrow::Cow<'static, [u8]> + 'static) -> Face {
        Face { family: family_named(key, load), size: 1.0 }
    }

    pub(crate) fn resized(&self, size: f32) -> Face {
        Face { family: self.family.clone(), size }
    }

    fn advance(&self, ch: char) -> f32 {
        let key = (ch, (self.size * 4.0) as u32);
        if let Some(&adv) = self.family.advances.borrow().get(&key) {
            return adv;
        }
        let adv = self.family.font().metrics(ch, self.size).advance_width;
        let mut map = self.family.advances.borrow_mut();
        if map.len() >= MAX_ADVANCE_CACHE {
            map.clear();
        }
        map.insert(key, adv);
        adv
    }

    fn glyph(&self, ch: char) -> Rc<Glyph> {
        let key = (ch, (self.size * 4.0) as u32);
        if let Some(g) = self.family.cache.borrow().get(&key) {
            return g.clone();
        }
        let (metrics, coverage) = self.family.font().rasterize(ch, self.size);
        let adv = metrics.advance_width;
        let g = Rc::new(Glyph { metrics, coverage });
        let mut cache = self.family.cache.borrow_mut();
        if cache.len() >= MAX_GLYPH_CACHE {
            cache.clear();
        }
        cache.insert(key, g.clone());
        drop(cache);
        let mut advs = self.family.advances.borrow_mut();
        if advs.len() >= MAX_ADVANCE_CACHE {
            advs.clear();
        }
        advs.insert(key, adv);
        g
    }

    pub fn size(&self) -> f32 {
        self.size
    }

    pub fn ascent(&self) -> i32 {
        self.family.font().horizontal_line_metrics(self.size).map_or(self.size * 0.8, |m| m.ascent).round() as i32
    }
    pub fn descent(&self) -> i32 {
        self.family.font().horizontal_line_metrics(self.size).map_or(-self.size * 0.2, |m| m.descent).round() as i32
    }

    /// Ascent and descent (both positive) at this size, not rounded.
    pub fn line_metrics(&self) -> (f32, f32) {
        self.family.font().horizontal_line_metrics(self.size).map_or((self.size * 0.8, self.size * 0.2), |m| (m.ascent, -m.descent))
    }

    /// Draw s with its baseline at y; returns the x where it ended.
    pub fn draw(&self, c: &mut Canvas, s: &str, x: i32, y: i32, color: Color) -> i32 {
        self.draw_run(c, s, x, y, color, 0.0, false)
    }

    pub(crate) fn draw_run(&self, c: &mut Canvas, s: &str, x: i32, y: i32, color: Color, tracking: f32, kern: bool) -> i32 {
        let mut previous = None;
        let mut pen = x as f32;
        let clip = c.clip();
        // A line wholly above or below the clip only needs its advance.
        let (top, bottom) = (y - (self.size * 1.5) as i32, y + (self.size * 0.6) as i32 + 1);
        let visible = bottom > clip.y0 && top < clip.y1;
        for unit in emoji::units(s) {
            let ch = match unit {
                Unit::Emoji(glyph) => {
                    if visible {
                        let size = self.size.round() as i32;
                        emoji::draw(c, glyph, pen.round() as i32, y - (size * 11 / 12), size, color);
                    }
                    pen += self.size + tracking;
                    previous = None;
                    continue;
                }
                Unit::Text(ch) => ch,
            };
            if kern {
                if let Some(last) = previous {
                    pen += self.family.font().horizontal_kern(last, ch, self.size).unwrap_or(0.0);
                }
            }
            previous = Some(ch);
            if !visible {
                pen += self.advance(ch) + tracking;
                continue;
            }
            let g = self.glyph(ch);
            let m = &g.metrics;
            let gx = (pen + m.xmin as f32).round() as i32;
            let gy = y - m.ymin - m.height as i32;
            let r = crate::canvas::Rect::new(gx, gy, gx + m.width as i32, gy + m.height as i32);
            if r.touches(clip) {
                for row in 0..m.height {
                    c.blend_row(gx, gy + row as i32, &g.coverage[row * m.width..(row + 1) * m.width], color);
                }
            }
            pen += m.advance_width + tracking;
        }
        pen.round() as i32
    }

    pub(crate) fn tracked_width(&self, s: &str, tracking: f32) -> f32 {
        let mut previous = None;
        emoji::units(s).map(|unit| {
            match unit {
                Unit::Emoji(_) => { previous = None; self.size + tracking }
                Unit::Text(ch) => {
                    let kern = previous.and_then(|last| self.family.font().horizontal_kern(last, ch, self.size)).unwrap_or(0.0);
                    previous = Some(ch);
                    self.advance(ch) + tracking + kern
                }
            }
        }).sum()
    }

    pub fn width(&self, s: &str) -> i32 {
        emoji::units(s).map(|unit| match unit {
            Unit::Emoji(_) => self.size,
            Unit::Text(ch) => self.advance(ch),
        }).sum::<f32>().round() as i32
    }

    /// Draw s centred between x0 and x1.
    pub fn centered(&self, c: &mut Canvas, s: &str, x0: i32, x1: i32, y: i32, color: Color) {
        self.draw(c, s, x0 + (x1 - x0 - self.width(s)) / 2, y, color);
    }

    /// Shorten s with an ellipsis until it fits in width pixels.
    pub fn fit(&self, s: &str, width: i32) -> String {
        if self.width(s) <= width {
            return s.to_string();
        }
        let mut text = s.to_string();
        while emoji::pop(&mut text) && !text.is_empty() {
            let t = text.trim_end().to_string() + "…";
            if self.width(&t) <= width {
                return t;
            }
        }
        "…".to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Rect;

    #[test]
    fn color_sequences_have_one_advance_and_respect_the_clip() {
        let face = Fonts::load().regular(48.0);
        let value = "A👨‍👩‍👧‍👦❤️";
        let advance = face.width("A") + 96;
        assert_eq!(face.width(value), advance);
        let mut canvas = Canvas::new(240, 100);
        canvas.fill(canvas.bounds(), 0xfff0_f0f0);
        canvas.set_clip(Rect::new(20, 0, 220, 100));
        assert_eq!(face.draw(&mut canvas, value, 0, 60, 0xff00_0000), advance);
        let mut colors = std::collections::HashSet::new();
        for y in 0..100 {
            for x in 0..240 {
                if !(20..220).contains(&x) { assert_eq!(canvas.get(x, y), 0xfff0_f0f0); }
                else { colors.insert(canvas.get(x, y)); }
            }
        }
        assert!(colors.len() > 8);
        assert_eq!(face.fit("A👨‍👩‍👧‍👦❤️", face.width("A…")), "A…");
    }
}
