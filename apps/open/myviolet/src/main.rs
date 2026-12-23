//! My Violet in Studio (faceplate os/apps/myviolet.js and os/appsheets.js, 8 Dec; the pictures
//! owner-myviolet, owner-myviolet-page, owner-rename and owner-open-source): the applications
//! you made with Violet, laid out as Missions is. The page's name, one thin figure (how many you
//! made) and what it counts, then your applications as rows (the rough picture, the name, how it
//! stands), the black "Build with Violet" key with the agent's ring, and the places Yours and
//! Open source at the foot in one grey container with a white tile that slides on a spring.
//! What scrolls runs on under the foot and the ground comes in over its last (fp::studio::foot_edge, head_edge).
//!
//! A row opens the application's own page from the right (the one movement, as Missions'
//! pages; back with the round key or the finger from the left edge): its picture large, its
//! name, when it was made, its line, three facts (size, what it uses, its source), then what
//! can be done (Rename, Open source or Make it private, Put it on Home or Take it off Home) and
//! the black key that opens it. Rename and Open source are sheets from the bottom (the sheet's
//! glide; down again with their second key or the finger from their top).
//!
//! The Store's Mine kind hands a row here (/tmp/.faceplate-mine): its page is shown at once,
//! and its back key goes back to the Store.
//!
//! Drawn once per change: a frame is drawn only while something moves (a scroll, the thumb, a
//! page or sheet on its way, the keyboard), and the agent's ring and a picture's boil in their
//! own boxes only.
mod mine;

use mine::{State, MINE};
use std::time::{Duration, Instant};
use violet::{
    device::{self, TOUCH_DOWN, TOUCH_MOVE, TOUCH_UP},
    faceplate::{
        self as fp,
        parts,
        ring::{self, Mode},
        scroll::{self, Scroller},
        spring::{project, rubberband, Glide, Motion, Tracker},
        studio::{self, GROUND, INK, PRESSED, TILE},
        tokens::{gesture, spring},
        Hold, Style, Typography, SCALE,
    },
    keyboard::{self, Key, Keyboard},
    Canvas, Color, Fonts, Rect, Screen,
};

const PLACES: [&str; 2] = ["Yours", "Open source"];
/// (9 Dec, faceplate interactions.foot: every foot 12 from the sides and 12 from the bottom) My
/// Violet's page, its keys and its places 12 in from the sides; the places 12 over the bottom edge.
const SIDE: f32 = 12.0;
/// The places' container: 56 high, 12 over the bottom edge; what scrolls stands above it.
const FOOT: f32 = 800.0 - 12.0 - studio::PLACES_H;
const KEY_H: f32 = 63.0;
/// A page's keys: their foot 12 over the bottom edge (or over the keyboard), a seam apart.
const KEYS_FOOT: f32 = 12.0;
/// The scroll's padding at its foot.
const PAD_FOOT: f32 = 56.0;
// Studio's translucent inks as they stand on the white and on a tile, mixed opaque (the canvas
// prints text in an opaque colour): black at 56 % and 44 %.
const SOFT_ON_WHITE: Color = 0xFF707070;
const SOFT_ON_TILE: Color = 0xFF6A6A6A;
const FAINT_ON_WHITE: Color = 0xFF8F8F8F;
/// The pictures in the rows and on a page (`.mv-row fp-dots`: #3a3a3a).
const PIC_INK: Color = 0xFF3A3A3A;
/// The tag in a row ("Change": `.mv-tag`, #e2e2e2).
const TAG: Color = 0xFFE2E2E2;
const TAG_PRESSED: Color = 0xFFD6D6D6;
/// The words selected in the field (the browser's selection on the reference).
const SELECTION: Color = 0xFFA0D4E7;
/// A name is at most this long (`maxlength="24"`).
const NAME_MAX: usize = 24;
const LICENCES: [&str; 3] = ["MIT", "Apache 2.0", "GPL 3.0"];
const NOTICE: Duration = Duration::from_millis(2000);

/// The one plain size, 14/20 (as Missions sets it: -0.0095 lands the lines' ends where the
/// reference's variable Inter has them).
// (9 Dec, the owner: every first page's name at the Recorder's and Notes' height; faceplate c77c259 interactions.studioTitle)
const NAME_TOP: f32 = 60.0;

fn body() -> Style {
    Style { tracking_em: -0.0095, ..studio::text_style() }
}

/// A key's words, 15/20.
fn key_style() -> Style {
    Style { size: 15.0, line: 20.0, ..body() }
}

/// A page's name, 17/22.
fn title() -> Style {
    fp::t().title
}

/// The thin figures: the page's big one (64) and a fact's (22).
fn thin(size: f32, line: f32) -> Style {
    let tracking = if size >= 64.0 { -0.01 } else { -0.112 / size };
    Style { size, line, weight: 300, tracking_em: tracking, ..body() }
}

/// The figures are tabular: every digit in a cell of Inter's tabular width (0.5948 em).
fn tab_width(f: &Typography, style: Style, text: &str) -> f32 {
    let track = style.tracking_em * style.size;
    text.chars().map(|ch| if ch.is_ascii_digit() { 0.5948 * style.size + track } else { f.width(style, ch.encode_utf8(&mut [0; 4])) }).sum()
}

fn tab_label(cv: &mut Canvas, f: &Typography, style: Style, text: &str, x: f32, top: f32, ink: Color) {
    let track = style.tracking_em * style.size;
    let cell = 0.5948 * style.size;
    let mut at = x;
    for ch in text.chars() {
        let s = ch.encode_utf8(&mut [0; 4]).to_string();
        let w = f.width(style, &s);
        if ch.is_ascii_digit() {
            f.label(cv, style, &s, at + (cell + track - w) / 2.0, top, ink);
            at += cell + track;
        } else {
            f.label(cv, style, &s, at, top, ink);
            at += w;
        }
    }
}

