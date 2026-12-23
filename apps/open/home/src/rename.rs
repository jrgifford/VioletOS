//! (9 Dec) Rename, from the hold menu (faceplate os/appsheets.js `renameSheet`, reference
//! owner-rename): a white page from the bottom with the keyboard: "Rename <name>" (17/22,
//! centred, 48 from the top), under it 40 down the line "The name on its tile and everywhere in
//! the system." in the soft ink, the field (8 in, 56 high, radius 19, #E8E8E8 while it is typed
//! in, the name 24 in, all of it chosen at first), and at the foot, 24 over the keyboard, Save
//! (black) and Cancel (grey), 63 high, 4 apart. Save (or the keyboard's done) keeps the name in
//! Home's layout (`names`); the tile shows it.
//!
//! What it costs: Home as it stood is kept under it while it rises and falls; at rest a letter
//! redraws the field alone, a key the keys alone, the keyboard its own tray.
use std::time::Instant;

use violet::faceplate::{self as fp, spring::Glide, studio as st, Typography};
use violet::keyboard::{Key, Keyboard};
use violet::{Canvas, Fonts, Rect, H, W};

const SAY: &str = "The name on its tile and everywhere in the system.";
/// (os/appsheets.js: `maxlength="24"`)
pub const MAX: usize = 24;
const FIELD_Y: f32 = 182.0;
const FIELD_H: f32 = 56.0;
const SAVE_Y: f32 = 422.0;
const CANCEL_Y: f32 = 489.0;
const KEY_H: f32 = 63.0;
/// the selection's tone (the browser's, as the reference has it)
const CHOSEN: u32 = 0xFFA0D4E7;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Hit {
    Save,
    Cancel,
}

/// What the sheet asks of Home after a touch or a key.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Done {
    Nothing,
    Saved,
    Cancelled,
}

pub struct Rename {
    pub id: String,
    /// its own name (a name equal to it is forgotten)
    pub title: String,
    /// the name shown when it opened
    pub shown: String,
    pub text: String,
    /// all of the name is chosen (the first letter replaces it)
    chosen: bool,
    pub keyboard: Keyboard,
    pub pressed: Option<Hit>,
    pub y: Glide,
    pub closing: bool,
    /// Home as it stood under it
    pub under: Canvas,
    pub drawn: Instant,
}

fn key(y: f32) -> Rect {
    st::rect(st::EDGE, y, 360.0 - 2.0 * st::EDGE, KEY_H)
}

fn field() -> Rect {
    st::rect(st::EDGE, FIELD_Y, 360.0 - 2.0 * st::EDGE, FIELD_H)
}

impl Rename {
    pub fn open(id: &str, title: &str, shown: &str, under: Canvas, now: Instant) -> Rename {
        let mut y = Glide::at(1.0);
        y.to(0.0, true, 0.0, now);
        let mut keyboard = Keyboard::with_action("done");
        keyboard.show();
        Rename {
            id: id.to_string(),
            title: title.to_string(),
            shown: shown.to_string(),
            text: shown.to_string(),
            chosen: true,
            keyboard,
            pressed: None,
            y,
            closing: false,
            under,
            drawn: now,
        }
    }

    pub fn close(&mut self, now: Instant) {
        self.closing = true;
        self.pressed = None;
        self.y.to(1.0, false, 0.0, now);
        self.keyboard.hide();
    }

    pub fn moving(&self) -> bool {
        self.y.moving() || self.keyboard.moving()
    }

    pub fn gone(&self) -> bool {
        self.closing && !self.moving()
    }

    /// How far below its place the page is (device px).
    fn drop_px(&self) -> i32 {
        (self.y.value.clamp(0.0, 1.0) * H as f32).round() as i32
    }

    pub fn hit(&self, x: i32, y: i32) -> Option<Hit> {
        if key(SAVE_Y).contains(x, y) {
            Some(Hit::Save)
        } else if key(CANCEL_Y).contains(x, y) {
            Some(Hit::Cancel)
        } else {
            None
        }
    }

    /// On the keyboard.
    pub fn on_keys(&self, y: i32) -> bool {
        y >= violet::keyboard::TOP
    }

    /// Keys typed: the name changes (the first replaces a name all chosen); done saves.
    pub fn typed(&mut self, keys: Vec<Key>) -> (bool, Done) {
        let mut changed = false;
        for k in keys {
            if self.keyboard.emoji_search_input(k) { changed = true; continue; }
            match k {
                Key::Go => return (changed, Done::Saved),
                Key::Back if self.chosen => {
                    self.chosen = false;
                    self.text.clear();
                    changed = true;
                }
                Key::Char(_) | Key::Typed(_) | Key::Emoji(_) | Key::Space if self.chosen => {
                    self.chosen = false;
                    self.text.clear();
                    changed |= self.keyboard.press(k, &mut self.text, MAX);
                    changed = true;
                }
                k => changed |= self.keyboard.press(k, &mut self.text, MAX),
            }
        }
        (changed, Done::Nothing)
    }