/// Words broken into lines no wider than `w` (the browser's greedy break at spaces; two points
/// of room, as the static Inter here sets a line a point or two wider than the reference's).
fn wrap(f: &Typography, style: Style, text: &str, w: f32) -> Vec<String> {
    let w = w + 2.0;
    let mut lines = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        let trial = if line.is_empty() { word.to_string() } else { format!("{line} {word}") };
        if !line.is_empty() && f.width(style, &trial) > w {
            lines.push(std::mem::replace(&mut line, word.to_string()));
        } else {
            line = trial;
        }
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

fn centred(cv: &mut Canvas, f: &Typography, style: Style, text: &str, top: f32, ink: Color) {
    let w = f.width(style, text);
    f.label(cv, style, text, ((360.0 - w) / 2.0).round(), top, ink);
}

/// What a touch can press.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Hit {
    Row(usize),
    Make,
    Back,
    Rename,
    Source,
    Home,
    Launch,
    Save,
    Cancel,
    Field,
    Licence,
    Publish,
    Private,
}

/// What is in front.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Scr {
    Main,
    Page(usize),
    Rename(usize),
    Source(usize),
}

impl Scr {
    /// A sheet comes from the bottom; a page from the right.
    fn sheet(self) -> bool {
        matches!(self, Scr::Rename(_) | Scr::Source(_))
    }
}

/// One thing laid out on a page, in points from the top of what scrolls.
enum Part {
    /// Words centred on the page.
    Centred(String, Style, f32, Color),
    /// The page's big thin figure.
    Figure(String, f32),
    /// A picture (its name, x, top, side).
    Picture(&'static str, f32, f32, f32),
    /// A grey tile with its words (a row of a list, a row with a tag, the line's box).
    Tile(Tile),
    /// The three facts, at `top`.
    Facts(f32, [(String, &'static str); 3]),
    /// A group's name.
    Group(&'static str, f32),
    /// A key that scrolls with the page (Build with Violet).
    Key(Key_),
    /// The field a name is typed in, at `top`.
    Field(f32),
}

struct Tile {
    top: f32,
    h: f32,
    /// A row's picture (48, 20 in) and its words 84 in; else the words 32 in.
    pic: Option<&'static str>,
    lines: Vec<(String, Color)>,
    /// The tag at its right ("Change").
    tag: Option<&'static str>,
    hit: Option<Hit>,
}

#[derive(Clone)]
struct Key_ {
    y: f32,
    word: String,
    dark: bool,
    ring: bool,
    hit: Hit,
}

struct Page {
    parts: Vec<Part>,
    height: f32,
    /// How much of the screen scrolls (down to the foot or the keys).
    view: f32,
    /// The keys standing at the foot.
    keys: Vec<Key_>,
    back: bool,
}

impl Page {
    fn max(&self) -> f32 {
        (self.height - self.view).max(0.0)
    }
}

struct Over {
    scr: Scr,
    scroll: Scroller,
}

/// A finger that came down on something.
#[derive(Default)]
struct Down {
    at: (f32, f32),
    in_list: bool,
    on_places: bool,
    on_keys: bool,
    moved: bool,
}

struct App {
    state: State,
    place: usize,
    thumb: Motion,
    lists: [Scroller; 2],
    stack: Vec<Over>,
    pressed: Option<Hit>,
    down: Option<Down>,
    /// The name being typed in the Rename sheet; all of it selected until a key is pressed.
    typed: String,
    selected: bool,
    keyboard: Keyboard,
    licence: usize,
    /// The page was asked for by the Store: its back key goes back there.
    from_store: bool,
    notice: Option<(String, String, parts::Dropping)>,
    began: Instant,
}

fn reduced() -> bool {
    fp::look().settings.is("reduce", "on")
}

/// The frame of a picture's film now: the still (frame 0) under reduced motion, else the drawing
/// once from when it appeared and then its boil, for as long as it is shown.
fn film_frame(name: &str, since: Instant) -> usize {
    if reduced() {
        return 0;
    }
    let Some((fps, frames, from, _)) = fp::marks::film(name) else { return 0 };
    let n = (since.elapsed().as_secs_f64() * fps) as usize;
    if n < frames || from >= frames { n.min(frames.saturating_sub(1)) } else { from + (n - from) % (frames - from) }
}

impl App {
    fn new() -> Self {
        App {
            state: State::read(),
            place: 0,
            thumb: Motion::at(0.0),
            lists: [Scroller::new(FOOT, 0.0), Scroller::new(FOOT, 0.0)],
            stack: Vec::new(),
            pressed: None,
            down: None,
            typed: String::new(),
            selected: false,
            keyboard: Keyboard::with_action("done"),
            licence: 0,
            from_store: false,
            notice: None,
            began: Instant::now(),
        }
    }

    fn scr(&self) -> Scr {
        self.stack.last().map_or(Scr::Main, |o| o.scr)
    }

    fn list(&mut self) -> &mut Scroller {
        match self.stack.last_mut() {
            Some(o) => &mut o.scroll,
            None => &mut self.lists[self.place],
        }
    }

    fn list_ref(&self) -> &Scroller {
        match self.stack.last() {
            Some(o) => &o.scroll,
            None => &self.lists[self.place],
        }
    }

    fn typing(&self) -> bool {
        matches!(self.scr(), Scr::Rename(_))
    }

    // ------------------------------------------------------------ the pages

    fn page(&self, f: &Typography, scr: Scr) -> Page {
        match scr {
            Scr::Main => self.main(f),
            Scr::Page(i) => self.app_page(f, i),
            Scr::Rename(i) => self.rename(f, i),
            Scr::Source(i) => self.source(f, i),
        }
    }

    /// Your applications, or those of them that are open source.
    fn main(&self, f: &Typography) -> Page {
        let yours = self.place == 0;
        let list: Vec<usize> = (0..MINE.len()).filter(|&i| yours || self.state.open(i)).collect();
        let mut parts = vec![
            Part::Centred(if yours { "My Violet" } else { "Open source" }.into(), title(), NAME_TOP, INK),
            Part::Figure(list.len().to_string(), 126.0),
        ];
        let say = if yours { format!("apps you made with Violet, {} of them open source", self.state.open_count()) } else { "of your apps are public on GitHub".into() };
        let mut y = 196.0;
        for line in wrap(f, body(), &say, 280.0) {
            parts.push(Part::Centred(line, body(), y, SOFT_ON_WHITE));
            y += 20.0;
        }
        y += 48.0;
        for (n, &i) in list.iter().enumerate() {
            if n > 0 {
                y += studio::gap();
            }
            let mut second = format!("Made {}", MINE[i].made);
            if self.state.on_home(i) {
                second += " \u{b7} on Home";
            }
            if self.state.open(i) {
                second += " \u{b7} open source";
            }
            parts.push(Part::Tile(Tile { top: y, h: studio::ROW_H, pic: Some(MINE[i].icon), lines: vec![(self.state.name(i).to_string(), INK), (second, SOFT_ON_TILE)], tag: None, hit: Some(Hit::Row(i)) }));
            y += studio::ROW_H;
        }
        if yours {
            y += 32.0;
            parts.push(Part::Key(Key_ { y, word: "Build with Violet".into(), dark: true, ring: true, hit: Hit::Make }));
            y += KEY_H;
        }
        Page { parts, height: y + PAD_FOOT, view: FOOT, keys: Vec::new(), back: false }
    }

    /// One of your applications on a page of its own.
    fn app_page(&self, f: &Typography, i: usize) -> Page {
        let a = &MINE[i];
        let (name, open, home) = (self.state.name(i).to_string(), self.state.open(i), self.state.on_home(i));
        let mut parts = vec![
            Part::Picture(a.icon, 132.0, 88.0, 96.0),
            Part::Centred(name.clone(), title(), 206.0, INK),
            Part::Centred(format!("Made with Violet on {}", a.made), body(), 230.0, SOFT_ON_WHITE),
        ];
        let lines = wrap(f, body(), a.line, 280.0);
        let h = 44.0 + 20.0 * lines.len() as f32;
        let mut y = 290.0;
        parts.push(Part::Tile(Tile { top: y, h, pic: None, lines: lines.into_iter().map(|l| (l, INK)).collect(), tag: None, hit: None }));
        y += h + studio::gap();
        parts.push(Part::Facts(y, [(a.size.into(), "size"), (a.uses.to_string(), "it uses"), (if open { "Open" } else { "Yours" }.into(), if open { "source" } else { "private" })]));
        y += 84.0 + 32.0;
        parts.push(Part::Group("What you can do", y));
        y += 30.0;
        let rows: [(String, String, Hit); 3] = [
            ("Rename".into(), name.clone(), Hit::Rename),
            (if open { "Make it private" } else { "Open source" }.into(), if open { format!("github.com/{}", self.state.repo(i)) } else { "Kept on this phone".into() }, Hit::Source),
            (if home { "Take it off Home" } else { "Put it on Home" }.into(), if home { "It stays here, in My Violet" } else { "A tile of its own" }.into(), Hit::Home),
        ];
        for (n, (first, second, hit)) in rows.into_iter().enumerate() {
            if n > 0 {
                y += studio::gap();
            }
            parts.push(Part::Tile(Tile { top: y, h: studio::ROW_H, pic: None, lines: vec![(first, INK), (second, SOFT_ON_TILE)], tag: None, hit: Some(hit) }));
            y += studio::ROW_H;
        }
        let key_y = 800.0 - KEYS_FOOT - KEY_H;
        Page { parts, height: y + PAD_FOOT, view: key_y, keys: vec![Key_ { y: key_y, word: format!("Open {name}"), dark: true, ring: false, hit: Hit::Launch }], back: true }
    }

    /// The name, what it says, and below it the parts of a sheet; its two keys at the foot.
    fn sheet(&self, f: &Typography, name: String, say: &str, first: (&str, Hit), second: (&str, Hit), typing: bool) -> (Vec<Part>, f32, Vec<Key_>) {
        let mut parts = vec![Part::Centred(name, title(), NAME_TOP, INK)];
        let mut y = 110.0;
        for line in wrap(f, body(), say, 280.0) {
            parts.push(Part::Centred(line, body(), y, SOFT_ON_WHITE));
            y += 20.0;
        }
        let foot = 800.0 - if typing { keyboard::HEIGHT } else { 0.0 } - KEYS_FOOT;
        let keys = vec![
            Key_ { y: foot - 2.0 * KEY_H - studio::gap(), word: first.0.into(), dark: true, ring: false, hit: first.1 },
            Key_ { y: foot - KEY_H, word: second.0.into(), dark: false, ring: false, hit: second.1 },
        ];
        (parts, y + 32.0, keys)
    }

    fn rename(&self, f: &Typography, i: usize) -> Page {
        let (mut parts, y, keys) = self.sheet(f, format!("Rename {}", self.state.name(i)), "The name on its tile and everywhere in the system.", ("Save", Hit::Save), ("Cancel", Hit::Cancel), true);
        parts.push(Part::Field(y));
        let view = keys[0].y;
        Page { parts, height: y + 56.0 + PAD_FOOT, view, keys, back: false }
    }

    fn source(&self, f: &Typography, i: usize) -> Page {
        let name = self.state.name(i).to_string();
        let repo = format!("github.com/{}", self.state.repo(i));
        let open = self.state.open(i);
        let (mut parts, mut y, keys) = if open {
            self.sheet(f, format!("{name} is open source"), "Its code is public on GitHub. Making it private takes the repository down; the app on your phone stays as it is.", ("Make it private", Hit::Private), ("Keep it open", Hit::Cancel), false)
        } else {
            self.sheet(f, format!("Open source {name}"), "Its code goes to a public repository on GitHub under your name. Anyone can read it and build on it; the app on your phone stays as it is.", ("Open source it", Hit::Publish), ("Not now", Hit::Cancel), false)
        };
        parts.push(Part::Tile(Tile { top: y, h: studio::ROW_H, pic: None, lines: vec![("Repository".into(), SOFT_ON_TILE), (repo, INK)], tag: None, hit: None }));
        y += studio::ROW_H;
        if !open {
            y += studio::gap();
            parts.push(Part::Tile(Tile { top: y, h: studio::ROW_H, pic: None, lines: vec![("Licence".into(), SOFT_ON_TILE), (LICENCES[self.licence].into(), INK)], tag: Some("Change"), hit: Some(Hit::Licence) }));
            y += studio::ROW_H;
        }
        let view = keys[0].y;
        Page { parts, height: y + PAD_FOOT, view, keys, back: false }
    }

    // ------------------------------------------------------------ drawing

    fn ring_t(&self) -> f64 {
        if reduced() { 0.0 } else { self.began.elapsed().as_secs_f64() }
    }

    fn draw(&self, cv: &mut Canvas, f: &Typography, old: &Fonts) {
        self.draw_scr(cv, f, old, self.scr(), self.list_ref().shown(), self.pressed);
    }

    /// The screen under the one in front, as it stands.
    fn draw_under(&self, cv: &mut Canvas, f: &Typography, old: &Fonts) {
        let n = self.stack.len();
        let (scr, off) = if n >= 2 { (self.stack[n - 2].scr, self.stack[n - 2].scroll.shown()) } else { (Scr::Main, self.lists[self.place].shown()) };
        self.draw_scr(cv, f, old, scr, off, None);
    }

    fn draw_scr(&self, cv: &mut Canvas, f: &Typography, old: &Fonts, scr: Scr, off: f32, pressed: Option<Hit>) {
        let p = self.page(f, scr);
        studio::page(cv);
        // (9 Dec, evening, the scroll edge: faceplate 3b48da0) what scrolls runs on under the foot to
        // the screen's bottom edge (never under the keyboard), the places and the keys float over it;
        // the ground comes in over its last, and under the status band once the page is scrolled
        let typing = matches!(scr, Scr::Rename(_));
        let clip = cv.clip();
        if typing {
            cv.set_clip(clip.intersect(Rect::new(0, 0, violet::W as i32, fp::px(p.view))));
        }
        let dy = -fp::px(off);
        let o = dy as f32 / SCALE;
        cv.shifted(dy, |cv| self.content(cv, f, &p, o, pressed, if typing { p.view } else { 800.0 }));
        cv.set_clip(clip);
        let (head, foot) = studio::edges(off, p.max());
        studio::head_edge(cv, 0.0, studio::HEAD_EDGE, head);
        studio::foot_edge(cv, p.view, foot);
        for k in &p.keys {
            self.key(cv, f, k, pressed == Some(k.hit));
        }
        if p.back {
            back_key(cv, pressed == Some(Hit::Back));
        }
        if scr == Scr::Main {
            places(cv, f, FOOT, &PLACES, self.thumb.value, self.place);
        }
        fp::home_indicator(cv);
        if matches!(scr, Scr::Rename(_)) {
            self.keyboard.draw(cv, old);
        }
        if let Some((heading, message, n)) = &self.notice {
            parts::notice(cv, f, heading, message, None, false, n.top());
        }
    }

    /// What scrolls, moved by `o` (whole device pixels, in points), down to `view`.
    fn content(&self, cv: &mut Canvas, f: &Typography, p: &Page, o: f32, pressed: Option<Hit>, view: f32) {
        let seen = |top: f32, h: f32| top + o < view && top + o + h > 0.0;
        for part in &p.parts {
            match part {
                Part::Centred(text, style, top, ink) if seen(*top, style.line) => centred(cv, f, *style, text, top + o, *ink),
                Part::Figure(value, top) if seen(*top, 64.0) => {
                    let style = thin(64.0, 64.0);
                    let w = tab_width(f, style, value);
                    tab_label(cv, f, style, value, ((360.0 - w) / 2.0).round(), top + o, INK);
                }
                Part::Picture(name, x, top, side) if seen(*top, *side) => {
                    fp::picture(cv, name, film_frame(name, self.began), *x, top + o, *side, (Hold::Grid, Hold::Grid), PIC_INK, None);
                }
                Part::Tile(t) if seen(t.top, t.h) => self.tile(cv, f, t, t.top + o, t.hit.is_some() && t.hit == pressed),
                Part::Facts(top, facts) if seen(*top, 84.0) => {
                    let w = (336.0 - 2.0 * studio::gap()) / 3.0;
                    for (n, (value, label)) in facts.iter().enumerate() {
                        let x = SIDE + n as f32 * (w + studio::gap());
                        studio::tile(cv, x, top + o, w, 84.0, TILE);
                        // (`.mv-facts b`: no tabular figures; the reference's rounded face is narrower
                        // than Inter, -0.06 em sets the words as wide as it does)
                        f.label(cv, Style { tracking_em: -0.06, ..thin(22.0, 28.0) }, value, x + 20.0, top + o + 18.0, INK);
                        f.label(cv, body(), label, x + 20.0, top + o + 46.0, SOFT_ON_TILE);
                    }
                }
                Part::Group(text, top) if seen(*top, 20.0) => f.label(cv, body(), text, SIDE + studio::IN, top + o, FAINT_ON_WHITE),
                Part::Key(k) if seen(k.y, KEY_H) => self.key(cv, f, &Key_ { y: k.y + o, ..k.clone() }, pressed == Some(k.hit)),
                Part::Field(top) if seen(*top, 56.0) => self.field(cv, f, top + o),
                _ => {}
            }
        }
    }

    fn tile(&self, cv: &mut Canvas, f: &Typography, t: &Tile, y: f32, pressed: bool) {
        studio::tile(cv, SIDE, y, 336.0, t.h, if pressed { PRESSED } else { TILE });
        let left = match t.pic {
            Some(name) => {
                // (9 Dec) a row's picture stands at rest, as `.mv-row fp-dots` does (it is not played)
                fp::picture(cv, name, 0, SIDE + 20.0, y + ((t.h - 48.0) / 2.0).round(), 48.0, (Hold::Grid, Hold::Grid), PIC_INK, None);
                SIDE + 84.0
            }
            None => SIDE + studio::IN,
        };
        let mut room = 348.0 - 22.0 - left;
        if let Some(tag) = t.tag {
            let style = Style { size: 13.0, ..body() };
            let w = f.width(style, tag) + 24.0;
            let (x, ty) = (348.0 - 22.0 - w, y + ((t.h - 28.0) / 2.0).round());
            cv.round_rect(studio::rect(x, ty, w, 28.0), 14.0 * SCALE, if pressed { TAG_PRESSED } else { TAG });
            f.label(cv, style, tag, x + 12.0, ty + 4.0, INK);
            room = x - 8.0 - left;
        }
        let top = y + ((t.h - 20.0 * t.lines.len() as f32) / 2.0).round();
        for (n, (text, ink)) in t.lines.iter().enumerate() {
            f.label(cv, body(), &f.fit(body(), text, room), left, top + 20.0 * n as f32, *ink);
        }
    }

    /// The field of the Rename sheet: what is typed, selected or with the caret after it.
    fn field(&self, cv: &mut Canvas, f: &Typography, y: f32) {
        cv.round_rect(studio::rect(SIDE, y, 336.0, 56.0), studio::KEY_RADIUS * SCALE, studio::FIELD);
        // (the words a point under the middle, as the browser sets an input's line)
        let (x, top) = (SIDE + 24.0, y + 19.0);
        let text = f.fit(body(), &self.typed, 296.0);
        let w = f.width(body(), &text);
        if self.selected && !text.is_empty() {
            cv.fill(studio::rect(x, top + 1.0, w + 1.0, 17.0), SELECTION);
        }
        f.label(cv, body(), &text, x, top, INK);
        if !self.selected || text.is_empty() {
            cv.fill(studio::rect(x + w + 0.5, top - 1.0, 1.5, 22.0), INK);
        }
    }

    /// A key: the dark one (with the agent's ring when it hands over to it) or a tile; its
    /// words 15/20, centred.
    fn key(&self, cv: &mut Canvas, f: &Typography, k: &Key_, pressed: bool) {
        let (fill, ink) = match (k.dark, pressed) {
            (true, false) => (studio::KEY, studio::ON_KEY),
            (true, true) => (studio::KEY_PRESSED, studio::ON_KEY),
            (false, false) => (TILE, INK),
            (false, true) => (PRESSED, INK),
        };
        cv.round_rect(studio::rect(SIDE, k.y, 336.0, KEY_H), studio::KEY_RADIUS * SCALE, fill);
        let tw = f.width(key_style(), &k.word);
        let mark = if k.ring { 38.0 } else { 0.0 };
        let left = SIDE + (336.0 - tw - mark) / 2.0;
        if k.ring {
            ring::draw(cv, left + 14.0, k.y + KEY_H / 2.0, 28.0, Mode::Hand, self.ring_t(), ink);
        }
        f.label(cv, key_style(), &k.word, left + mark, k.y + ((KEY_H - 20.0) / 2.0).round(), ink);
    }

    /// What moves by itself on the screen in front (the ring in its key, a picture's boil), in
    /// device pixels: only that is drawn again while nothing else moves.
    fn live_box(&self, f: &Typography) -> Option<Rect> {
        if reduced() {
            return None;
        }
        let p = self.page(f, self.scr());
        let off = self.list_ref().shown();
        let window = studio::rect(0.0, 0.0, 360.0, p.view);
        let mut out: Option<Rect> = None;
        let mut add = |r: Rect| {
            let r = r.intersect(window);
            if !r.is_empty() {
                out = Some(out.map_or(r, |o: Rect| o.union(r)));
            }
        };
        for part in &p.parts {
            match part {
                Part::Key(k) if k.ring => add(studio::rect(SIDE, k.y - off, 336.0, KEY_H)),
                Part::Picture(name, x, top, side) if fp::marks::film(name).is_some_and(|(_, n, _, _)| n > 1) => add(studio::rect(x - 4.0, top - off - 4.0, side + 8.0, side + 8.0)),
                _ => {}
            }
        }
        out
    }

    // ------------------------------------------------------------ touch

    fn hit(&self, f: &Typography, x: f32, y: f32) -> Option<(Hit, bool)> {
        let p = self.page(f, self.scr());
        if p.back && (x - 34.0).hypot(y - 62.0) <= 26.0 {
            return Some((Hit::Back, false));
        }
        for k in &p.keys {
            if (SIDE..348.0).contains(&x) && (k.y..k.y + KEY_H).contains(&y) {
                return Some((k.hit, false));
            }
        }
        if y >= p.view {
            return None;
        }
        let cy = y + self.list_ref().shown();
        if !(SIDE..348.0).contains(&x) {
            return None;
        }
        for part in &p.parts {
            match part {
                Part::Tile(t) if (t.top..t.top + t.h).contains(&cy) => return t.hit.map(|h| (h, true)),
                Part::Key(k) if (k.y..k.y + KEY_H).contains(&cy) => return Some((k.hit, true)),
                Part::Field(top) if (*top..top + 56.0).contains(&cy) => return Some((Hit::Field, true)),
                _ => {}
            }
        }
        None
    }

    fn thumb_at(x: f32) -> f32 {
        let cell = (336.0 - 8.0) / 2.0;
        (x - SIDE - 4.0 - cell / 2.0).clamp(0.0, cell) / cell
    }

    fn go_place(&mut self, place: usize) {
        if place != self.place {
            fp::feel::haptic("tick");
            self.place = place;
            self.lists[place].set(0.0);
        }
        self.thumb.to(place as f32, self.thumb.velocity);
    }

    fn touch(&mut self, f: &Typography, kind: u16, px: i32, py: i32, t_us: u64) -> Option<Ask> {
        let (x, y) = (px as f32 / SCALE, py as f32 / SCALE);
        let now = Instant::now();
        // the keyboard takes what lands on it
        if self.typing() {
            let on_keys = self.down.as_ref().map_or(kind == TOUCH_DOWN && py >= keyboard::TOP, |d| d.on_keys);
            if on_keys {
                if kind == TOUCH_DOWN {
                    self.down = Some(Down { on_keys: true, ..Down::default() });
                }
                let context = self.typed.clone();
                for key in self.keyboard.touch(kind, px, py, &context) {
                    if let Some(ask) = self.input(key) {
                        return Some(ask);
                    }
                }
                if kind == TOUCH_UP {
                    self.down = None;
                }
                return None;
            }
        }
        match kind {
            TOUCH_DOWN => {
                self.pressed = None;
                if self.scr() == Scr::Main && (FOOT..FOOT + studio::PLACES_H).contains(&y) && (SIDE..348.0).contains(&x) {
                    self.down = Some(Down { at: (x, y), on_places: true, ..Down::default() });
                    return None;
                }
                let hit = self.hit(f, x, y);
                let view = self.page(f, self.scr()).view;
                let in_list = y < view && !matches!(hit, Some((_, false)));
                let caught = in_list && self.list().down(y, t_us, now);
                if !caught {
                    self.pressed = hit.map(|h| h.0);
                }
                self.down = Some(Down { at: (x, y), in_list, ..Down::default() });
                None
            }
            TOUCH_MOVE => {
                let d = self.down.as_mut()?;
                let (dx, dy) = (x - d.at.0, y - d.at.1);
                if d.on_places {
                    if d.moved || dx.abs() >= 6.0 {
                        d.moved = true;
                        self.thumb.set(Self::thumb_at(x));
                    }
                    return None;
                }
                if d.in_list {
                    if self.list_ref().tracking() {
                        self.list().moved(y, t_us);
                    } else if dx.hypot(dy) > gesture::SLOP {
                        self.pressed = None;
                        self.list().moved(y, t_us);
                    } else {
                        self.list().sample(y, t_us);
                    }
                } else if let Some(h) = self.pressed {
                    if self.hit(f, x, y).map(|h| h.0) != Some(h) {
                        self.pressed = None;
                    }
                }
                None
            }
            TOUCH_UP => {
                let d = self.down.take()?;
                let pressed = self.pressed.take();
                if d.on_places {
                    let to = if d.moved { Self::thumb_at(x).round() as usize } else { studio::place_at(x, 2) };
                    self.go_place(to);
                    self.fit(f);
                    return None;
                }
                if d.in_list {
                    self.list().up(t_us, now);
                }
                self.act(pressed?)
            }
            _ => None,
        }
    }

    fn cancel_touch(&mut self) {
        self.pressed = None;
        self.down = None;
        self.list().cancel(Instant::now());
    }

    /// A key of the keyboard (or a Bluetooth one) while the name is typed.
    fn input(&mut self, key: Key) -> Option<Ask> {
        let Scr::Rename(i) = self.scr() else { return None };
        if self.keyboard.emoji_search_input(key) { return None; }
        if key == Key::Go {
            return self.act_rename(i, true);
        }
        if self.selected {
            match key {
                Key::Char(_) | Key::Typed(_) | Key::Emoji(_) | Key::Space | Key::Back => {
                    self.typed.clear();
                    self.selected = false;
                    if key == Key::Back {
                        return None;
                    }
                }
                _ => {}
            }
        }
        self.keyboard.press(key, &mut self.typed, NAME_MAX);
        None
    }

    fn act_rename(&mut self, i: usize, save: bool) -> Option<Ask> {
        if save && !self.typed.trim().is_empty() {
            self.state.rename(i, &self.typed);
            fp::feel::haptic("commit");
        }
        Some(Ask::Close)
    }

    fn act(&mut self, hit: Hit) -> Option<Ask> {
        let at = match self.scr() {
            Scr::Page(i) | Scr::Rename(i) | Scr::Source(i) => i,
            Scr::Main => 0,
        };
        match hit {
            Hit::Row(i) => {
                fp::feel::haptic("tick");
                Some(Ask::Open(Scr::Page(i)))
            }
            Hit::Make => {
                fp::feel::haptic("tick");
                let _ = fp::request_open("agent");
                None
            }
            Hit::Back => {
                if self.from_store && self.stack.len() == 1 {
                    self.from_store = false;
                    let _ = fp::request_open("store");
                }
                Some(Ask::Close)
            }
            Hit::Rename => {
                self.typed = self.state.name(at).to_string();
                self.selected = true;
                // (the keyboard stands on the sheet and comes up and goes down with it)
                self.keyboard = Keyboard::with_action("done");
                self.keyboard.stand();
                Some(Ask::Open(Scr::Rename(at)))
            }
            Hit::Source => {
                self.licence = 0;
                Some(Ask::Open(Scr::Source(at)))
            }
            Hit::Home => {
                let to = !self.state.on_home(at);
                self.state.set_home(at, to);
                fp::feel::haptic("commit");
                None
            }
            Hit::Launch => {
                // (your applications are draft content: their screens open once Violet has
                // built them on the phone, as the design's inline page says)
                let name = self.state.name(at).to_string();
                self.say(name, "Its screens open here once Violet has built them on the phone".into());
                None
            }
            Hit::Save => self.act_rename(at, true),
            Hit::Cancel => Some(Ask::Close),
            Hit::Field => {
                // (a touch in the field puts the caret after the name)
                self.selected = false;
                None
            }
            Hit::Licence => {
                self.licence = (self.licence + 1) % LICENCES.len();
                fp::feel::haptic("tick");
                None
            }
            Hit::Publish | Hit::Private => {
                let to = hit == Hit::Publish;
                self.state.set_open(at, to);
                fp::feel::haptic("commit");
                let (h, m) = if to { ("Open source".to_string(), format!("github.com/{}", self.state.repo(at))) } else { ("Private".to_string(), format!("{} is kept on the phone", self.state.name(at))) };
                self.say(h, m);
                Some(Ask::Close)
            }
        }
    }

    fn say(&mut self, heading: String, message: String) {
        let was = self.notice.take().map(|(_, _, n)| n);
        self.notice = Some((heading, message, parts::Dropping::new(NOTICE, was, Instant::now())));
    }

    fn open(&mut self, f: &Typography, scr: Scr) {
        self.stack.push(Over { scr, scroll: Scroller::new(1.0, 0.0) });
        self.fit(f);
    }

    /// The lists know how far they scroll.
    fn fit(&mut self, f: &Typography) {
        let p = self.page(f, self.scr());
        let (view, max) = (p.view, p.max());
        self.list().resize(view, max);
    }

    /// The Store asked for one of your applications' pages.
    fn asked(&mut self, f: &Typography) -> bool {
        let Ok(id) = std::fs::read_to_string(mine::ASKED) else { return false };
        let _ = std::fs::remove_file(mine::ASKED);
        let Some(i) = mine::index(id.trim()) else { return false };
        self.stack.clear();
        self.pressed = None;
        self.down = None;
        self.open(f, Scr::Page(i));
        self.from_store = true;
        true
    }
}

/// What a touch asks of the loop.
enum Ask {
    Open(Scr),
    Close,
}

/// The round back key at the top left: grey, a chevron.
fn back_key(cv: &mut Canvas, pressed: bool) {
    studio::round_key(cv, 12.0, 40.0, pressed);
    let s = SCALE;
    let (w, k) = (1.2 * s, 0.75);
    let (ox, oy) = (25.0, 53.0);
    let p = |a: f32, b: f32| ((ox + a * k) * s, (oy + b * k) * s);
    let (a, b, c) = (p(15.0, 5.0), p(8.0, 12.0), p(15.0, 19.0));
    cv.line(a.0, a.1, b.0, b.1, w, INK);
    cv.line(b.0, b.1, c.0, c.1, w, INK);
}

/// The places at the foot: the grey container, the white tile 4 in standing at `at`, the chosen
/// word in ink.
fn places(cv: &mut Canvas, f: &Typography, y: f32, names: &[&str], at: f32, chosen: usize) {
    let (x, w) = (SIDE, 336.0);
    studio::tile(cv, x, y, w, studio::PLACES_H, TILE);
    let cell = (w - 8.0) / names.len() as f32;
    cv.round_rect(studio::rect(studio::at(x + 4.0 + cell * at), y + 4.0, cell, studio::PLACES_H - 8.0), studio::KEY_RADIUS * SCALE, GROUND);
    for (i, word) in names.iter().enumerate() {
        let tw = f.width(body(), word);
        let ink = if i == chosen { INK } else { SOFT_ON_TILE };
        f.label(cv, body(), word, (x + 4.0 + cell * i as f32 + (cell - tw) / 2.0).round(), y + ((studio::PLACES_H - 20.0) / 2.0).round(), ink);
    }
}


// ---------------------------------------------------------------- pages and sheets on their way
// (a page from the right as Missions' and Settings' pages; a sheet from the bottom, pane.js)

/// A page drawn back by the finger from the left edge, or a sheet pulled down by its top: it
/// follows the finger one to one, the slop taken out, the wrong way it resists; let go, it
/// leaves when its momentum points past the dismiss fraction.
#[derive(Default)]
struct Drag {
    from: Option<(f32, f32)>,
    at: Option<f32>,
    start: f32,
    ox: Option<f32>,
    caught: bool,
    moved: bool,
    down: bool,
    trail: Tracker,
}

impl Drag {
    fn follow(&mut self, lx: f32, ly: f32, t_us: u64) -> Option<f32> {
        let (sx, sy) = self.from?;
        let (along, across) = if self.down { (ly - sy, lx - sx) } else { (lx - sx, ly - sy) };
        self.trail.add(t_us, lx, ly);
        self.moved |= along.hypot(across) > gesture::SLOP;
        let ox = match self.ox {
            Some(ox) => ox,
            None if along > gesture::SLOP && along > across.abs() => *self.ox.insert(gesture::SLOP.min(along)),
            None => {
                if along.hypot(across) > gesture::SLOP {
                    self.from = None;
                }
                return None;
            }
        };
        let size = if self.down { violet::H } else { violet::W } as f32 / SCALE;
        let v = self.start / SCALE + along - ox;
        let v = if v < 0.0 { rubberband(v, size) } else { v };
        self.at = Some(v * SCALE);
        self.at
    }

    fn release(&mut self, at: f32) -> (bool, f32) {
        use violet::faceplate::interactions::push;
        if self.caught && !self.moved {
            return (false, 0.0);
        }
        let vy = self.trail.velocity().1;
        if !self.down {
            // (9 Dec) a page from the right: iOS's rule (faceplate interactions.swipeBack,
            // violet::faceplate::back)
            let w = violet::W as f32 / SCALE;
            return violet::faceplate::back::release(&self.trail, at / SCALE / w, w);
        }
        let size = violet::H as f32 / SCALE;
        (at / SCALE + project(vy, gesture::DECELERATION_FAST) > size * push::DISMISS, vy)
    }
}

/// A page or sheet on its way: its leading edge (device px) on the one movement.
struct Slide {
    x: Glide,
    on_top: bool,
    down: bool,
}

impl Slide {
    fn size(down: bool) -> f32 {
        if down { violet::H as f32 } else { violet::W as f32 }
    }
    fn arrive(from: f32, speed: f32, down: bool, now: Instant) -> Self {
        let mut x = Glide::at(from);
        x.to(0.0, true, speed, now);
        Slide { x, on_top: true, down }
    }
    fn leave(from: f32, speed: f32, down: bool, now: Instant) -> Self {
        let mut x = Glide::at(from);
        x.to(Self::size(down), false, speed, now);
        Slide { x, on_top: false, down }
    }
    fn catch(&mut self, lx: f32, ly: f32) -> Option<f32> {
        let edge = self.x.value / SCALE;
        let inside = if self.down { ly >= edge && ly < edge + 96.0 } else { lx >= edge && lx < edge + violet::faceplate::back::edge() };
        (self.on_top && inside).then(|| {
            self.x.set(self.x.value);
            self.x.value
        })
    }
}

/// The page with its left edge at `split` over the page under it, which gives way by 0.3 of
/// the travel; or a sheet with its top at `split` over the screen under it, which stays.
fn compose(c: &mut Canvas, page: &Canvas, under: &Canvas, split: f32, down: bool) {
    let (w, h) = (violet::W, violet::H);
    if down {
        let split = (split.round().max(0.0) as usize).min(h);
        c.px[..split * w].copy_from_slice(&under.px[..split * w]);
        c.px[split * w..].copy_from_slice(&page.px[..(h - split) * w]);
        return;
    }
    let split = (split.round().max(0.0) as usize).min(w);
    let shift = ((w - split) as f32 * violet::faceplate::interactions::push::UNDER).round() as usize;
    // (9 Dec) the page under it dimmed and the shadow at the edge, as iOS (fp::back::Shade),
    // in the same pass as the copy
    let shade = violet::faceplate::back::Shade::new(split, w);
    for y in 0..h {
        let row = y * w;
        shade.copy(&mut c.px[row..row + split], &under.px[row + shift..row + shift + split]);
        c.px[row + split..row + w].copy_from_slice(&page.px[row..row + w - split]);
    }
}

fn main() {
    let mut scr = Screen::open().expect("display");
    let events = violet::events().expect("input");
    let f = Typography::load();
    let old = Fonts::load();
    let mut c = scr.canvas();
    let mut app = App::new();
    app.fit(&f);
    app.asked(&f);
    let mut top = Canvas::new(violet::W, violet::H);
    let mut under = Canvas::new(violet::W, violet::H);
    let mut slide: Option<Slide> = None;
    let mut drag = Drag::default();
    let mut dirty = true;
    let mut active = true;
    // the agent's ring and a picture's boil: their own box, a few times a second
    let mut live_due = Instant::now();
    println!("myviolet: ready");
    loop {
        let now = violet::frame::time();
        if active {
            if app.thumb.moving() {
                app.thumb.advance(now, &spring::MOVE, 0.002);
                dirty = true;
            }
            if app.list_ref().moving() {
                app.list().step(now);
                dirty = true;
            }
            if app.keyboard.moving() {
                app.keyboard.advance(now);
                app.fit(&f);
                dirty = true;
            }
            let (keys, redraw) = app.keyboard.tick();
            dirty |= redraw;
            for key in keys {
                app.input(key);
                dirty = true;
            }
            if let Some((_, _, n)) = app.notice.as_mut() {
                let was = n.moving();
                n.step(Instant::now(), false);
                dirty |= was || n.moving();
                if n.gone() {
                    app.notice = None;
                    dirty = true;
                }
            }
            if let Some(s) = slide.as_mut() {
                s.x.advance(now);
                compose(&mut c, &top, &under, s.x.value.clamp(0.0, Slide::size(s.down)), s.down);
                scr.show_all(&c);
                if !s.x.moving() {
                    slide = None;
                    dirty = true;
                }
            } else if let Some(at) = drag.at {
                compose(&mut c, &top, &under, at, drag.down);
                scr.show_all(&c);
            } else if dirty {
                app.draw(&mut c, &f, &old);
                scr.show_all(&c);
                dirty = false;
                live_due = Instant::now() + Duration::from_millis(33);
            } else if let Some(r) = app.live_box(&f).filter(|_| Instant::now() >= live_due) {
                c.set_clip(r);
                app.draw(&mut c, &f, &old);
                c.reset_clip();
                violet::frame::paced();
                scr.show(&c, r);
                live_due = Instant::now() + Duration::from_millis(33);
            }
        }
        let moving = slide.is_some() || dirty || app.thumb.moving() || app.list_ref().moving() || app.keyboard.moving() || app.notice.as_ref().is_some_and(|(_, _, n)| n.moving());
        let timeout = if !active {
            None
        } else if moving {
            Some(violet::frame::due())
        } else {
            let live = app.live_box(&f).map(|_| live_due.saturating_duration_since(Instant::now()));
            let keys = app.keyboard.next_tick().map(|at| at.saturating_duration_since(Instant::now()));
            let notice = app.notice.as_ref().and_then(|(_, _, n)| n.due(Instant::now()));
            [live, keys, notice].into_iter().flatten().min()
        };
        let mut next = match timeout {
            Some(wait) => match events.recv_timeout(wait) {
                Ok(e) => Some(e),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => None,
                Err(_) => return,
            },
            None => match events.recv() {
                Ok(e) => Some(e),
                Err(_) => return,
            },
        };
        while let Some(e) = next {
            next = events.try_recv().ok();
            if e.kind == device::LIFECYCLE && e.value == device::FOCUS_LOST {
                active = false;
                app.keyboard.cancel_emoji_touch();
                app.pressed = None;
                app.down = None;
                drag = Drag::default();
            } else if e.focus_gained() {
                active = true;
                fp::refresh();
                app.state = State::read();
                if app.asked(&f) {
                    slide = None;
                }
                app.fit(&f);
                dirty = true;
            } else if active && matches!(e.kind, TOUCH_DOWN | TOUCH_MOVE | TOUCH_UP) {
                let now = Instant::now();
                let t_us = scroll::stamp(e.t_us, now);
                let (lx, ly) = (e.x as f32 / SCALE, e.y as f32 / SCALE);
                let deep = !app.stack.is_empty();
                let sheet = app.scr().sheet();
                if e.kind == TOUCH_DOWN {
                    drag = Drag::default();
                    let grip = if sheet { ly < 96.0 } else { lx < violet::faceplate::back::edge() };
                    match slide.as_mut() {
                        Some(s) if deep => {
                            if let Some(x) = s.catch(lx, ly) {
                                let down = s.down;
                                slide = None;
                                app.cancel_touch();
                                drag = Drag { from: Some((lx, ly)), at: Some(x), start: x, ox: Some(0.0), caught: true, down, ..Drag::default() };
                                drag.trail.start(t_us, lx, ly);
                                compose(&mut c, &top, &under, x, down);
                                scr.show_all(&c);
                                continue;
                            }
                        }
                        Some(_) => continue,
                        None if deep && grip && !(app.from_store && app.stack.len() == 1) => {
                            drag.from = Some((lx, ly));
                            drag.down = sheet;
                            drag.trail.start(t_us, lx, ly);
                            let pressed = app.pressed.take();
                            app.draw(&mut top, &f, &old);
                            app.pressed = pressed;
                            app.draw_under(&mut under, &f, &old);
                        }
                        None => {}
                    }
                }
                if let (TOUCH_MOVE, Some(_)) = (e.kind, drag.from) {
                    let held = drag.at.is_some();
                    if let Some(at) = drag.follow(lx, ly, t_us) {
                        if !held {
                            app.cancel_touch();
                        }
                        compose(&mut c, &top, &under, at, drag.down);
                        scr.show_all(&c);
                        continue;
                    }
                }
                if let (TOUCH_UP, Some(at)) = (e.kind, drag.at) {
                    drag.trail.add(t_us, lx, ly);
                    let (leave, speed) = drag.release(at);
                    let down = drag.down;
                    drag = Drag::default();
                    let now = violet::frame::time();
                    if leave {
                        fp::feel::haptic("tick");
                        app.stack.pop();
                        app.fit(&f);
                        slide = Some(Slide::leave(at, speed * SCALE, down, now));
                    } else {
                        slide = Some(Slide::arrive(at, speed * SCALE, down, now));
                    }
                    continue;
                }
                if slide.is_some() {
                    continue;
                }
                let ask = app.touch(&f, e.kind, e.x, e.y, t_us);
                dirty = true;
                let now = violet::frame::time();
                match ask {
                    Some(Ask::Open(to)) => {
                        app.draw(&mut under, &f, &old);
                        app.open(&f, to);
                        app.draw(&mut top, &f, &old);
                        let size = Slide::size(to.sheet());
                        slide = Some(Slide::arrive(size, 0.0, to.sheet(), now));
                    }
                    Some(Ask::Close) if deep => {
                        // (a sheet goes down with its keyboard on it)
                        let down = app.scr().sheet();
                        app.draw(&mut top, &f, &old);
                        app.stack.pop();
                        app.fit(&f);
                        app.draw(&mut under, &f, &old);
                        slide = Some(Slide::leave(0.0, 0.0, down, now));
                    }
                    _ => {}
                }
            } else if let Some(key) = keyboard::from_event(&e) {
                if active && app.typing() {
                    if let Some(Ask::Close) = app.input(key) {
                        let now = violet::frame::time();
                        app.draw(&mut top, &f, &old);
                        app.stack.pop();
                        app.fit(&f);
                        app.draw(&mut under, &f, &old);
                        slide = Some(Slide::leave(0.0, 0.0, true, now));
                    }
                    dirty = true;
                }
            }
        }
    }
}