    /// The area a key typed redraws: the field.
    pub fn field_area() -> Rect {
        field().inset(-2)
    }

    /// The area a key pressed redraws: Save and Cancel.
    pub fn keys_area() -> Rect {
        key(SAVE_Y).union(key(CANCEL_Y))
    }

    /// The keyboard's area.
    pub fn keyboard_area() -> Rect {
        Rect::new(0, violet::keyboard::TOP - fp::px(64.0), W as i32, H as i32)
    }

    /// One frame of it, in `area`: Home as it stood above the page while it rises or falls, the
    /// page, the keyboard.
    pub fn draw(&self, c: &mut Canvas, f: &Typography, fonts: &Fonts, area: Rect) {
        let area = area.intersect(c.bounds());
        if area.is_empty() {
            return;
        }
        c.reset_clip();
        let dy = self.drop_px();
        // Home above the page
        if dy > area.y0 {
            let y1 = dy.min(area.y1);
            for y in area.y0..y1 {
                let row = y as usize * c.w;
                c.px[row + area.x0 as usize..row + area.x1 as usize].copy_from_slice(&self.under.px[row + area.x0 as usize..row + area.x1 as usize]);
            }
        }
        c.set_clip(area);
        c.fill(Rect::new(0, dy, W as i32, H as i32), st::GROUND);
        c.shifted(dy, |c| self.page(c, f));
        if self.keyboard.in_view() {
            // (the light dress, #E8E8E8 with white keys, as the reference has it under this sheet:
            // the keyboard's `draw_dark` is that dress in Studio)
            // (Studio: the rename card is white, its keyboard the light one; the dark one is the agent's)
            if violet::faceplate::studio::on() { self.keyboard.draw(c, fonts) } else { self.keyboard.draw_dark(c, fonts) }
        }
        c.reset_clip();
    }

    fn page(&self, c: &mut Canvas, f: &Typography) {
        // (text is given where it stands now: `Canvas::shifted`)
        let o = c.shift_y() as f32 / fp::SCALE;
        let title = format!("Rename {}", self.shown);
        let style = fp::Style { size: 17.0, line: 22.0, tracking_em: -0.005, ..fp::t().title };
        let tw = f.width(style, &title);
        f.label(c, style, &title, ((360.0 - tw) / 2.0).round(), st::NAME_TOP + o, st::INK);
        // the line, centred, in as many lines as 32 in from each side leaves
        let say = st::text_style();
        let mut lines: Vec<String> = Vec::new();
        for word in SAY.split(' ') {
            match lines.last_mut() {
                Some(l) if f.width(say, &format!("{l} {word}")) <= 360.0 - 2.0 * st::IN => {
                    l.push(' ');
                    l.push_str(word);
                }
                _ => lines.push(word.to_string()),
            }
        }
        let top = st::NAME_TOP + 22.0 + 40.0;
        for (k, l) in lines.iter().enumerate() {
            let w = f.width(say, l);
            f.label(c, say, l, ((360.0 - w) / 2.0).round(), top + 20.0 * k as f32 + o, st::SOFT);
        }
        // the field, typed in
        let fr = field();
        c.round_rect(fr.offset(0, c.shift_y()), st::KEY_RADIUS * fp::SCALE, st::FIELD);
        let (x, ty) = (st::EDGE + 24.0, FIELD_Y + (FIELD_H - 20.0) / 2.0);
        let tw = f.width(say, &self.text);
        if self.chosen && !self.text.is_empty() {
            // (the browser's selection: the glyphs' own height, 17 of the 20)
            c.fill(fp::bounds(x, ty + 2.0, tw, 17.0).offset(0, c.shift_y()), CHOSEN);
        }
        f.label(c, say, &self.text, x, ty + o, st::INK);
        if !self.chosen {
            c.fill(fp::bounds(x + tw + 1.0, ty, 2.0 / fp::SCALE * 2.0, 20.0).offset(0, c.shift_y()), st::INK);
        }
        let word = fp::Style { size: 15.0, line: 20.0, tracking_em: -0.0075, ..fp::t().body };
        for (y, hit, label, dark) in [(SAVE_Y, Hit::Save, "Save", true), (CANCEL_Y, Hit::Cancel, "Cancel", false)] {
            let pressed = self.pressed == Some(hit);
            let fill = match (dark, pressed) {
                (true, false) => st::KEY,
                (true, true) => st::KEY_PRESSED,
                (false, false) => st::TILE,
                (false, true) => st::PRESSED,
            };
            c.round_rect(key(y).offset(0, c.shift_y()), st::KEY_RADIUS * fp::SCALE, fill);
            f.label_mid(c, word, label, st::EDGE, 360.0 - st::EDGE, y + 21.5 + o, if dark { st::ON_KEY } else { st::INK });
        }
    }
}
