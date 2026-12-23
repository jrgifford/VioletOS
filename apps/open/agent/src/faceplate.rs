use super::{dust, motion, Activity, Agent};
#[path = "studio.rs"]
mod studio;
/// (9 Dec) the first run's card that pairs the phone with a Mac, over Home (os/pairsheet.js)
#[path = "pairsheet.rs"]
mod pairsheet;
pub use pairsheet::Sheet;
use std::cell::{Cell, RefCell};
use std::time::Instant;
use violet::{
    faceplate::{
        self as fp,
        tokens,
        Typography,
    },
    keyboard::{Key, Keyboard},
    Canvas, Fonts,
};
const TIPS: [(&str, &str); 4] = [
    ("Build a weather", "application"),
    ("Make a mixtape", "for the evening"),
    ("Where is the", "nearest water?"),
    ("Go dark when the", "sun sets"),
];
pub struct Dictation {
    pub token: u32,
    pub ready: bool,
    pub finishing: bool,
    pub heard: String,
    pub began: std::time::Instant,
}
const ATTACHMENTS: [(&str, &str, &str); 5] = [
    ("A photo", "Photo", "image"),
    ("Take a picture", "Picture", "camera"),
    ("A file", "File", "file"),
    ("What is on screen", "This screen", "copy"),
    // round 35: the key for a new conversation at the top is gone; it is the plus key's last
    // entry (not something attached)
    ("A new conversation", "New", "plus"),
];
/// The entry of the plus menu that begins a new conversation.
const NEW_CONVERSATION: usize = 4;
/// The plus menu: its rows' height in all, and how far above the composer's keys it begins.
const ATTACH_MENU_H: f32 = 44. * ATTACHMENTS.len() as f32;
const ATTACH_MENU_ABOVE: f32 = ATTACH_MENU_H + 4.;
/// The agent on its own screen (round 25): the ring of fine dust, when it was last moved on,
/// and whether it stood on the screen then (a ring that comes again starts afresh, as
/// agent.js makes a new one each time).
pub struct Ring {
    pub dust: dust::Dust,
    points: usize,
    /// (8 Dec) In Studio the ring is the companion's (violet::faceplate::ring, os/ring.js), of
    /// these points.
    pub glow: fp::ring::Ring,
    glow_points: usize,
    drawn: std::time::Instant,
    shown: bool,
}
impl Ring {
    pub fn new(points: usize) -> Self {
        Self::with_glow(points, fp::ring::POINTS)
    }
    pub fn with_glow(points: usize, glow_points: usize) -> Self {
        Ring { dust: dust::Dust::new(points), points, glow: fp::ring::Ring::new(glow_points), glow_points, drawn: std::time::Instant::now(), shown: false }
    }
    /// Draw it in a box `side` across whose top left is (x, y): Studio's ring, else the dust.
    fn paint(&self, cv: &mut Canvas, x: f32, y: f32, side: f32, ink: u32) {
        if studio::on() {
            self.glow.draw(cv, x + side / 2., y + side / 2., side, ink)
        } else {
            self.dust.draw(cv, x, y, side, ink)
        }
    }
    /// Move it on to `now` (the frame's time) in `mode` with the voice at `level`; it is about
    /// to be drawn. (Stepped on the frame's own time, a frame that draws only the ring and one
    /// that draws the screen whole at the same time draw the same ring.)
    fn step(&mut self, mode: dust::Mode, level: f32, now: Instant) {
        if !self.shown {
            self.dust = dust::Dust::new(self.points);
            self.glow = fp::ring::Ring::new(self.glow_points);
            self.drawn = now;
        }
        self.shown = true;
        let dt = now.saturating_duration_since(self.drawn).as_secs_f32();
        self.dust.mode = mode;
        self.dust.push(level);
        self.dust.advance(dt);
        self.glow.set(studio::mode(mode));
        self.glow.push(level);
        self.glow.step(dt);
        self.drawn = now;
    }
    /// It is not on the screen: it rests until it comes again (with nothing of a voice left in
    /// it to fall back, which would ask for frames it is not drawn in).
    fn hide(&mut self) {
        self.shown = false;
        self.dust.rest();
        self.glow.rest();
    }
    /// It is on the screen and moves without news (`Dust::lively`; Studio's ring always turns
    /// and breathes, as os/ring.js does, unless motion is reduced while it rests).
    fn lively(&self) -> bool {
        self.shown && if studio::on() { self.glow.lively() } else { self.dust.lively() }
    }
}
/// The ring over the first words of an empty conversation: 128 across (`.ag-first`).
pub const FIRST_SIDE: f32 = tokens::space::S96 + tokens::space::S32;
/// The ring where the answer will stand while it thinks: 48 across (`.ag-pend`).
pub const PENDING_SIDE: f32 = tokens::space::S48;
/// The conversation as a round window under the two keys (round 21, "no cut edges"): what
/// scrolls, how high its words stood when last drawn, and whether it rests at its end.
pub struct Log {
    pub scroll: fp::scroll::Scroller,
    height: f32,
    view: f32,
    at_end: bool,
}
/// The two sides along the top edge (os/edge.js), and when they were last moved on.
pub struct Sides {
    edge: fp::edge::Edge,
    stepped: std::time::Instant,
    was: fp::edge::Phase,
}
/// A key under the finger (it takes the pressed tone until the finger lifts or moves off).
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Press {
    Close,
    New,
    Foot,
    Local,
    /// The three keys of the composer: the plus, the microphone, the orange key.
    Plus,
    Mic,
    Send,
}

impl Press {
    /// What the key is felt as when it goes down (fp-button's press): the square keys and the
    /// orange one press; the key at the foot of the pairing screen (a plain key) and the
    /// emulator's own key give nothing.
    pub fn feel(self) -> Option<&'static str> {
        match self {
            Press::Close | Press::New | Press::Plus | Press::Mic | Press::Send => Some("press"),
            Press::Foot | Press::Local => None,
        }
    }
}
/// A finger on the agent's screen: where it came down, and whether the conversation took it.
#[derive(Clone, Copy, Debug)]
pub struct Touch {
    x: f32,
    y: f32,
    scrolling: bool,
    caught: bool,
    moved: bool,
    /// (Studio) on the suggestions: how far they were scrolled sideways when it came down, and
    /// whether it has taken them sideways.
    tips: Option<f32>,
    sideways: bool,
    /// It came down on the keyboard: the shared keyboard has it, down to the lift (a held
    /// delete repeats, then takes words).
    keys: bool,
    /// It came down on send: the message goes as it lifts there, and sliding off holds it back.
    send: bool,
}
pub struct Composer {
    /// The ring over the first words of an empty conversation (round 25: the grille and the
    /// chosen figure are gone from the agent's own screen).
    pub first_ring: std::cell::RefCell<Ring>,
    /// The ring where the answer will stand, while the agent thinks and speaks.
    pub pending_ring: std::cell::RefCell<Ring>,
    pub log: std::cell::RefCell<Log>,
    pub sides: std::cell::RefCell<Sides>,
    /// Display prints the agent's edge over every app on this phone, the agent's own page
    /// included (its band over the app: `band=over` in the runtime's status). There is then
    /// one edge, Display's, continuous across opening and closing (os/agent.js has one edge
    /// canvas); this screen draws its own only where Display's is not there.
    pub edge_by_display: bool,
    /// Display's edge was the one at the last frame (this screen drew none).
    sides_off: Cell<bool>,
    pub press: Option<Press>,
    pub touch: Option<Touch>,
    pub attachment_menu: bool,
    pub attachments: Vec<usize>,
    pub dictation: Option<Dictation>,
    pub draft: String,
    pub typing: bool,
    pub menu: bool,
    pub keys: Keyboard,
    emoji_gesture: bool,
    pub message: String,
    /// Where the live grain of the orange key stood when it was last drawn (`grain_step`).
    grain_drawn: std::cell::Cell<usize>,
    /// The pairing screen's moving parts.
    pub pair: PairView,
    /// The two menus as they open and close (round 27: on the glide).
    menu_pop: Cell<motion::Pop>,
    attach_pop: Cell<motion::Pop>,
    /// The keyboard: how far up it is (the text box rides on it), and whether it was asked up.
    kb: Cell<motion::Slide>,
    kb_on: Cell<bool>,
    /// The pairing screen as a pane from the bottom: how far up it stands (1: it is the
    /// screen), whether the phone was paired at the last frame, and the picture it moves over
    /// (or the picture of it, while it leaves).
    pane: Cell<motion::Slide>,
    pane_was: Cell<Option<bool>>,
    pane_under: RefCell<Option<Canvas>>,
    /// A screen to draw a part at rest into, before it is put where its movement has it.
    scratch: RefCell<Option<Canvas>>,
    /// The conversation's entrances (os/agent.js, display-agent-12): how many lines it had at
    /// the last frame (None before the first), your newest words and when they came, when the
    /// ring where the answer will stand came, and the orange key's glyph and when it changed.
    lines_seen: Cell<Option<usize>>,
    you_in: Cell<Option<(usize, Instant)>>,
    ring_in: Cell<Option<Instant>>,
    key_pop: Cell<(&'static str, Option<Instant>)>,
    /// Where the ring where the answer will stand was drawn in the last whole frame on the
    /// screen, come in and at rest, and the ring over the first words. While only they move,
    /// only their squares are drawn (`parts`).
    pending_drawn: Cell<Option<RingDrawn>>,
    first_drawn: Cell<Option<RingDrawn>>,
    /// (Studio) how far the suggestions are scrolled sideways (they snap to a suggestion's start).
    tips: Cell<fp::spring::Glide>,
}
/// Where a ring of the conversation stood in the last whole frame: its box's top left and side,
/// and the window that cuts it (logical px: x, y, w, h), whose corners are painted back over it
/// (the log's round window; the first screen's window has none).
#[derive(Clone, Copy, PartialEq, Debug)]
struct RingDrawn {
    x: f32,
    y: f32,
    side: f32,
    window: (f32, f32, f32, f32),
    corners: bool,
    /// (Studio) "Thinking" stands beside it, and moves with it.
    word: bool,
}
impl RingDrawn {
    /// Its square as the window cuts it (device px).
    fn square(&self) -> violet::Rect {
        let (wx, wy, ww, wh) = self.window;
        let w = self.side + if self.word { 16. + studio::THINKING_W } else { 0. };
        fp::bounds(self.x, self.y, w, self.side).intersect(fp::bounds(wx, wy, ww, wh))
    }
}
/// What moves on the pairing screen (round 26): the code arriving ring by ring since it was
/// shown, and the agent's ring of fine dust in the plate while it pairs.
pub struct PairView {
    ring: std::cell::RefCell<Ring>,
    /// When the code was last shown (another state in between shows it anew).
    code_shown: std::cell::Cell<Option<std::time::Instant>>,
    /// The code's modules for the address they were made from: encoded once, not at every
    /// frame (its square is drawn at every frame of the panel while the code arrives, and
    /// choosing a code's mask is the costly part on the phone).
    code: RefCell<Option<(String, Option<super::code::Code>)>>,
    /// Where the screen's moving parts stood when it was last drawn whole on the screen (None:
    /// it was not, or something else was drawn since): what a frame that draws only them needs.
    drawn: Cell<Option<PairDrawn>>,
    /// (Studio, item 45) the step on the screen and its crossing over, and where its turning rings
    /// stood when it was last drawn whole (pairsheet.rs).
    steps: pairsheet::Steps,
    studio_drawn: Cell<Option<pairsheet::Drawn>>,
}
impl PairView {
    fn new() -> Self {
        PairView { ring: std::cell::RefCell::new(Ring::new(dust::PAIRING_POINTS)), code_shown: std::cell::Cell::new(None), code: RefCell::new(None), drawn: Cell::new(None), steps: pairsheet::Steps::new(), studio_drawn: Cell::new(None) }
    }
    /// The code for `url`, made again only when the address changes.
    fn code(&self, url: &str) -> std::cell::Ref<'_, Option<super::code::Code>> {
        if self.code.borrow().as_ref().is_none_or(|(made, _)| made != url) {
            *self.code.borrow_mut() = Some((url.to_string(), super::code::Code::new(url)));
        }
        std::cell::Ref::map(self.code.borrow(), |c| &c.as_ref().unwrap().1)
    }
    /// How long ago the code was shown at `now`, as it is drawn (None: it stands whole, as with
    /// reduced motion).
    fn code_age(&self, now: Instant) -> Option<f32> {
        if fp::look().is("reduce", "on") {
            return None;
        }
        self.code_shown.get().map(|t| now.saturating_duration_since(t).as_secs_f32())
    }
}
impl Composer {
    pub fn new() -> Self {
        Self {
            first_ring: std::cell::RefCell::new(Ring::with_glow(dust::FIRST_POINTS, fp::ring::FIRST_POINTS)),
            pending_ring: std::cell::RefCell::new(Ring::new(dust::PENDING_POINTS)),
            log: std::cell::RefCell::new(Log { scroll: fp::scroll::Scroller::new(1., 0.), height: 0., view: 0., at_end: true }),
            sides: std::cell::RefCell::new(Sides { edge: fp::edge::Edge::new(tokens::device::HANDSET.width), stepped: std::time::Instant::now(), was: fp::edge::Phase::Idle }),
            edge_by_display: false,
            sides_off: Cell::new(false),
            press: None,
            touch: None,
            attachment_menu: false,
            attachments: Vec::new(),
            dictation: None,
            draft: String::new(),
            typing: false,
            menu: false,
            keys: Keyboard::with_action("send"),
            emoji_gesture: false,
            message: String::new(),
            grain_drawn: std::cell::Cell::new(0),
            pair: PairView::new(),
            menu_pop: Cell::new(motion::Pop::default()),
            attach_pop: Cell::new(motion::Pop::default()),
            kb: Cell::new(motion::Slide::at(0.)),
            kb_on: Cell::new(false),
            pane: Cell::new(motion::Slide::at(0.)),
            pane_was: Cell::new(None),
            pane_under: RefCell::new(None),
            scratch: RefCell::new(None),
            lines_seen: Cell::new(None),
            you_in: Cell::new(None),
            ring_in: Cell::new(None),
            key_pop: Cell::new(("", None)),
            pending_drawn: Cell::new(None),
            first_drawn: Cell::new(None),
            tips: Cell::new(fp::spring::Glide::at(0.)),
        }
    }
    /// The live grain of the orange key has stepped on since it was drawn (eight times a
    /// second): the screen is drawn again then, not at every frame.
    pub fn grain_due(&self) -> bool {
        fp::parts::grain_live() && fp::parts::grain_step() != self.grain_drawn.get()
    }
    pub fn receive(&mut self) {
        self.receive_from("/tmp/.faceplate-ask");
    }
    pub(crate) fn receive_from(&mut self, path: &str) {
        if let Ok(request) = std::fs::read_to_string(path) {
            if !request.is_empty() && request.len() <= 4096 {
                self.draft = request;
                self.typing = true
            }
            let _ = std::fs::remove_file(path);
        }
    }
    pub(crate) fn take_send_from(path: &str) -> Option<String> {
        let raw = std::fs::read_to_string(path).ok()?;
        let _ = std::fs::remove_file(path);
        if raw.len() > 4096 {
            return None;
        }
        let trimmed = raw.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_string())
    }
}
/// Where the first screen stands: the ring, the heading, the four suggestions. All of it
/// rides on the text box, which rides on the keyboard.
struct First {
    ring: f32,
    heading: f32,
    lines: Vec<String>,
    tips: f32,
}
/// The ring stands 4 in from the window's edge and 4 over the heading, which the log sets 16
/// further down (`.ag-first` margin 0 4 4 in `.ag-log`, gap 16).
const FIRST_INSET: f32 = tokens::space::S4;
const FIRST_GAP: f32 = tokens::space::S16 + tokens::space::S4;
impl Composer {
    fn first(&self, f: &Typography) -> First {
        let rows = self.field_rows(f).len();
        let module = tokens::module(tokens::device::HANDSET.width, tokens::layout::COLS_COMPACT);
        let tips = self.plate_y(rows) - tokens::layout::STACK_XL - tokens::layout::SEAM - 2. * module - tokens::layout::SEAM;
        let style = fp::t().readout_md;
        let lines = fp::parts::wrap(f, style, "or say what to build", tokens::device::HANDSET.width - 2. * tokens::layout::INSET);
        // the heading's box (its text set half a point higher, as the type sits in it)
        let words = tips - tokens::layout::STACK_MD - style.line * (1 + lines.len()) as f32;
        let heading = words - 0.5;
        // too tall for the window (the keyboard is up): it starts at the window's top instead
        // and the window cuts it at its foot (agent-app-typing: the ring at 128)
        let ring = words - FIRST_GAP - FIRST_SIDE;
        let down = (WINDOW_TOP + tokens::space::S32 - ring).max(0.);
        First { ring: ring + down, heading: heading + down, lines, tips: tips + down }
    }
    /// The keyboard follows `typing`, gliding up or down from where it is (round 27; the
    /// library's keyboard stands, and is drawn lower by as much as it is still down). Returns
    /// how far up it is at `now`.
    fn keyboard_at(&self, now: Instant) -> f32 {
        let mut kb = self.kb.get();
        if self.kb_on.get() != self.typing {
            kb.go(self.typing, now);
            self.kb_on.set(self.typing);
        }
        let up = kb.at_now(now);
        self.kb.set(kb);
        up
    }
    /// Something on the agent's screens opens or closes now: it is drawn again at every frame.
    pub fn moving(&self) -> bool {
        self.menu_pop.get().moving() || self.attach_pop.get().moving() || self.kb.get().moving() || self.kb_on.get() != self.typing || self.pane.get().moving() || self.entering() || self.tips.get().moving()
    }
    /// How far the suggestions are scrolled sideways at `now` (Studio).
    fn tips_at(&self, now: Instant) -> f32 {
        let mut g = self.tips.get();
        let v = if g.moving() { g.advance(now) } else { g.value };
        self.tips.set(g);
        v
    }
    /// An entrance of the conversation is under way: drawn on every frame.
    fn entering(&self) -> bool {
        let under = |at: Instant, long: f32| at.elapsed().as_secs_f32() < long;
        self.you_in.get().is_some_and(|(_, at)| under(at, motion::YOU_IN))
            || self.ring_in.get().is_some_and(|at| under(at, motion::RING_IN.0 + motion::RING_IN.1))
            || self.key_pop.get().1.is_some_and(|at| under(at, motion::KEY_POP))
    }
    /// The screen-sized canvas to draw a part at rest into.
    fn scratch(&self, w: usize, h: usize) -> std::cell::RefMut<'_, Canvas> {
        std::cell::RefMut::map(self.scratch.borrow_mut(), |s| s.get_or_insert_with(|| Canvas::new(w, h)))
    }
    /// Is the ring moving: the screen is then drawn again without waiting for news.
    pub fn lively(&self) -> bool {
        self.first_ring.borrow().lively() || self.pending_ring.borrow().lively() || self.log.borrow().scroll.moving() || (!self.sides_off.get() && self.sides.borrow().edge.phase != fp::edge::Phase::Idle)
    }
    /// The row of keys in the text box: the plate stands 12 over the bottom edge, or over the
    /// keyboard while it is up, and its keys 8 above its foot.
    fn tool_y(&self) -> f32 {
        let floor = tokens::device::HANDSET.height - violet::keyboard::HEIGHT * self.kb.get().value();
        if studio::on() {
            return studio::tool_y(floor);
        }
        floor - tokens::layout::MARGIN - tokens::space::S8 - tokens::size::CONTROL_SM
    }
    fn field_rows(&self, f: &Typography) -> Vec<String> {
        if self.draft.is_empty() || self.dictation.is_some() {
            return vec![String::new()];
        }
        let (style, width) = if studio::on() { (studio::body(), studio::FIELD_W) } else { (fp::t().body, FIELD_W) };
        let mut rows = Vec::new();
        let mut row = String::new();
        for ch in self.draft.chars() {
            if ch == '\n' {
                rows.push(std::mem::take(&mut row));
                continue;
            }
            row.push(ch);
            if f.width(style, &row) > width && row.len() > ch.len_utf8() {
                row.pop();
                if let Some(space) = row.rfind(' ') {
                    let tail = row.split_off(space + 1);
                    row.pop();
                    rows.push(std::mem::replace(&mut row, tail));
                } else {
                    rows.push(std::mem::take(&mut row));
                }
                row.push(ch);
            }
        }
        rows.push(row);
        if rows.len() > 4 {
            rows.drain(..rows.len() - 4);
        }
        rows
    }
    /// The field's text: the plate's 8 and the field's own 8 in from the plate's edge
    /// (`.ag-comp` padding 8, its textarea padding 0 8).
    fn field_x() -> f32 {
        tokens::layout::MARGIN + tokens::space::S16
    }
    fn field_y(&self, rows: usize) -> f32 {
        if studio::on() {
            return studio::field_y(self.tool_y(), rows);
        }
        self.tool_y() - 8. - 24. * rows.max(1) as f32
    }
    fn plate_y(&self, rows: usize) -> f32 {
        if studio::on() {
            return studio::plate_y(self.field_y(rows), !self.attachments.is_empty());
        }
        self.field_y(rows) - 12. - if self.attachments.is_empty() { 0. } else { 32. }
    }
    fn chips(&self, f: &Typography) -> Vec<(usize, f32, f32)> {
        let mut x = if studio::on() { studio::FIELD_X - 4. } else { 24. };
        self.attachments
            .iter()
            .map(|&i| {
                let w = f.width(fp::t().caption, ATTACHMENTS[i].1) + 26.;
                let pos = (i, x, w);
                x += w + 4.;
                pos
            })
            .collect()
    }
}
/// A square key with its icon. Pressed it travels 2 px per edge, and its icon shrinks with it
/// round the same middle (parts::key; the owner, 3 December).
fn square(cv: &mut Canvas, x: f32, y: f32, side: f32, icon: &str, color: u32, ink: u32, pressed: bool) {
    let travel = if pressed { tokens::press::TRAVEL } else { 0. };
    fp::plate(cv, fp::bounds(x + travel, y + travel, side - 2. * travel, side - 2. * travel), color);
    let k = (side - 2. * travel) / side;
    let size = (if side < 36. { 16. } else { 20. }) * k;
    fp::icon(
        cv,
        icon,
        x + (side - size) / 2.,
        y + (side - size) / 2.,
        size,
        ink,
    )
}
pub(crate) fn model_words(f: &Typography, t: &str, width: f32) -> Vec<String> { lines(f,t,width) }
fn lines(f: &Typography, t: &str, width: f32) -> Vec<String> {
    let mut out = Vec::new();
    for p in t.split('\n') {
        let mut line = String::new();
        for word in p.split_whitespace() {
            let next = if line.is_empty() {
                word.to_string()
            } else {
                format!("{line} {word}")
            };
            if !line.is_empty() && f.width(fp::t().body, &next) > width {
                out.push(std::mem::take(&mut line));
                line = word.into()
            } else {
                line = next
            }
        }
        out.push(line)
    }
    out
}
/// The two square keys at the top of the agent's screen, (x, y, side): the one that closes
/// and the one for a new conversation (`.ag-top`: 4 under the band's 36, the margin at the sides).
const HEAD_KEY: (f32, f32, f32) = (tokens::layout::MARGIN, 40., tokens::size::CONTROL_MD);
/// Where what scrolls begins: under the two keys and the 8 below them (`.ag-top`).
/// Round 35: no keys at the top of the agent's screen ("these two top buttons on the agent
/// top can be removed"), and no row for them: the conversation's window begins at the top,
/// between the two corners of dots (agent-app-typing at 71cbb77: the ring at 64, 32 under it).
const WINDOW_TOP: f32 = tokens::space::S32;
/// Where the pairing screen's display begins: under its key that closes and the 8 below it
/// (handset.js `pairing` keeps `.ag-top`: the key at 40, 48 high, then 8; pair-code.json). Round
/// 35 took the keys off the conversation only; the pairing screen keeps its own top (round 4 of
/// the port: with WINDOW_TOP its heading stood on the key and everything under it 64 too high).
const PAIR_TOP: f32 = HEAD_KEY.1 + HEAD_KEY.2 + tokens::space::S8;
const FULL: f32 = tokens::device::HANDSET.width - 2. * tokens::layout::MARGIN;
/// How wide the field's text may run: the plate less 16 at each side.
const FIELD_W: f32 = FULL - 2. * tokens::space::S16;

fn in_key(k: (f32, f32, f32), x: f32, y: f32) -> bool {
    x >= k.0 && x < k.0 + k.2 && y >= k.1 && y < k.1 + k.2
}

/// What a notice says, since when, for how long (os/isle.js: 4 s unless told otherwise), and
/// how far it is out of the island (round 27: it comes and goes on the glide).
pub struct Notice {
    pub heading: String,
    pub message: String,
    pub shown: std::time::Instant,
    pub lasts: std::time::Duration,
    isle: Cell<motion::Slide>,
}
impl Notice {
    pub fn new(heading: impl Into<String>, message: impl Into<String>, ms: u64) -> Self {
        let now = Instant::now();
        let mut isle = motion::Slide::at(0.);
        isle.go(true, now);
        Notice { heading: heading.into(), message: message.into(), shown: now, lasts: std::time::Duration::from_millis(ms), isle: Cell::new(isle) }
    }
    /// Its time is up: it goes back into the island.
    pub fn over(&self) -> bool {
        self.shown.elapsed() >= self.lasts
    }
    /// How far out it is at `now`, 0 to 1; once its time is up it goes.
    fn out(&self, now: Instant) -> f32 {
        let mut isle = self.isle.get();
        if self.over() {
            isle.go(false, now);
        }
        let v = isle.at_now(now);
        self.isle.set(isle);
        v
    }
    /// It is back in the island: it can be let go.
    pub fn gone(&self) -> bool {
        self.over() && self.out(Instant::now()) <= 0. && !self.isle.get().moving()
    }
    pub fn moving(&self) -> bool {
        self.isle.get().moving() || (self.over() && self.isle.get().value() > 0.)
    }
}

/// A notice over the agent's screen: a box of the screen it stands on (os/isle.js), so in the
/// agent's dress: its `raised` tone, `ink-1` for the heading and `ink-2` for the line. It comes
/// out of the island as isle.js has it: from a plate of 72 × 24 at 44 over its place to its
/// size and place, its words fading in over the second half of the way.
fn draw_notice(a: &Agent, cv: &mut Canvas, f: &Typography, dress: &fp::Roles, dark: bool) {
    let Some(n) = a.notice.as_ref() else { return };
    let v = n.out(Instant::now());
    if v <= 0. {
        return;
    }
    let ((x, y, w, h), _) = fp::parts::notice_frames(f, &n.heading, &n.message, None, fp::parts::NOTICE_TOP);
    let lerp = |a: f32, b: f32, t: f32| a + (b - a) * t;
    let (pw, ph) = (lerp(72., w, v), lerp(24., h, v));
    let (px, py) = (x + (w - pw) / 2., y + lerp(-44., 0., (v * 3.).min(1.)));
    let raised = if dark { violet::mix(dress.chassis, dress.key, 0.42) } else { dress.key_pressed };
    cv.round_rect(fp::bounds(px, py, pw, ph), tokens::space::S12 * fp::SCALE, raised);
    let words = ((v - 0.5) * 2.4).clamp(0., 1.);
    if words <= 0. {
        return;
    }
    // the words stand in the middle of the plate as it grows, cut by it
    let (dx, dy) = (px + pw / 2. - (x + w / 2.), py + ph / 2. - (y + h / 2.));
    cv.set_clip(fp::bounds(px, py, pw, ph).intersect(cv.bounds()));
    let style = fp::t().label;
    let pad = tokens::space::S16;
    let room = w - 2. - 2. * pad;
    let heading = f.fit(style, &n.heading, room);
    let top = y + dy + (h - style.line) / 2.;
    let left = x + dx + 1. + pad;
    f.label(cv, style, &heading, left, top, violet::mix(raised, dress.ink_1, words));
    let said = f.width(style, &heading) + f.width(style, " ");
    if !n.message.is_empty() && room - said > 0. {
        f.label(cv, style, &f.fit(style, &n.message, room - said), left + said, top, violet::mix(raised, dress.ink_2, words));
    }
    cv.reset_clip();
}

/// Paint the corners of a window back in `ground` after what scrolls in it is drawn (the
/// shared `parts::round_window` paints the phone's own ground; the agent's screen has its own).
fn round_corners(cv: &mut Canvas, x: f32, y: f32, w: f32, h: f32, r: f32, ground: u32) {
    let r = r * fp::SCALE;
    let frame = fp::bounds(x, y, w, h).intersect(cv.bounds());
    let ri = r.ceil() as i32;
    for (cx, cy, x0, y0) in [
        (frame.x0 as f32 + r, frame.y0 as f32 + r, frame.x0, frame.y0),
        (frame.x1 as f32 - r, frame.y0 as f32 + r, frame.x1 - ri, frame.y0),
        (frame.x0 as f32 + r, frame.y1 as f32 - r, frame.x0, frame.y1 - ri),
        (frame.x1 as f32 - r, frame.y1 as f32 - r, frame.x1 - ri, frame.y1 - ri),
    ] {
        for py in y0..y0 + ri {
            for qx in x0..x0 + ri {
                let d = ((qx as f32 + 0.5 - cx).powi(2) + (py as f32 + 0.5 - cy).powi(2)).sqrt() - r;
                let outside = (d + 0.5).clamp(0., 1.);
                if outside > 0. {
                    cv.blend(qx, py, ground, outside);
                }
            }
        }
    }
}

const MISSION_CARD_HEIGHT: f32 = 72.;

/// The phone keeps the complete brief in the conversation and sends it over the
/// existing handoff. The standard Missions header is the card's display data.
struct MissionCard<'a> {
    number: u64,
    title: &'a str,
    app: bool,
}

impl<'a> MissionCard<'a> {
    fn from_brief(text: &'a str) -> Option<Self> {
        let mut lines = text.lines();
        let (number, title) = lines.next()?.strip_prefix("VioletOS Mission #")?.split_once(": ")?;
        let (category, _) = lines.next()?.strip_prefix("Category: ")?.split_once(" | Tier: ")?;
        let issue = lines.next()?.strip_prefix("Issue: ")?;
        let number = number.parse::<u64>().ok()?;
        if title.trim().is_empty() || !issue.starts_with("https://") {
            return None;
        }
        let app = match category {
            "Apps" => true,
            "OS" | "Security" => false,
            _ => return None,
        };
        Some(Self { number, title, app })
    }

    fn status(&self, a: &Agent, queued: bool, latest: bool) -> &'static str {
        if queued {
            return "Connecting to Violet Agent…";
        }
        if self.app {
            a.builds.label(self.number, std::time::Instant::now()).unwrap_or(
                if a.session.is_none() && a.builds.unknown() { violet::faceplate::building::WAITING } else { "App creation requested" })
        } else {
            "Mission sent to Violet Agent"
        }
    }

    fn draw(&self, cv: &mut Canvas, f: &Typography, x: f32, y: f32, w: f32, status: &str) {
        let d = &fp::look().opposite;
        let inset = tokens::space::S16;
        let side = 36.;
        let top = y + (MISSION_CARD_HEIGHT - side) / 2.;
        let left = x + inset;
        fp::plate(cv, fp::bounds(x, y, w, MISSION_CARD_HEIGHT), d.key);
        cv.round_rect(fp::bounds(left, top, side, side), 8. * fp::SCALE, violet::mix(d.key, d.accent, 0.20));
        // Four blocks assembling into an app tile. The last block is offset.
        for (dx, dy) in [(10., 10.), (19., 8.), (10., 19.), (19., 19.)] {
            cv.round_rect(fp::bounds(left + dx, top + dy, 7., 7.), 1.5 * fp::SCALE, d.accent);
        }
        let label = fp::t().label;
        let title = fp::t().body;
        let text_x = left + side + tokens::space::S12;
        let room = x + w - inset - text_x;
        let text_y = y + (MISSION_CARD_HEIGHT - title.line - label.line - 3.) / 2.;
        f.label(cv, title, &f.fit(title, self.title, room), text_x, text_y, d.ink_1);
        f.label(cv, label, &f.fit(label, status, room), text_x, text_y + title.line + 3., d.ink_2);
    }
}

/// The conversation (os.css .ag-log in an `fp-screen window`): a window as wide as the boxes
/// (margin to margin, corner 8) from under the two keys to the seam over the text box. In it
/// 16 above and below and 16 between: your words in a key box at the right, at most 80 % wide,
/// padded 12 and 16; the agent's at the window's inset (12), at most 92 % wide. Short, it rests
/// at the foot; long, it scrolls and stays at its end while words come. While the agent thinks
/// the ring stands where its answer will be; while it speaks the ring stays over its words.
fn draw_log(a: &Agent, cv: &mut Canvas, f: &Typography, top: f32, now: Instant) {
    let dress = &fp::look().opposite;
    let (x, w) = (tokens::layout::MARGIN, FULL);
    let foot = top - tokens::layout::SEAM;
    let view = (foot - WINDOW_TOP).max(0.);
    let body = fp::t().body;
    let (pad, pad_lg, gap) = (tokens::layout::PAD, tokens::layout::PAD_LG, tokens::space::S16);
    let queued = queued_mission(a);
    let said: Vec<(bool, &str)> = a.lines.iter().map(|(b, v)| (*b, v.as_str()))
        .chain(a.partial.as_deref().map(|s| (false, s)))
        .chain(queued.filter(|text| !a.lines.iter().any(|(user, line)| *user && line == *text)).map(|text| (true, text)))
        .collect();
    let ringed = pending(a, &said);
    let items: Vec<_> = said.iter().copied()
        .chain(std::iter::once((false, "")).filter(|_| ringed == Some(said.len())))
        .enumerate()
        .map(|(i, (you, text))| {
            let card = if you { MissionCard::from_brief(text) } else { None };
            let rows = if card.is_some() { Vec::new() } else {
                lines(f, text, if you { 0.8 * w - 2. * pad_lg } else { 0.92 * w - 2. * pad })
            };
            (you, ringed == Some(i), rows, card)
        })
        .collect();
    let heights: Vec<_> = items.iter().map(|(you, ring, rows, card)| {
        if card.is_some() { MISSION_CARD_HEIGHT } else { item_height(*you, *ring, rows.len()) }
    }).collect();
    // the log's own 16 above and below, and under it the display zone's 24 (fp-display, window)
    let total = gap + heights.iter().sum::<f32>() + gap * items.len().saturating_sub(1) as f32 + gap + tokens::layout::STACK_LG;
    let most = (total - view).max(0.);
    let mut log = a.composer.log.borrow_mut();
    // your words just sent come in (the conversation's jump to its end is covered by them)
    if let Some(seen) = a.composer.lines_seen.replace(Some(a.lines.len())) {
        if a.lines.len() > seen && a.lines.last().is_some_and(|l| l.0) {
            a.composer.you_in.set(Some((a.lines.len() - 1, now)));
        }
    }
    let entering = a.composer.you_in.get().map(|(i, at)| (i, motion::you_in(now.saturating_duration_since(at).as_secs_f32())));
    let held = a.composer.touch.is_some_and(|t| t.scrolling);
    log.scroll.resize(view.max(1.), most);
    if log.scroll.moving() {
        log.scroll.step(now);
    } else if !held && log.at_end {
        // at its end it stays there while words come (os/agent.js scrollEnd)
        log.scroll.set(most);
    }
    if !held && !log.scroll.moving() {
        log.at_end = log.scroll.offset() >= most - 0.5;
    }
    log.height = total;
    log.view = view;
    let mut y = WINDOW_TOP + (view - total).max(0.) - log.scroll.offset() + gap;
    drop(log);
    cv.set_clip(fp::bounds(x, WINDOW_TOP, w, view));
    let mut ring_at = None;
    for (n, ((you, ring, rows, card), h)) in items.iter().zip(heights).enumerate() {
        if *ring {
            ring_at = Some(y);
        }
        if y + h > WINDOW_TOP && y < foot {
            if let Some(card) = card {
                let latest = n + 1 == said.len();
                let status = card.status(a, latest && queued.is_some(), latest);
                card.draw(cv, f, x + 0.08 * w, y, 0.92 * w, status);
            } else if *you {
                let text_w = rows.iter().map(|r| f.width(body, r)).fold(0., f32::max);
                let bw = (text_w + 2. * pad_lg).ceil().min(0.8 * w);
                let words = |cv: &mut Canvas, y: f32| {
                    fp::plate(cv, fp::bounds(x + w - bw, y, bw, h), dress.key);
                    for (i, row) in rows.iter().enumerate() {
                        f.label(cv, body, row, x + w - bw + pad_lg, y + pad + body.line * i as f32, dress.ink_1);
                    }
                };
                match entering {
                    // just sent: they rise 36 from 0.92 of their size round their bottom right
                    // corner and fade in (agent.js:200)
                    Some((i, e)) if i == n && e < 1. => {
                        let y = y + 36. * (1. - e);
                        let frame = fp::bounds(x + w - bw, y, bw, h);
                        popped(&a.composer, cv, &[(frame, fp::look().corner.key, dress.key)], (x + w, y + h), 0.92 + 0.08 * e, e, |s| words(s, y));
                    }
                    _ => words(cv, y),
                }
            } else {
                let words = if *ring { y + PENDING_SIDE + tokens::space::S8 } else { y };
                for (i, row) in rows.iter().enumerate() {
                    f.label(cv, body, row, x + pad, words + body.line * i as f32, dress.ink_1);
                }
            }
        }
        y += h + gap;
    }
    // the ring where the answer will stand: in the accent, its comet running while it thinks
    let mut ring = a.composer.pending_ring.borrow_mut();
    match ring_at {
        Some(ry) => {
            let (mode, level) = pending_state(a);
            ring.step(mode, level, now);
            // it comes in: 12 below its place and clear, after 120 ms on the ease-out (agent.js:192)
            let came = match a.composer.ring_in.get() {
                Some(at) => at,
                None => {
                    a.composer.ring_in.set(Some(now));
                    now
                }
            };
            let e = motion::ring_in(now.saturating_duration_since(came).as_secs_f32());
            let ry = ry + 12. * (1. - e);
            if e > 0. && ry + PENDING_SIDE > WINDOW_TOP && ry < foot {
                ring.dust.draw(cv, x + pad, ry, PENDING_SIDE, violet::mix(dress.chassis, dress.accent, e));
                if e >= 1. {
                    a.composer.pending_drawn.set(Some(RingDrawn { x: x + pad, y: ry, side: PENDING_SIDE, window: (x, WINDOW_TOP, w, view), corners: true, word: false }));
                }
            }
        }
        None => {
            a.composer.ring_in.set(None);
            ring.hide()
        }
    }
    drop(ring);
    cv.reset_clip();
    round_corners(cv, x, WINDOW_TOP, w, view, fp::look().corner.plate, dress.chassis);
}

/// The ring where the answer will stand: its comet while the agent thinks (or has not begun to
/// speak), the agent's voice in it while it speaks.
fn pending_state(a: &Agent) -> (dust::Mode, f32) {
    let speaking = a.speaking || a.activity == Activity::Speaking;
    if a.activity == Activity::Thinking || !speaking { (dust::Mode::Think, 0.) } else { (dust::Mode::Speak, a.out_level) }
}

/// What moves on the conversation now. Only its rings (the one where the answer will stand while
/// the agent thinks or speaks into it, the one over the first words while a voice is in it):
/// their own squares; the conversation scrolling on, the two sides along the top edge, or a menu
/// or line over the window: whole.
fn conversation_motion(a: &Agent) -> Motion {
    let edit = &a.composer;
    if !edit.lively() {
        return Motion::Still;
    }
    let sides = !edit.sides_off.get() && edit.sides.borrow().edge.phase != fp::edge::Phase::Idle;
    if sides || edit.log.borrow().scroll.moving() {
        return Motion::Whole;
    }
    let over = edit.menu || edit.attachment_menu || a.models.open || !edit.message.is_empty();
    // (a ring that moves but was not drawn whole at rest in the last frame, coming in say: whole)
    let drawn = |ring: &RefCell<Ring>, at: &Cell<Option<RingDrawn>>| !ring.borrow().lively() || at.get().is_some();
    if !over && drawn(&edit.first_ring, &edit.first_drawn) && drawn(&edit.pending_ring, &edit.pending_drawn) {
        Motion::Parts
    } else {
        Motion::Whole
    }
}

/// The conversation's rings that move, alone over the last whole frame: each square in the
/// casing, the ring stepped on and drawn as a whole frame would draw it, the window's corners
/// painted back over it.
fn conversation_parts(a: &Agent, cv: &mut Canvas, f: &Typography, now: Instant) -> Option<Vec<violet::Rect>> {
    let edit = &a.composer;
    let dress = &fp::look().opposite;
    let in_studio = studio::on();
    let (first_mode, first_level, accent) = if in_studio { let (m, l) = studio::first_state(a); (m, l, false) } else { first_state(a) };
    let (pending_mode, pending_level) = if in_studio { studio::pending_state(a) } else { pending_state(a) };
    let (first_ink, pending_ink, ground) = if in_studio {
        (studio::WHITE, studio::WHITE, studio::BLACK)
    } else {
        (if accent { dress.accent } else { dress.ink_1 }, dress.accent, dress.chassis)
    };
    let rings = [
        (&edit.first_ring, edit.first_drawn.get(), first_mode, first_level, first_ink),
        (&edit.pending_ring, edit.pending_drawn.get(), pending_mode, pending_level, pending_ink),
    ];
    let moving: Vec<_> = rings.into_iter().filter(|(ring, ..)| ring.borrow().lively()).collect();
    let mut squares = Vec::with_capacity(moving.len());
    for (_, drawn, ..) in &moving {
        squares.push(drawn.as_ref()?.square());
    }
    if notice_over(a, f, &squares) {
        return None;
    }
    let corner = fp::look().corner.plate;
    for ((ring, drawn, mode, level, ink), &square) in moving.into_iter().zip(&squares) {
        let Some(at) = drawn else { continue };
        cv.set_clip(square);
        cv.fill(square, ground);
        let mut ring = ring.borrow_mut();
        ring.step(mode, level, now);
        ring.paint(cv, at.x, at.y, at.side, ink);
        if at.word {
            studio::thinking_word(cv, f, at.y, now);
        }
        let (wx, wy, ww, wh) = at.window;
        // (only when the square reaches a corner's rows; its columns are the ring's anyway)
        if at.corners && (at.y < wy + corner || at.y + at.side > wy + wh - corner) {
            round_corners(cv, wx, wy, ww, wh, corner, dress.chassis);
        }
    }
    cv.reset_clip();
    Some(squares.into_iter().filter(|r| !r.is_empty()).collect())
}

/// What moves on the agent's screen in front: the conversation once paired, else the pairing
/// screen (`Motion`).
pub fn motion(a: &Agent) -> Motion {
    if let Some(s) = a.sheet.as_ref() {
        return pairsheet::motion(a, s);
    }
    if a.paired() { conversation_motion(a) } else { pairing_motion(a) }
}

/// Draw only what moves (`motion` said Parts) over the last whole frame the canvas still holds,
/// and say which rectangles to present (device px); None: draw the screen whole instead.
pub fn parts(a: &Agent, cv: &mut Canvas, f: &Typography, now: Instant) -> Option<Vec<violet::Rect>> {
    if motion(a) != Motion::Parts {
        return None;
    }
    if let Some(s) = a.sheet.as_ref() {
        return pairsheet::parts(a, s, cv, now);
    }
    if a.paired() { conversation_parts(a, cv, f, now) } else { pairing_parts(a, cv, f, now) }
}

/// A notice stands over one of these rectangles (or comes out of the island over it): the
/// screen is drawn whole, the notice over everything.
fn notice_over(a: &Agent, f: &Typography, parts: &[violet::Rect]) -> bool {
    let Some(n) = a.notice.as_ref() else { return false };
    let ((x, y, w, h), _) = fp::parts::notice_frames(f, &n.heading, &n.message, None, fp::parts::NOTICE_TOP);
    let over = fp::bounds(x, y - 44., w, h + 44.);
    parts.iter().any(|r| r.touches(over))
}

/// How high an item of the conversation is: your words in their box, padded 12 above and
/// below; the agent's words as they are, under the ring (48, then 8) while it thinks or speaks.
fn item_height(you: bool, ring: bool, rows: usize) -> f32 {
    let words = fp::t().body.line * rows as f32;
    if you {
        words + 2. * tokens::layout::PAD
    } else if ring {
        PENDING_SIDE + if rows > 0 { tokens::space::S8 + words } else { 0. }
    } else {
        words
    }
}

/// Which item of what was said carries the ring (an index one past the end: the ring alone,
/// after everything). While the agent thinks: alone, where its answer will be. While it
/// speaks: over the words it is saying (the partial line, or its last line if that is the
/// agent's), else alone. Otherwise none.
fn pending(a: &Agent, said: &[(bool, &str)]) -> Option<usize> {
    let speaking = a.speaking || a.activity == Activity::Speaking;
    pending_index(a.activity == Activity::Thinking, speaking, said)
}

fn pending_index(thinking: bool, speaking: bool, said: &[(bool, &str)]) -> Option<usize> {
    if thinking {
        Some(said.len())
    } else if speaking {
        match said.last() {
            Some((false, _)) => Some(said.len() - 1),
            _ => Some(said.len()),
        }
    } else {
        None
    }
}

/// Is there a conversation (the first screen shows what could be asked instead).
fn has_talk(a: &Agent) -> bool {
    a.lines.iter().any(|(user, _)| *user) || a.partial.is_some() || queued_mission(a).is_some()
}

fn queued_mission(a: &Agent) -> Option<&str> {
    a.pending_send.as_deref().filter(|text| MissionCard::from_brief(text).is_some())
}

/// The two sides along the top edge over the agent's own screen, with the edge chosen
/// (`agentForm: edge`; os/agent.js: they stay and frame the screen, in the print of what lies
/// under them). Nothing while the agent is idle.
fn draw_sides(a: &Agent, cv: &mut Canvas, dress: &fp::Roles) {
    let look = fp::look();
    let mut sides = a.composer.sides.borrow_mut();
    // Display's edge is over this screen: none of its own under it, out of step with it
    // (display-agent-8). Its own comes into view afresh if Display's goes.
    let off = display_edge(a);
    a.composer.sides_off.set(off);
    if off {
        sides.was = fp::edge::Phase::Idle;
        sides.edge.phase = fp::edge::Phase::Idle;
        sides.stepped = std::time::Instant::now();
        return;
    }
    let phase = if look.is("agentForm", "edge") { phase(a) } else { fp::edge::Phase::Idle };
    let now = std::time::Instant::now();
    let dt = now.duration_since(sides.stepped).as_secs_f32();
    sides.stepped = now;
    if phase != fp::edge::Phase::Idle && sides.was == fp::edge::Phase::Idle {
        sides.edge.start();
    }
    sides.was = phase;
    sides.edge.phase = phase;
    sides.edge.reduced = look.is("reduce", "on");
    // the agent's voice on its side, only while it speaks; yours on your side, half as much
    // unless it listens (os/agent.js:219-220)
    let you = if phase == fp::edge::Phase::Listening { a.level } else { a.level * 0.5 };
    let its = if phase == fp::edge::Phase::Speaking { a.out_level } else { 0. };
    sides.edge.push(its, you);
    sides.edge.step(dt);
    // your side in the print of what lies under it, `ink-1` (round 27; it was ink-2 and faint)
    sides.edge.draw(cv, 0., dress.accent, dress.ink_1);
}

// ---------------------------------------------------------------- pairing (HANDOFF @fcf999b, 2)

/// The theme of the agent's dress: ash, unless its shade is the theme's own (`agentShade: warm`).
fn pair_theme() -> &'static fp::themes::Theme {
    let look = fp::look();
    if look.is("agentShade", "grey") {
        fp::themes::THEMES.iter().find(|t| t.name == "ash").unwrap_or(look.theme)
    } else {
        look.theme
    }
}

/// The pairing screen's dress (os/apps/handset.js `pairing`): the other appearance of the
/// agent's theme, as a pane of its own (no grey shade over it).
fn pair_dress() -> fp::Roles {
    if studio::on() {
        return studio::pair_dress();
    }
    let theme = pair_theme();
    if fp::look().dark { theme.light } else { theme.dark }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Pairing {
    Code,
    Scan,
    NoCamera,
    Pairing,
}

fn pair_mode(a: &Agent) -> Pairing {
    if a.invitation.is_some() {
        Pairing::Pairing
    } else if a.scanning.is_some() {
        if a.camera_failed { Pairing::NoCamera } else { Pairing::Scan }
    } else {
        Pairing::Code
    }
}

/// The key at the foot (`fp-button shape="block" size="key"`): the margin at the sides, a
/// module high, 12 above the bottom edge.
fn foot_key() -> (f32, f32, f32, f32) {
    foot_key_in(studio::on())
}
fn foot_key_in(in_studio: bool) -> (f32, f32, f32, f32) {
    if in_studio {
        // (Studio: the black key, 63 high)
        let h = studio::FOOT_H;
        return (tokens::layout::MARGIN, tokens::device::HANDSET.height - tokens::layout::MARGIN - h, FULL, h);
    }
    let h = tokens::module(tokens::device::HANDSET.width, tokens::layout::COLS_COMPACT);
    (tokens::layout::MARGIN, tokens::device::HANDSET.height - tokens::layout::MARGIN - h, FULL, h)
}

/// On the emulator only (no camera there): a key that pairs with the Mac it runs on, at the
/// right of the key that closes. Not in the design; the phone never shows it.
fn local_key(f: &Typography, a: &Agent) -> (f32, f32, f32, f32) {
    let w = f.width(fp::t().label, local_word(a)) + 2. * tokens::space::S20;
    (tokens::device::HANDSET.width - tokens::layout::MARGIN - w, HEAD_KEY.1, w, HEAD_KEY.2)
}

fn local_word(a: &Agent) -> &'static str {
    if a.local_pending { "Looking for this Mac…" } else { "Connect to this Mac" }
}

/// What a finger on the pairing screen is on.
pub fn pair_hit(a: &Agent, f: &Typography, x: f32, y: f32) -> Option<Press> {
    let mode = pair_mode(a);
    if studio::on() {
        // (Studio, item 45: the close key where Settings has its back key; the grey key at the
        // foot while there is one)
        let (kx, ky, kw, kh) = studio_foot_key();
        let (lx, ly, lw, lh) = local_key(f, a);
        return if in_box(studio_close_key(), x, y) {
            Some(Press::Close)
        } else if mode != Pairing::Pairing && x >= kx && x < kx + kw && y >= ky && y < ky + kh {
            Some(Press::Foot)
        } else if a.emulator && mode == Pairing::Code && x >= lx && x < lx + lw && y >= ly && y < ly + lh {
            Some(Press::Local)
        } else {
            None
        };
    }
    let (kx, ky, kw, kh) = foot_key();
    let (lx, ly, lw, lh) = local_key(f, a);
    if in_key(HEAD_KEY, x, y) {
        Some(Press::Close)
    } else if mode != Pairing::Pairing && x >= kx && x < kx + kw && y >= ky && y < ky + kh {
        Some(Press::Foot)
    } else if a.emulator && mode == Pairing::Code && x >= lx && x < lx + lw && y >= ly && y < ly + lh {
        Some(Press::Local)
    } else {
        None
    }
}

/// What the next frame of an agent's screen has to draw when nothing new is to be said: nothing
/// (it is still), only the parts that move (the pairing screen's small ring, its ring of dust
/// while it pairs, its code arriving: as fp-spinner and the CSS animations of the reference,
/// which repaint their own element and nothing else), or the screen whole.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Motion {
    Still,
    Parts,
    Whole,
}

/// Where the pairing screen's moving parts stood when it was last drawn whole (logical px).
#[derive(Clone, Copy, PartialEq, Debug)]
struct PairDrawn {
    mode: Pairing,
    /// The plate's top, and how high it is (the code's plate 3.6 modules, else square).
    plate: f32,
    high: f32,
    /// The relay's row: its top and height.
    relay: f32,
    row: f32,
    /// Where the display is cut over the deck's key (None while it pairs: no key there).
    cut: Option<f32>,
    /// The relay was being reached: the small ring turned in its row.
    spinning: bool,
    /// The code stood whole (it had arrived, or motion is reduced).
    code_whole: bool,
}

impl PairDrawn {
    /// The small ring's own square in the relay's row: fp-spinner sm, 20 across, centred 16 in
    /// from the row's right edge, with a point of room round its stroke's caps.
    fn spinner(&self) -> (f32, f32, violet::Rect) {
        let (cx, cy) = if studio::on() {
            studio::relay_trail(self.relay, SPINNER)
        } else {
            (tokens::layout::MARGIN + FULL - tokens::layout::PAD_LG - SPINNER / 2., self.relay + self.row / 2.)
        };
        let half = SPINNER / 2. + 1.;
        (cx, cy, fp::bounds(cx - half, cy - half, 2. * half, 2. * half))
    }
    /// The small ring can be seen: its square is not under the deck's cut (Scan: the relay's
    /// row begins under it, as in pair-scan).
    fn spinner_seen(&self) -> bool {
        self.spinning && !self.spinner().2.intersect(self.clip()).is_empty()
    }
    /// The ring of dust while it pairs: 96 across in the middle of the plate (its top left, and
    /// its box: the dust is cut at the box, as the reference's canvas cuts it).
    fn ring_at(&self) -> (f32, f32) {
        (tokens::layout::MARGIN + (FULL - PAIRING_RING) / 2., self.plate + (self.high - PAIRING_RING) / 2.)
    }
    fn ring(&self) -> violet::Rect {
        let (x, y) = self.ring_at();
        fp::bounds(x, y, PAIRING_RING, PAIRING_RING)
    }
    /// The code's square on its plate (the plate's corners lie outside it).
    fn code(&self) -> (f32, f32, f32) {
        (tokens::layout::MARGIN + (FULL - self.high) / 2., self.plate, self.high)
    }
    /// Where drawing is cut: over the deck's key, or nowhere.
    fn clip(&self) -> violet::Rect {
        self.cut.map_or(fp::bounds(0., 0., tokens::device::HANDSET.width, tokens::device::HANDSET.height), |cut| fp::bounds(0., 0., tokens::device::HANDSET.width, cut))
    }
}

/// fp-spinner sm: 20 across.
const SPINNER: f32 = tokens::size::ICON_SM;
/// The agent's ring of fine dust in the plate while it pairs (handset.js: `.hs-ringing`, 96).
const PAIRING_RING: f32 = tokens::space::S96;

/// What moves on the pairing screen now: the code arriving, the agent's ring while it pairs and
/// the small ring while the relay is being reached are its parts; the two sides along the top
/// edge (drawn by this screen only where Display's edge is not there) move the screen whole, as
/// on the conversation. News the screen has not drawn yet (its mode, the relay reached or lost)
/// asks for it whole.
fn pairing_motion(a: &Agent) -> Motion {
    let edit = &a.composer;
    if studio::on() {
        return pairing_studio_motion(a);
    }
    if !edit.sides_off.get() && edit.sides.borrow().edge.phase != fp::edge::Phase::Idle {
        return Motion::Whole;
    }
    let Some(d) = edit.pair.drawn.get() else { return Motion::Whole };
    if d.mode != pair_mode(a) || d.spinning == a.relay_shown() {
        return Motion::Whole;
    }
    if fp::look().is("reduce", "on") {
        return Motion::Still;
    }
    if d.mode == Pairing::Pairing || d.spinner_seen() || (d.mode == Pairing::Code && !d.code_whole) {
        Motion::Parts
    } else {
        Motion::Still
    }
}

/// Draw only what moves on the pairing screen at `now` over its last whole frame, which the
/// canvas still holds, and say which rectangles of the screen (device px) to present. None when
/// the screen must be drawn whole instead (it was not drawn whole last, or a notice stands over
/// a part).
fn pairing_parts(a: &Agent, cv: &mut Canvas, f: &Typography, now: Instant) -> Option<Vec<violet::Rect>> {
    let view = &a.composer.pair;
    if studio::on() {
        let d = view.studio_drawn.get()?;
        let rects: Vec<violet::Rect> = [d.ring, d.big].iter().flatten().map(|&(cx, cy)| fp::bounds(cx - 30., cy - 30., 60., 60.)).collect();
        if notice_over(a, f, &rects) {
            return None;
        }
        return Some(pairsheet::ring_parts(cv, d.ring, d.big, now));
    }
    let mut laid = view.drawn.get()?;
    let d = pair_dress();
    let clip = laid.clip();
    let ring = (laid.mode == Pairing::Pairing).then(|| laid.ring());
    let code = (laid.mode == Pairing::Code && !laid.code_whole).then(|| laid.code());
    let spinner = laid.spinner_seen().then(|| laid.spinner());
    let mut parts: Vec<violet::Rect> = Vec::with_capacity(3);
    parts.extend(ring);
    parts.extend(code.map(|(x, y, side)| fp::bounds(x, y, side, side)));
    parts.extend(spinner.map(|(_, _, r)| r));
    let parts: Vec<violet::Rect> = parts.into_iter().map(|r| r.intersect(clip)).filter(|r| !r.is_empty()).collect();
    if notice_over(a, f, &parts) {
        return None;
    }
    if let Some(r) = ring {
        cv.set_clip(r.intersect(clip));
        cv.fill(r, d.key);
        let mut dust = view.ring.borrow_mut();
        let (x, y) = laid.ring_at();
        dust.step(dust::Mode::Think, 0., now);
        dust.dust.draw(cv, x, y, PAIRING_RING, d.accent);
    }
    if let Some((x, y, side)) = code {
        let (ink, paper) = code_tones(pair_theme());
        let square = fp::bounds(x, y, side, side);
        cv.set_clip(square.intersect(clip));
        cv.fill(square, paper);
        let shown = view.code_age(now);
        if let Some(code) = view.code(&a.pairing_url()).as_ref() {
            code.draw(cv, x, y, side, ink, paper, shown);
        }
        laid.code_whole = shown.is_none_or(|t| t >= super::code::arrival());
    }
    if let Some((cx, cy, r)) = spinner {
        cv.set_clip(r.intersect(clip));
        cv.fill(r, d.key);
        spinner_at(cv, cx, cy, &d, spin_time(now));
    }
    cv.reset_clip();
    view.drawn.set(Some(laid));
    Some(parts)
}

/// The spinner's time at `now`: seconds since it first turned (0 with reduced motion: it
/// stands, as fp-spinner does then).
fn spin_time(now: Instant) -> f32 {
    static EPOCH: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    if fp::look().is("reduce", "on") {
        return 0.;
    }
    now.saturating_duration_since(*EPOCH.get_or_init(Instant::now)).as_secs_f32()
}

/// fp-spinner sm at (cx, cy) in the relay's row: r 9 of 24, 2 thick, its track the print at 0.2.
fn spinner_at(cv: &mut Canvas, cx: f32, cy: f32, d: &fp::Roles, t: f32) {
    turning(cv, cx, cy, SPINNER * 9. / 24., tokens::size::STROKE_MARK, violet::mix(d.key, d.ink_1, 0.2), d.ink_1, t);
}

/// A turning quarter of a ring on a track (fp-progress ring indeterminate, fp-spinner): the
/// arc starts at the top and turns clockwise once in 800 ms (`--fp-loop-spin`), `t` seconds on.
#[allow(clippy::too_many_arguments)]
fn turning(cv: &mut Canvas, cx: f32, cy: f32, r: f32, width: f32, track: u32, ink: u32, t: f32) {
    use std::f32::consts::{FRAC_PI_2, PI, TAU};
    let (cx, cy, r, width) = (cx * fp::SCALE, cy * fp::SCALE, r * fp::SCALE, width * fp::SCALE);
    cv.ring(cx, cy, r, width, track);
    // (angles: 0 at the right, positive up; clockwise on the screen is falling)
    let to = FRAC_PI_2 - (t / 0.8).fract() * TAU;
    let from = to - FRAC_PI_2;
    let wrap = |v: f32| if v < -PI { v + TAU } else { v };
    let (from, to) = (wrap(from), wrap(to));
    if from <= to {
        cv.arc(cx, cy, r, width, from, to, ink);
    } else {
        cv.arc(cx, cy, r, width, from, PI, ink);
        cv.arc(cx, cy, r, width, -PI, to, ink);
    }
    for end in [from, to] {
        cv.circle(cx + r * end.cos(), cy - r * end.sin(), width / 2., ink);
    }
}

/// Lines as `text-wrap: balance` sets them (fp-heading): as many as the width needs, each as
/// nearly as long as the others.
fn balanced(f: &Typography, style: fp::Style, text: &str, width: f32) -> Vec<String> {
    let rows = fp::parts::wrap(f, style, text, width);
    if rows.len() < 2 {
        return rows;
    }
    let (mut lo, mut hi) = (0., width);
    for _ in 0..16 {
        let mid = (lo + hi) / 2.;
        if fp::parts::wrap(f, style, text, mid).len() > rows.len() { lo = mid } else { hi = mid }
    }
    fp::parts::wrap(f, style, text, hi)
}

/// The steps' words start here: the row's 12, the figure's column of 24, then 12.
const STEP_LEFT: f32 = tokens::layout::MARGIN + tokens::layout::PAD + tokens::space::S24 + tokens::space::S12;

/// Each step's words in lines (wrapped when they need two).
fn step_rows(f: &Typography, list: &[&str]) -> Vec<Vec<String>> {
    let room = tokens::layout::MARGIN + FULL - tokens::layout::PAD_LG - STEP_LEFT;
    list.iter().map(|words| fp::parts::wrap(f, fp::t().label, words, room)).collect()
}

/// A step's row is as high as its lines and 8 above and below, at least a control.
fn step_height(lines: &[String]) -> f32 {
    (fp::t().label.line * lines.len() as f32 + 2. * tokens::space::S8).max(tokens::size::CONTROL_MD)
}

/// The steps counted in a box (`.hs-steps`, round 26): one row a step, at least a control
/// high, the figure in `data` type and `ink-3` in a column of 24, the words in `label` 12
/// after it (wrapped when they need two lines), a hairline between the rows.
fn steps(cv: &mut Canvas, f: &Typography, d: &fp::Roles, y: f32, rows: &[Vec<String>]) {
    let (label, data) = (fp::t().label, fp::t().data);
    let (pad, column) = (tokens::layout::PAD, tokens::space::S24);
    let left = STEP_LEFT;
    let height = rows.iter().map(|r| step_height(r)).sum();
    fp::plate(cv, fp::bounds(tokens::layout::MARGIN, y, FULL, height), d.key);
    let mut top = y;
    for (i, lines) in rows.iter().enumerate() {
        let h = step_height(lines);
        if i > 0 {
            // `box-shadow: inset 0 1px 0 var(--fp-line)`: the row's own top pixel
            fp::parts::hairline(cv, tokens::layout::MARGIN, top + tokens::size::STROKE_HAIR, FULL, d);
        }
        let x = tokens::layout::MARGIN + pad;
        f.label_mid(cv, data, &(i + 1).to_string(), x, x + column, top + (h - data.line) / 2., d.ink_3);
        let first = top + (h - label.line * lines.len() as f32) / 2.;
        for (n, line) in lines.iter().enumerate() {
            f.label(cv, label, line, left, first + label.line * n as f32, d.ink_1);
        }
        top += h;
    }
}

/// Where the pairing screen's parts stand (logical px), from what it says: the heading 16 under
/// its top, the plate 16 under the heading, the steps 16 under the plate, the relay's row 16
/// under the steps (handset.js `pairing`: fp-display gap md), the display cut a seam over the
/// deck's key. pair-code: heading 112, plate 204, steps 511.59, relay 623.59; pair-scan: plate
/// 242 (two lines under "Scan"), steps 594, relay 706, under the cut at 703; pair-pairing: plate
/// 204 (square), steps 556, relay 668.
#[derive(Clone, Debug, PartialEq)]
struct PairLayout {
    /// The heading's first line box, and the lines of its second tone.
    head: f32,
    rows: Vec<String>,
    plate: f32,
    high: f32,
    steps: f32,
    step_rows: Vec<Vec<String>>,
    steps_high: f32,
    relay: f32,
    row: f32,
    cut: Option<f32>,
}

fn pair_layout(f: &Typography, mode: Pairing, secondary: &str, list: &[&str]) -> PairLayout {
    pair_layout_in(studio::on(), f, mode, secondary, list)
}
/// `pair_layout` in Studio (`in_studio`) or not, whichever look is in use.
fn pair_layout_in(in_studio: bool, f: &Typography, mode: Pairing, secondary: &str, list: &[&str]) -> PairLayout {
    let head = if in_studio { studio::pair_head() } else { fp::t().readout_md };
    let top = PAIR_TOP + tokens::layout::STACK_MD;
    let rows = balanced(f, head, secondary, tokens::device::HANDSET.width - 2. * tokens::layout::INSET);
    let plate = top + head.line * (1 + rows.len()) as f32 + tokens::layout::STACK_MD;
    // square, but for the code: 3.6 modules high
    // (Studio: the tiles are 344 across, so the square plates too)
    let square = if in_studio { studio::PAIR_W } else { FULL };
    let high = if mode == Pairing::Code { tokens::module(tokens::device::HANDSET.width, tokens::layout::COLS_COMPACT) * super::code::PLATE_MODULES } else { square };
    let steps = plate + high + tokens::layout::STACK_MD;
    let step_rows = if in_studio { studio::step_rows(f, list) } else { step_rows(f, list) };
    let steps_high = step_rows.iter().map(|r| if in_studio { studio::step_height(r) } else { step_height(r) }).sum::<f32>();
    let relay = steps + steps_high + tokens::layout::STACK_MD;
    // the display ends a seam over the deck's key (fp-screen no-scroll: what does not fit is cut
    // there, as the relay's row is while the camera's view stands)
    let cut = (mode != Pairing::Pairing).then(|| foot_key_in(in_studio).1 - tokens::layout::SEAM);
    let row = if in_studio { studio::RELAY_H } else { fp::look().row };
    PairLayout { head: top, rows, plate, high, steps, step_rows, steps_high, relay, row, cut }
}

/// What the pairing screen says in `mode`: its heading's two tones and its two steps.
fn pair_words(mode: Pairing, name: &str) -> (&'static str, String, [String; 2]) {
    let (primary, secondary) = match mode {
        Pairing::Code => ("Pair", "with your Mac".to_string()),
        Pairing::Scan | Pairing::NoCamera => ("Scan", "the code on your Mac".to_string()),
        Pairing::Pairing => ("Pairing", format!("with {name}")),
    };
    // (handoff round 26: the words are the phone's own states)
    let list = match mode {
        Pairing::Code => ["Open Violet Agent on your Mac".to_string(), "Show it this code to pair".to_string()],
        Pairing::Scan => ["Open Violet Agent on your Mac".to_string(), "Point the camera at the code it shows".to_string()],
        Pairing::NoCamera => ["The camera did not start".to_string(), "Show your own code instead".to_string()],
        Pairing::Pairing => [format!("Found {name}"), "Keys are being exchanged".to_string()],
    };
    (primary, secondary, list)
}

/// The agent's page's own ground (the conversation's casing once paired, else the pairing
/// screen's): Display pours the agent's screen out of the droplet in it and runs it back in in
/// it, so it must be the page's own tone, not the island's (which is out of use) and never a
/// light grey over a dark page (round 4: "the screen flashes as if it were broken").
pub fn page_ground(paired: bool) -> u32 {
    if paired { fp::look().opposite.chassis } else { pair_dress().chassis }
}

/// The camera's picture, turned upright (the sensor lies on its side), filling the square and
/// cut to it.
fn draw_camera(cv: &mut Canvas, frame: Option<&(usize, usize, Vec<u8>)>, x: f32, y: f32, side: f32) {
    let Some((w, h, g)) = frame else { return };
    let r = fp::bounds(x, y, side, side).intersect(cv.bounds());
    // upright the picture is h wide and w tall; scaled to cover
    let scale = (r.width() as f32 / *h as f32).max(r.height() as f32 / *w as f32);
    let (uw, uh) = (*h as f32 * scale, *w as f32 * scale);
    let (ox, oy) = (r.x0 as f32 + (r.width() as f32 - uw) / 2., r.y0 as f32 + (r.height() as f32 - uh) / 2.);
    let width = cv.w;
    for py in r.y0..r.y1 {
        let sx = (((py as f32 - oy) / scale) as usize).min(w - 1);
        for qx in r.x0..r.x1 {
            let sy = h - 1 - (((qx as f32 - ox) / scale) as usize).min(h - 1);
            let v = g[sy * w + sx] as u32;
            cv.px[py as usize * width + qx as usize] = 0xff00_0000 | v << 16 | v << 8 | v;
        }
    }
}

/// Four corner marks 48 in from the plate's corners: two bars each, 32 long and 2 thick.
fn corner_marks(cv: &mut Canvas, x: f32, y: f32, side: f32, ink: u32) {
    let (inset, long, thick) = (tokens::space::S48, tokens::space::S32, tokens::space::S2);
    let r = fp::look().corner.inner * fp::SCALE;
    for (sx, sy) in [(1., 1.), (-1., 1.), (1., -1.), (-1., -1.)] {
        let cx = if sx > 0. { x + inset } else { x + side - inset };
        let cy = if sy > 0. { y + inset } else { y + side - inset };
        let across = if sx > 0. { cx } else { cx - long };
        let down = if sy > 0. { cy } else { cy - long };
        cv.round_rect(fp::bounds(across, if sy > 0. { cy } else { cy - thick }, long, thick), r.min(thick * fp::SCALE / 2.), ink);
        cv.round_rect(fp::bounds(if sx > 0. { cx } else { cx - thick }, down, thick, long), r.min(thick * fp::SCALE / 2.), ink);
    }
}

/// (Studio, item 45) The close key (interactions.pairMac.page: 44 square at (12, 38), as
/// Settings' back key) and the grey key at the foot (12 from the screen's sides and foot, 63).
fn studio_close_key() -> (f32, f32, f32, f32) {
    use violet::faceplate::interactions::pair_mac::page;
    (page::CLOSE_AT[0], page::CLOSE_AT[1], page::CLOSE, page::CLOSE)
}
fn studio_foot_key() -> (f32, f32, f32, f32) {
    let h = fp::studio::KEY_H;
    (fp::studio::FOOT_SIDE, tokens::device::HANDSET.height - fp::studio::FOOT_BOTTOM - h, tokens::device::HANDSET.width - 2. * fp::studio::FOOT_SIDE, h)
}
fn in_box((x0, y0, w, h): (f32, f32, f32, f32), x: f32, y: f32) -> bool {
    x >= x0 && x < x0 + w && y >= y0 && y < y0 + h
}

/// The agent's pairing step as the shared parts name it.
fn studio_step(mode: Pairing) -> pairsheet::Mode {
    match mode {
        Pairing::Code => pairsheet::Mode::Code,
        Pairing::Scan => pairsheet::Mode::Scan,
        Pairing::NoCamera => pairsheet::Mode::NoCamera,
        Pairing::Pairing => pairsheet::Mode::Pairing,
    }
}

/// Pair with your Mac in Studio (item 45; Faceplate os/apps/handset.js `pairPage`, `.pm` of
/// os/looks.css, interactions.pairMac; handoff/screens/studio-pair, -scan, -pairing): a white page
/// of the system's own in the order of every Studio page. The close key where Settings has its back
/// key; the name on one line 92 from the top and 4 under it one sentence at 56 %; the code itself,
/// 288 across, black on the white with its quiet zone (no plate, and it does not arrive on its
/// own), 236 from the top; 16 under it how it stands in words with the small turning ring (no
/// lamp); one grey key at the foot, the other way round. Code, scan and pairing fill the same
/// slots: the square's content crosses over in 0.25 s and the key fades where it stood.
fn pairing_studio(a: &Agent, cv: &mut Canvas, f: &Typography, now: Instant) -> PairDrawn {
    use violet::faceplate::interactions::pair_mac::page;
    let d = pair_dress();
    let mode = pair_mode(a);
    let step = studio_step(mode);
    let view = &a.composer.pair;
    cv.fill(cv.bounds(), fp::studio::GROUND);
    let press = a.composer.press;
    studio::pair_close(cv, (page::CLOSE_AT[0], page::CLOSE_AT[1], page::CLOSE), &d, press == Some(Press::Close));
    if a.emulator && mode == Pairing::Code {
        let (x, y, w, h) = local_key(f, a);
        fp::plate(cv, fp::bounds(x, y, w, h), if press == Some(Press::Local) { d.key_pressed } else { d.key });
        f.label_mid(cv, fp::t().label, local_word(a), x, x + w, y + (h - fp::t().label.line) / 2., d.ink_1);
    }
    let mac = pairsheet::mac_of(a);
    let up = a.relay_shown();
    let w = pairsheet::words(step, &mac, up);
    pairsheet::head(cv, f, page::NAME, &w);
    let from = view.steps.at(step, now);
    let sq = ((360. - page::CODE) / 2., page::CODE_TOP, page::CODE);
    let big = match from {
        Some((was, k)) => {
            pairsheet::crossed(cv, fp::bounds(sq.0, sq.1, sq.2, sq.2), k, |cv| { pairsheet::square(a, f, cv, was, sq, page::VIEW_IN, now); }, |cv| { pairsheet::square(a, f, cv, step, sq, page::VIEW_IN, now); });
            None
        }
        None => pairsheet::square(a, f, cv, step, sq, page::VIEW_IN, now),
    };
    let ring = pairsheet::status(cv, f, page::CODE_TOP + page::CODE + page::STATUS, &w, now);
    // the key: there while it waits, fading where it stands when it pairs
    let keyed = |m: pairsheet::Mode| if pairsheet::keyed(m) { 1. } else { 0. };
    let seen = from.map_or(keyed(step), |(was, k)| keyed(was) + (keyed(step) - keyed(was)) * k);
    let word = if w.swap.is_empty() { from.map_or("", |(was, _)| pairsheet::words(was, &mac, up).swap) } else { w.swap };
    pairsheet::grey_key(cv, f, studio_foot_key(), word, press == Some(Press::Foot), seen);
    draw_sides(a, cv, &d);
    draw_notice(a, cv, f, &d, !fp::look().dark);
    view.studio_drawn.set(from.is_none().then_some(pairsheet::Drawn { mode: step, relay: up, press: None, ring, big }));
    PairDrawn { mode, plate: 0., high: 0., relay: 0., row: 0., cut: None, spinning: !up, code_whole: true }
}

/// What moves on the Studio page now: a step crossing over and news it has not drawn yet move it
/// whole; its turning rings are its parts.
fn pairing_studio_motion(a: &Agent) -> Motion {
    let edit = &a.composer;
    if !edit.sides_off.get() && edit.sides.borrow().edge.phase != fp::edge::Phase::Idle {
        return Motion::Whole;
    }
    if edit.pair.steps.crossing(Instant::now()) {
        return Motion::Whole;
    }
    let (Some(d), Some(_)) = (edit.pair.studio_drawn.get(), edit.pair.drawn.get()) else { return Motion::Whole };
    if d.mode != studio_step(pair_mode(a)) || d.relay != a.relay_shown() {
        return Motion::Whole;
    }
    if fp::look().is("reduce", "on") {
        return Motion::Still;
    }
    if d.ring.is_some() || d.big.is_some() { Motion::Parts } else { Motion::Still }
}

/// Pairing the agent with a Mac (HANDOFF round 26, os/apps/handset.js `pairing`): the key that
/// closes, a two-line heading, the plate (the code in dots on a light plate 3.6 modules high,
/// the camera's view, or the agent's ring while it pairs), the steps counted in a box, the
/// relay's state in a list of one row, and at the foot one key. Drawn whole at `now`; what it
/// drew where is returned for the frames that draw only its moving parts (`pairing_parts`).
fn pairing_at(a: &Agent, cv: &mut Canvas, f: &Typography, now: Instant) -> PairDrawn {
    if studio::on() {
        return pairing_studio(a, cv, f, now);
    }
    let d = pair_dress();
    let theme = pair_theme();
    let mode = pair_mode(a);
    // (9 Dec) in Studio a white page of the system's own (round 42, studio.rs)
    let in_studio = studio::on();
    cv.fill(cv.bounds(), d.chassis);
    let press = a.composer.press;
    let tone = |p: Press| if press == Some(p) { d.key_pressed } else { d.key };
    if in_studio {
        studio::pair_close(cv, HEAD_KEY, &d, press == Some(Press::Close));
    } else {
        square(cv, HEAD_KEY.0, HEAD_KEY.1, HEAD_KEY.2, "chevron-down", tone(Press::Close), d.ink_1, press == Some(Press::Close));
    }
    if a.emulator && mode == Pairing::Code {
        let (x, y, w, h) = local_key(f, a);
        fp::plate(cv, fp::bounds(x, y, w, h), tone(Press::Local));
        f.label_mid(cv, fp::t().label, local_word(a), x, x + w, y + (h - fp::t().label.line) / 2., d.ink_1);
    }
    let name = a.invitation.as_ref().map_or(String::new(), |i| i.name.clone());
    let (primary, secondary, list) = pair_words(mode, &name);
    let laid = pair_layout(f, mode, &secondary, &[list[0].as_str(), list[1].as_str()]);
    // the heading (fp-heading size lg) 16 under the key, at the inset
    if in_studio {
        // (Studio: centred, 17/22)
        studio::pair_heading(cv, f, &d, primary, &laid.rows, laid.head);
    } else {
        let head = fp::t().readout_md;
        f.label(cv, head, primary, tokens::layout::INSET, laid.head, d.ink_1);
        for (i, row) in laid.rows.iter().enumerate() {
            f.label(cv, head, row, tokens::layout::INSET, laid.head + head.line * (i + 1) as f32, d.ink_3);
        }
    }
    // the plate: as wide as the boxes, corner 8; square, but for the code 3.6 modules high
    // (Studio: a grey tile 8 in, 344 across, corner 23)
    let (px, py, side) = if in_studio { (studio::PAIR_X, laid.plate, studio::PAIR_W) } else { (tokens::layout::MARGIN, laid.plate, FULL) };
    let corner = if in_studio { fp::studio::ROW_RADIUS } else { fp::look().corner.tile };
    let plate = |cv: &mut Canvas, h: f32, fill: u32| {
        if in_studio { fp::studio::tile(cv, px, py, side, h, fill) } else { fp::tile(cv, fp::bounds(px, py, side, h), fill) }
    };
    let view = &a.composer.pair;
    if mode == Pairing::Code {
        if view.code_shown.get().is_none() {
            view.code_shown.set(Some(now));
        }
    } else {
        view.code_shown.set(None);
    }
    let up = a.relay_shown();
    let mut drawn = PairDrawn { mode, plate: py, high: laid.high, relay: laid.relay, row: laid.row, cut: laid.cut, spinning: !up, code_whole: true };
    let mut ring = view.ring.borrow_mut();
    if mode != Pairing::Pairing {
        ring.hide();
    }
    cv.set_clip(drawn.clip());
    match mode {
        Pairing::Code => {
            // always light, whatever the screen's colours: a scanner needs dark on light
            let (ink, paper) = code_tones(theme);
            plate(cv, laid.high, paper);
            let shown = view.code_age(now);
            if let Some(code) = view.code(&a.pairing_url()).as_ref() {
                let (x, y, high) = drawn.code();
                code.draw(cv, x, y, high, ink, paper, shown);
            }
            drawn.code_whole = shown.is_none_or(|t| t >= super::code::arrival());
        }
        Pairing::Scan | Pairing::NoCamera => {
            // (Studio: the camera's view on the grey tile, the marks and the words in its inks)
            let dark = if in_studio { d } else { theme.dark };
            plate(cv, side, if in_studio { d.key } else { dark.recess });
            if mode == Pairing::Scan {
                draw_camera(cv, a.preview.as_ref(), px, py, side);
                round_corners(cv, px, py, side, side, corner, d.chassis);
            } else {
                let style = fp::t().label;
                f.label_mid(cv, style, "No camera here", px, px + side, py + (side - style.line) / 2., dark.ink_2);
            }
            corner_marks(cv, px, py, side, dark.ink_1);
        }
        Pairing::Pairing => {
            plate(cv, side, d.key);
            // the agent's ring of fine dust, 96 across, in the accent, its brighter part
            // running round (`createOrb(…, { points: 640, form: 'ring', fine: true })`, think)
            let (x, y) = drawn.ring_at();
            ring.step(dust::Mode::Think, 0., now);
            ring.dust.draw(cv, x, y, PAIRING_RING, d.accent);
        }
    }
    drop(ring);
    // the steps, counted
    if in_studio {
        studio::pair_steps(cv, f, &d, laid.steps, &laid.step_rows);
    } else {
        steps(cv, f, &d, laid.steps, &laid.step_rows);
    }
    // the relay's state: a list of one row with a lamp, or a small ring while it is reached
    let label = fp::t().label;
    let (ry, rh) = (laid.relay, laid.row);
    let said = if up { "Relay connected" } else { "Connecting to the relay" };
    let lamp = tokens::size::LAMP_MD;
    let lamp_at = if in_studio {
        studio::pair_relay(cv, f, &d, ry, said);
        studio::relay_trail(ry, lamp)
    } else {
        fp::tile(cv, fp::bounds(tokens::layout::MARGIN, ry, FULL, rh), d.key);
        f.label(cv, label, said, tokens::layout::MARGIN + tokens::layout::PAD_LG, ry + (rh - label.line) / 2., d.ink_1);
        (tokens::layout::MARGIN + FULL - tokens::layout::PAD_LG - lamp / 2., ry + rh / 2.)
    };
    if up {
        fp::parts::lamp(cv, lamp_at.0, lamp_at.1, lamp, d.active);
    } else {
        let (cx, cy, _) = drawn.spinner();
        spinner_at(cv, cx, cy, &d, spin_time(now));
    }
    cv.reset_clip();
    if laid.cut.is_some() {
        let (word, glyph) = if mode == Pairing::Code { ("Scan the Mac’s code", "camera") } else { ("Show my code instead", "qr") };
        if in_studio {
            studio::pair_key(cv, f, foot_key(), word, glyph, press == Some(Press::Foot));
        } else {
            large_key(cv, f, foot_key(), word, glyph, press == Some(Press::Foot), &d);
        }
    }
    draw_sides(a, cv, &d);
    draw_notice(a, cv, f, &d, !fp::look().dark);
    drawn
}

/// The code's dots and its paper: always dark on light, whatever the screen's colours (a scanner
/// needs dark on light); in Studio black on the grey tile (looks.css `.hs-plate`: #F0F0F0, #000).
fn code_tones(theme: &fp::themes::Theme) -> (u32, u32) {
    if studio::on() { (fp::studio::INK, fp::studio::TILE) } else { (theme.light.ink_1, theme.light.key) }
}

/// The large key of a deck in a dress of its own (parts::large_key takes the phone's boxes):
/// its plate key (pressed: key-pressed, 2 in at every edge), the picture 32 and the word in the
/// key's type with `title` tracking, centred; with `keys: split` the word left, the picture right.
fn large_key(cv: &mut Canvas, f: &Typography, (x, y, w, h): (f32, f32, f32, f32), word: &str, glyph: &str, pressed: bool, d: &fp::Roles) {
    let travel = if pressed { tokens::press::TRAVEL } else { 0. };
    fp::plate(cv, fp::bounds(x + travel, y + travel, w - 2. * travel, h - 2. * travel), if pressed { d.key_pressed } else { d.key });
    let look = fp::look();
    // pressed, the word and the picture shrink with the plate round its middle (parts::key)
    let k = (h - 2. * travel) / h;
    let (x, y, w, h) = (x + w * (1. - k) / 2., y + h * (1. - k) / 2., w * k, h * k);
    let base = look.key_text();
    let style = fp::Style { tracking_em: fp::t().title.tracking_em, size: base.size * k, line: base.line * k, ..base };
    let (side, gap, pad) = (tokens::size::ICON_LG * k, tokens::space::S8 * k, tokens::space::S24 * k);
    let top = y + (h - style.line) / 2.;
    if look.is("keys", "split") {
        let small = side * look.key_icon_scale;
        f.label(cv, style, word, x + pad, top, d.ink_1);
        fp::icon(cv, glyph, x + w - pad - side + (side - small) / 2., y + (h - small) / 2., small, d.ink_1);
    } else {
        let left = x + (w - side - gap - f.width(style, word)) / 2.;
        fp::icon(cv, glyph, left, y + (h - side) / 2., side, d.ink_1);
        f.label(cv, style, word, left + side + gap, top, d.ink_1);
    }
}
/// The conversation as it stands at `now` (the frame's time).
fn draw(a: &Agent, cv: &mut Canvas, f: &Typography, fonts: &Fonts, now: Instant) {
    if studio::on() {
        return studio::draw(a, cv, f, fonts, now);
    }
    cv.fill(cv.bounds(), fp::look().opposite.chassis);
    let edit = &a.composer;
    // (the log and the first screen say again where their rings stand, if they stand)
    edit.pending_drawn.set(None);
    edit.first_drawn.set(None);
    let up = edit.keyboard_at(now);
    let rows = edit.field_rows(f);
    let top = edit.plate_y(rows.len());
    let tools_y = edit.tool_y();
    let field_y = edit.field_y(rows.len());
    let dress = &fp::look().opposite;
    let tone = |p: Press| if edit.press == Some(p) { dress.key_pressed } else { dress.key };
    let _ = tone;
    if !has_talk(a) {
        // the first screen: the agent's figure at rest, the heading, four suggestions
        let first = edit.first(f);
        let style = fp::t().readout_md;
        // what stands above the conversation's window is cut (round 35: no keys over it, so
        // the window's own top: with the keyboard up the ring stands at 64, agent-app-typing)
        let room = WINDOW_TOP;
        // all of it inside the conversation's window: what passes its foot is cut there
        let window = (0., WINDOW_TOP, tokens::device::HANDSET.width, (top - tokens::layout::SEAM - WINDOW_TOP).max(0.));
        cv.set_clip(fp::bounds(window.0, window.1, window.2, window.3));
        // the ring of fine dust, whatever form stands at the top edge; while you talk here it
        // gives way (one figure at a time)
        let mut ring = edit.first_ring.borrow_mut();
        if first.ring >= room && !talking(a) {
            let (mode, level, accent) = first_state(a);
            ring.step(mode, level, now);
            let dress = &fp::look().opposite;
            let x = tokens::layout::MARGIN + FIRST_INSET;
            ring.dust.draw(cv, x, first.ring, FIRST_SIDE, if accent { dress.accent } else { dress.ink_1 });
            edit.first_drawn.set(Some(RingDrawn { x, y: first.ring, side: FIRST_SIDE, window, corners: false, word: false }));
        } else {
            ring.hide();
        }
        drop(ring);
        edit.pending_ring.borrow_mut().hide();
        if first.heading >= room {
            f.label(cv, style, "Ask,", tokens::layout::INSET, first.heading, fp::look().opposite.ink_1);
            for (i, line) in first.lines.iter().enumerate() {
                f.label(cv, style, line, tokens::layout::INSET, first.heading + style.line * (i + 1) as f32, fp::look().opposite.ink_3);
            }
        }
        let module = tokens::module(tokens::device::HANDSET.width, tokens::layout::COLS_COMPACT);
        for (i, (one, two)) in TIPS.iter().enumerate() {
            let x = tokens::layout::MARGIN + (2. * module + 2. * tokens::layout::SEAM) * (i % 2) as f32;
            let sy = first.tips + (module + tokens::layout::SEAM) * (i / 2) as f32;
            if sy < room {
                continue;
            }
            fp::tile(cv, fp::bounds(x, sy, 2. * module + tokens::layout::SEAM, module), fp::look().opposite.key);
            let words = format!("{one} {two}");
            for (n, line) in fp::parts::wrap(f, fp::t().label, &words, 2. * module + tokens::layout::SEAM - 2. * tokens::layout::PAD_LG).iter().enumerate() {
                f.label(cv, fp::t().label, line, x + tokens::layout::PAD_LG, sy + tokens::layout::PAD + fp::t().label.line * n as f32, fp::look().opposite.ink_1);
            }
        }
        cv.reset_clip();
    } else {
        edit.first_ring.borrow_mut().hide();
        draw_log(a, cv, f, top, now);
    }
    fp::plate(cv, fp::bounds(12., top, 336., tools_y + 40. - top), fp::look().opposite.key);
    for (index, x, w) in edit.chips(f) {
        fp::plate(cv, fp::bounds(x, top + 8., w, 24.), fp::look().opposite.key_well);
        f.label(
            cv,
            fp::t().caption,
            ATTACHMENTS[index].1,
            x + 6.,
            top + 11.,
            fp::look().opposite.ink_1,
        );
        fp::icon(cv, "close", x + w - 15., top + 14., 10., fp::look().opposite.ink_2);
    }
    let field_x = Composer::field_x();
    cv.set_clip(fp::bounds(field_x, field_y, FIELD_W, 24. * rows.len() as f32));
    let entry = edit
        .dictation
        .as_ref()
        .map(|d| {
            if !d.heard.is_empty() {
                d.heard.as_str()
            } else if d.ready {
                "Listening"
            } else if d.finishing {
                "Transcribing…"
            } else {
                "Starting dictation…"
            }
        })
        .unwrap_or_else(|| {
            if edit.draft.is_empty() {
                "Ask the agent"
            } else {
                &edit.draft
            }
        });
    if edit.dictation.is_some() {
        for i in 0..12 {
            let amplitude = edit
                .dictation
                .as_ref()
                .filter(|d| d.ready)
                .map_or(0., |_| a.level);
            let h = (20. * amplitude * (0.25 + 0.75 * ((i as f32 * 2.3).sin()).abs())).max(2.);
            cv.round_rect(
                fp::bounds(field_x + 5. * i as f32, field_y + 12. - h / 2., 3., h),
                3.,
                fp::look().opposite.ink_1,
            );
        }
        // what was heard, 12 after the voice (58 wide, 20 high round the field's middle) and
        // centred on it, in the second ink until there are words
        let ink = if edit.dictation.as_ref().is_some_and(|d| !d.heard.is_empty()) { fp::look().opposite.ink_1 } else { fp::look().opposite.ink_2 };
        let caption = fp::t().caption;
        f.label(cv, caption, entry, field_x + 58. + tokens::space::S12, field_y + 12. - caption.line / 2., ink);
    } else if edit.draft.is_empty() {
        f.label(cv, fp::t().body, entry, field_x, field_y, fp::look().opposite.ink_3)
    } else {
        for (i, row) in rows.iter().enumerate() {
            f.label(cv, fp::t().body, row, field_x, field_y + 24. * i as f32, fp::look().opposite.ink_1);
        }
    }
    cv.reset_clip();
    // a key in the well, pressed, takes 30 % of the ink (parts::key_tones, Tone::Well)
    let well = |on: bool| if on { violet::mix(dress.key_well, dress.ink_1, 0.3) } else { dress.key_well };
    let (plus, mic, send) = (edit.press == Some(Press::Plus), edit.press == Some(Press::Mic), edit.press == Some(Press::Send));
    square(cv, 20., tools_y, 32., "plus", well(plus), dress.ink_1, plus);
    square(
        cv,
        272.,
        tools_y,
        32.,
        if edit.dictation.is_some() {
            "check"
        } else {
            "mic"
        },
        match (edit.dictation.is_some(), mic) {
            (true, false) => dress.strong,
            (true, true) => dress.strong_pressed,
            (false, on) => well(on),
        },
        if edit.dictation.is_some() {
            dress.on_strong
        } else {
            dress.ink_1
        },
        mic,
    );
    // the orange key: the accent of the agent's dress, lit from its corner and grained as
    // every accent key is (the library's surface, round 25)
    let glyph = if !edit.draft.trim().is_empty() || !edit.attachments.is_empty() {
        "arrow-up"
    } else if talking(a) {
        // talking with it here: the key stops
        "stop"
    } else {
        "wave"
    };
    let (kx, side) = (308., tokens::size::CONTROL_SM);
    let step = fp::parts::grain_step();
    edit.grain_drawn.set(step);
    // its glyph changed: it pops, 0.8 → 1.08 → 1 round its middle (agent.js:306)
    let (was, _) = edit.key_pop.get();
    if was != glyph {
        edit.key_pop.set((glyph, if was.is_empty() { None } else { Some(now) }));
    }
    let pop = edit.key_pop.get().1.map_or(1., |at| motion::key_pop(now.saturating_duration_since(at).as_secs_f32()));
    // pressed, it travels 2 px per edge in the accent's pressed tone, its icon with it
    let travel = if send { tokens::press::TRAVEL } else { 0. };
    let fill = if send { dress.accent_pressed } else { dress.accent };
    let key = fp::bounds(kx + travel, tools_y + travel, side - 2. * travel, side - 2. * travel);
    let small = tokens::size::ICON_XS * (side - 2. * travel) / side;
    let orange = |cv: &mut Canvas| {
        fp::parts::grain_surface(cv, key, fp::look().corner.key * fp::SCALE, fill, step);
        fp::icon(cv, glyph, kx + (side - small) / 2., tools_y + (side - small) / 2., small, dress.on_accent);
    };
    popped(edit, cv, &[(key, fp::look().corner.key, fill)], (kx + side / 2., tools_y + side / 2.), pop, 1., orange);
    if !edit.message.is_empty() {
        f.label(cv, fp::t().caption, &f.fit(fp::t().caption, &edit.message, 312.), 24., top - 22., fp::look().opposite.ink_2)
    }
    a.models.draw(cv,f,tools_y,false);
    if !edit.typing {
        fp::home_indicator(cv)
    }
    if up >= 1. {
        edit.keys.draw_dark(cv, fonts)
    } else if up > 0. {
        // the keyboard drawn standing, then put as far down as it still is
        let down = fp::px((1. - up) * violet::keyboard::HEIGHT);
        let mut s = edit.scratch(cv.w, cv.h);
        // what lies under the tray's round top corners where it will stand (the page): lifted
        // into the scratch first, or its leftovers showed in the corners as it rose and fell
        motion::raised(&mut s, cv, violet::keyboard::TOP, down, violet::keyboard::TRAY_CORNER);
        edit.keys.draw_dark(&mut s, fonts);
        motion::lowered(cv, &s, violet::keyboard::TOP, down);
    }
    // the menu of the plus key opens above it, from its corner by the key
    let mut pop = edit.attach_pop.get();
    if edit.attachment_menu { pop.show(now) } else { pop.hide(now) }
    if let Some((scale, alpha)) = pop.frame(now) {
        let start = tools_y - ATTACH_MENU_ABOVE;
        let frame = fp::bounds(20., start, attach_menu_w(f), ATTACH_MENU_H);
        let dress = &fp::look().opposite;
        popped(edit, cv, &[(frame, fp::look().corner.key, dress.strong)], (20., start + ATTACH_MENU_H), scale, alpha, |cv| draw_attach_menu(cv, f, start));
    }
    edit.attach_pop.set(pop);
    // the conversation's menu opens under the key at the top right, from its corner
    let mut pop = edit.menu_pop.get();
    if edit.menu { pop.show(now) } else { pop.hide(now) }
    if let Some((scale, alpha)) = pop.frame(now) {
        let labels = menu(a);
        let plates: Vec<_> = (0..labels.len()).map(|i| (fp::bounds(92., 97. + 52. * i as f32, 256., 48.), fp::look().corner.key, fp::look().opposite.key)).collect();
        popped(edit, cv, &plates, (348., 97.), scale, alpha, |cv| {
            for (i, label) in labels.iter().enumerate() {
                let y = 97. + 52. * i as f32;
                fp::plate(cv, fp::bounds(92., y, 256., 48.), fp::look().opposite.key);
                f.label(cv, fp::t().body, label, 108., y + 12., fp::look().opposite.ink_1)
            }
        });
    }
    edit.menu_pop.set(pop);
    // over everything: the two sides along the top edge, then a notice
    let dress = fp::look().opposite;
    draw_sides(a, cv, &dress);
    draw_notice(a, cv, f, &dress, !fp::look().dark);
}
/// The menu of the plus key: the strong plate with its own print (os/menu.js), in the agent's
/// dress, its rows of 44 separated by a hairline (fp-menu-item), the last without.
fn draw_attach_menu(cv: &mut Canvas, f: &Typography, start: f32) {
    let dress = &fp::look().opposite;
    let (row, label, icon_side) = (tokens::size::ROW_SM, fp::t().label, tokens::size::ICON_SM);
    let menu_w = attach_menu_w(f);
    fp::plate(cv, fp::bounds(20., start, menu_w, ATTACH_MENU_H), dress.strong);
    for (i, (name, _, icon)) in ATTACHMENTS.iter().enumerate() {
        let y = start + i as f32 * row;
        let lead = 20. + tokens::layout::PAD_LG;
        fp::icon(cv, icon, lead, y + (row - icon_side) / 2., icon_side, dress.on_strong);
        f.label(cv, label, name, lead + icon_side + tokens::space::S12, y + (row - label.line) / 2., dress.on_strong);
        if i + 1 < ATTACHMENTS.len() {
            let hair = tokens::size::STROKE_HAIR;
            cv.round_rect_alpha(fp::bounds(20., y + row - hair, menu_w, hair), 0., dress.strong_line, (dress.strong_line >> 24) as f32 / 255.);
        }
    }
}

/// A menu as it opens or closes (`motion::Pop`): at rest drawn as it is; moving, drawn at rest
/// into the scratch screen over its plates' own tones, then put onto the screen at `scale`
/// round `anchor` (logical px) and at `alpha`, cut by its plates (frame, corner, tone).
#[allow(clippy::too_many_arguments)]
fn popped(edit: &Composer, cv: &mut Canvas, plates: &[(violet::Rect, f32, u32)], anchor: (f32, f32), scale: f32, alpha: f32, draw: impl FnOnce(&mut Canvas)) {
    // (at its size: drawn as it is; a pop past its size, 1.08, is scaled too)
    if (scale - 1.).abs() < 0.001 && alpha >= 0.999 {
        draw(cv);
        return;
    }
    let mut s = edit.scratch(cv.w, cv.h);
    for &(frame, _, tone) in plates {
        s.fill(frame, tone);
    }
    draw(&mut s);
    let shapes: Vec<_> = plates.iter().map(|&(frame, corner, _)| (frame, corner * fp::SCALE)).collect();
    motion::scaled(cv, &s, &shapes, (anchor.0 * fp::SCALE, anchor.1 * fp::SCALE), scale, alpha);
}

/// The agent's screen as it stands now: the conversation once paired, else the pairing screen,
/// which comes and goes as a pane from the bottom (handset.js `pane(host, { from: 'bottom' })`,
/// round 27: on the glide). Pairing done, it goes down off the conversation (the last picture
/// of it); unpaired, it comes up over the conversation, both drawn as they are.
pub fn frame(a: &Agent, cv: &mut Canvas, f: &Typography, fonts: &Fonts) {
    frame_at(a, cv, f, fonts, Instant::now())
}

fn frame_at(a: &Agent, cv: &mut Canvas, f: &Typography, fonts: &Fonts, now: Instant) {
    if let Some(s) = a.sheet.as_ref() {
        edit_drawn_clear(a);
        return pairsheet::draw(a, s, cv, f, now);
    }
    let edit = &a.composer;
    let paired = a.paired();
    let mut pane = edit.pane.get();
    match edit.pane_was.replace(Some(paired)) {
        None => pane.set(if paired { 0. } else { 1. }),
        Some(was) if was != paired => {
            if paired && !motion::reduced() {
                let mut last = Canvas::new(cv.w, cv.h);
                last.copy_rows(cv, 0, cv.h as i32);
                *edit.pane_under.borrow_mut() = Some(last);
            }
            if !paired {
                // a new pane: its code arrives anew, ring by ring (Studio: its first step whole)
                edit.pair.code_shown.set(None);
                edit.pair.steps.reset();
            }
            pane.go(!paired, now);
        }
        Some(_) => {}
    }
    let v = pane.at_now(now);
    edit.pane.set(pane);
    let down = fp::px((1. - v) * tokens::device::HANDSET.height);
    if !pane.moving() {
        edit.pane_under.borrow_mut().take();
    }
    // (a screen's parts are drawn alone only over that screen drawn whole and uncovered on the
    // screen itself: not while the pairing pane moves over the conversation)
    let mut drawn = None;
    let alone = !pane.moving();
    if alone {
        if paired { draw(a, cv, f, fonts, now) } else { drawn = Some(pairing_at(a, cv, f, now)) }
    } else if paired {
        draw(a, cv, f, fonts, now);
        if let Some(last) = edit.pane_under.borrow().as_ref() {
            motion::lowered(cv, last, 0, down);
        }
    } else {
        draw(a, cv, f, fonts, now);
        let mut s = edit.scratch(cv.w, cv.h);
        pairing_at(a, &mut s, f, now);
        motion::lowered(cv, &s, 0, down);
    }
    if drawn.is_none() {
        edit.pair.studio_drawn.set(None);
    }
    edit.pair.drawn.set(drawn);
    if !(alone && paired) {
        edit.pending_drawn.set(None);
        edit.first_drawn.set(None);
    }
}

/// The pairing page's and the conversation's parts were not drawn by the last whole frame (the
/// card over Home was): a frame of parts must not draw them over it.
fn edit_drawn_clear(a: &Agent) {
    let edit = &a.composer;
    edit.pair.drawn.set(None);
    edit.pending_drawn.set(None);
    edit.first_drawn.set(None);
}

/// Talking with the agent here, on its own screen (a voice session while the screen is open).
fn talking(a: &Agent) -> bool {
    a.home_session && !a.muted
}

/// The ring over the first words: ink while it listens, the accent while it thinks and speaks.
/// The screen open, the agent is with you: at rest it listens (agent.js `set('listening')`),
/// with your voice in it only while you talk here.
fn first_state(a: &Agent) -> (dust::Mode, f32, bool) {
    if a.activity == Activity::Thinking {
        (dust::Mode::Think, 0., true)
    } else if a.speaking || a.activity == Activity::Speaking {
        (dust::Mode::Speak, a.out_level, true)
    } else {
        (dust::Mode::Listen, if talking(a) { a.level } else { 0. }, false)
    }
}

/// Display prints the agent's edge now: on a phone whose band lies over the app, while the
/// agent's voice is live (Display's edge is on with the voice: `voice` with its first word 1,
/// main.rs) and the edge is the agent's form.
fn display_edge(a: &Agent) -> bool {
    a.composer.edge_by_display && fp::look().is("agentForm", "edge") && (a.home_session || !a.muted || a.speaking || a.activity == Activity::Speaking)
}

/// What the agent is doing, as the two sides along the top edge show it.
fn phase(a: &Agent) -> fp::edge::Phase {
    if a.activity == Activity::Thinking {
        fp::edge::Phase::Thinking
    } else if a.speaking || a.activity == Activity::Speaking {
        fp::edge::Phase::Speaking
    } else if a.home_session && !a.muted {
        fp::edge::Phase::Listening
    } else {
        fp::edge::Phase::Idle
    }
}

/// The menu of the plus key is as wide as its longest line: the picture's 48 before it, 16
/// after (agent-app-attach: 182).
fn attach_menu_w(f: &Typography) -> f32 {
    48. + ATTACHMENTS.iter().map(|(name, _, _)| f.width(fp::t().label, name)).fold(0., f32::max) + tokens::space::S16
}

fn menu(a: &Agent) -> Vec<String> {
    let mut rows = vec!["New conversation".into()];
    if let Some((_, title)) = &a.built {
        rows.push(format!("Open {title}"))
    }
    rows.push("Unpair Mac".into());
    rows.push("Cancel".into());
    rows
}
impl Agent {
    /// A finger came down (device pixels; `t_us` the runtime's stamp): a key under it takes its
    /// pressed tone; in the conversation's window the finger may become a scroll.
    /// The picker uses the shared keyboard's complete gesture handling, including paging.
    pub fn emoji_touch(&mut self, event: &violet::Event) -> bool {
        use violet::device::{TOUCH_DOWN, TOUCH_MOVE, TOUCH_UP};
        if !matches!(event.kind, TOUCH_DOWN | TOUCH_MOVE | TOUCH_UP) { return false; }
        if event.kind == TOUCH_DOWN {
            self.composer.emoji_gesture = self.paired() && self.composer.typing &&
                self.composer.keys.emoji_open() && event.y >= violet::keyboard::TOP &&
                !self.composer.menu && !self.composer.attachment_menu &&
                self.composer.dictation.is_none() && self.sheet.is_none() && !self.models.open;
        }
        if !self.composer.emoji_gesture { return false; }
        let edit = &mut self.composer;
        let keys = edit.keys.touch(event.kind, event.x, event.y, &edit.draft);
        if event.kind == TOUCH_UP { edit.emoji_gesture = false; }
        for key in keys { self.typed_key(key); }
        self.dirty = true;
        true
    }

    pub fn touch_down(&mut self, x: i32, y: i32, t_us: u64, f: &Typography) {
        if self.sheet.is_some() {
            return self.sheet_down(f, x, y);
        }
        let (lx, ly) = (x as f32 / fp::SCALE, y as f32 / fp::SCALE);
        let now = std::time::Instant::now();
        let talk = has_talk(self);
        let paired = self.paired();
        let press = if paired {
            // (round 35: no keys at the top of the conversation)
            None
        } else {
            pair_hit(self, f, lx, ly)
        };
        let edit = &mut self.composer;
        let on_keys = edit.typing && y >= violet::keyboard::TOP;
        let free = paired && talk && !edit.menu && !edit.attachment_menu && !self.models.open && !on_keys;
        let foot = edit.plate_y(edit.field_rows(f).len()) - tokens::layout::SEAM;
        let scrolling = free && (tokens::layout::MARGIN..tokens::layout::MARGIN + FULL).contains(&lx) && (WINDOW_TOP..foot).contains(&ly);
        let caught = scrolling && edit.log.borrow_mut().scroll.down(ly, fp::scroll::stamp(t_us, now), now);
        // the composer's three keys, where compose_tap takes them
        let tools_y = edit.tool_y();
        let in_studio = studio::on();
        let key_h = if in_studio { studio::KEY_SIDE } else { 40. };
        let tool = (paired && !on_keys && (tools_y..tools_y + key_h).contains(&ly)).then(|| {
            if in_studio {
                studio::tool_at(lx)
            } else if lx >= 306. {
                Some(Press::Send)
            } else if lx >= 268. {
                Some(Press::Mic)
            } else if lx <= 55. {
                Some(Press::Plus)
            } else {
                None
            }
        });
        let press = press.or(tool.flatten());
        edit.press = if caught || edit.menu || edit.attachment_menu { None } else { press };
        // a key is felt and drawn down on the frame the finger lands (fp-button; keyboard.js)
        if let Some(feel) = edit.press.and_then(Press::feel) {
            fp::feel::haptic(feel);
        }
        // the keyboard's touches go to the shared keyboard, which feels and draws the key down and
        // returns what it writes: delete and space at once, a letter as the finger lifts. Send it
        // returns at once too; here it waits for the lift, so sliding off still holds it back.
        let keys = on_keys && paired && !edit.menu && !edit.attachment_menu && edit.dictation.is_none();
        let mut typed = if keys { edit.keys.touch(violet::device::TOUCH_DOWN, x, y, &edit.draft) } else { Vec::new() };
        let send = typed.contains(&Key::Go);
        typed.retain(|k| *k != Key::Go);
        // (Studio) the suggestions scroll sideways under the finger
        let top = edit.plate_y(edit.field_rows(f).len());
        let tips = (in_studio && paired && !talk && !on_keys && !edit.attachment_menu && studio::tip_at(edit, top, lx, ly).is_some()).then(|| {
            let mut g = edit.tips.get();
            let v = if g.moving() { g.advance(now) } else { g.value };
            g.set(v);
            edit.tips.set(g);
            v
        });
        edit.touch = Some(Touch { x: lx, y: ly, scrolling, caught, moved: caught, tips, sideways: false, keys, send });
        for key in typed {
            self.typed_key(key);
        }
        self.dirty = true;
    }

    /// The finger moved: off a key it lets the key go; in the window, past the slop and more
    /// up and down than across, the conversation follows it one to one.
    pub fn touch_move(&mut self, x: i32, y: i32, t_us: u64) {
        let (lx, ly) = (x as f32 / fp::SCALE, y as f32 / fp::SCALE);
        let edit = &mut self.composer;
        let Some(touch) = edit.touch.as_mut() else { return };
        if touch.keys {
            // (sliding from key to key, a second thumb: the keyboard's own model)
            let typed = edit.keys.touch(violet::device::TOUCH_MOVE, x, y, &edit.draft);
            // off send, it is let go and sends nothing, even if the finger comes back
            touch.send &= edit.keys.key_at(x, y) == Some(Key::Go);
            if !touch.send && edit.keys.pressed == Some(Key::Go) {
                edit.keys.pressed = None;
            }
            for key in typed {
                self.typed_key(key);
            }
            self.dirty = true;
            return;
        }
        let (dx, dy) = (lx - touch.x, ly - touch.y);
        if dx.abs().max(dy.abs()) > tokens::press::CANCEL_DISTANCE && (edit.press.take().is_some() | edit.keys.pressed.take().is_some()) {
            self.dirty = true;
        }
        if let Some(from) = touch.tips {
            if !touch.sideways && dx.abs() > tokens::gesture::SLOP && dx.abs() >= dy.abs() {
                touch.sideways = true;
            }
            if touch.sideways {
                // one to one, and past either end a third as far
                let most = studio::tips_most();
                let want = from - dx;
                let at = if want < 0. { want / 3. } else if want > most { most + (want - most) / 3. } else { want };
                let mut g = edit.tips.get();
                g.set(at);
                edit.tips.set(g);
                self.dirty = true;
            }
            return;
        }
        if !touch.scrolling {
            return;
        }
        if !touch.moved && dy.abs() > tokens::gesture::SLOP && dy.abs() >= dx.abs() {
            touch.moved = true;
            edit.press = None;
        }
        let t_us = fp::scroll::stamp(t_us, std::time::Instant::now());
        let mut log = edit.log.borrow_mut();
        if touch.moved {
            log.scroll.moved(ly, t_us);
            self.dirty = true;
        } else {
            log.scroll.sample(ly, t_us);
        }
    }

    /// The finger lifted. True when the touch was the conversation's (it presses nothing).
    pub fn touch_up(&mut self, t_us: u64) -> bool {
        if let Some(s) = self.sheet.as_mut() {
            if s.press_take() {
                self.dirty = true;
            }
            return false;
        }
        let edit = &mut self.composer;
        if let Some(touch) = edit.touch.filter(|t| t.keys) {
            // the letter under the finger is written as it lifts, and send goes if it is still on
            // it; the touch is the keyboard's, so it is no tap
            edit.touch = None;
            edit.press = None;
            let typed = edit.keys.touch(violet::device::TOUCH_UP, 0, 0, &edit.draft);
            for key in typed {
                self.typed_key(key);
            }
            if touch.send {
                self.typed_key(Key::Go);
            }
            self.dirty = true;
            return true;
        }
        if edit.press.take().is_some() | edit.keys.pressed.take().is_some() {
            self.dirty = true;
        }
        let Some(touch) = edit.touch.take() else { return false };
        if let (Some(from), true) = (touch.tips, touch.sideways) {
            // let go: to the nearest suggestion's start, leaning the way it was moved
            let now = std::time::Instant::now();
            let mut g = edit.tips.get();
            let at = g.value;
            g.to(studio::tips_rest(at, at - from), true, 0., now);
            edit.tips.set(g);
            self.dirty = true;
            return true;
        }
        if touch.scrolling {
            let now = std::time::Instant::now();
            let mut log = edit.log.borrow_mut();
            if touch.moved {
                // let go, it runs on by its speed, or comes back from past an end
                log.scroll.up(fp::scroll::stamp(t_us, now), now);
                self.dirty = true;
                return true;
            }
            log.scroll.cancel(now);
        }
        touch.caught
    }

    /// The screen lost the front with a finger on it (Home's gesture took the touch, or the
    /// screen went behind another): no lift will come. No key stays drawn down, and the
    /// conversation is let go as by a lift with no speed (it comes back from past an end), so the
    /// screen is not found pressed or held when it comes back.
    pub fn let_go(&mut self) {
        let edit = &mut self.composer;
        edit.keys.cancel_emoji_touch();
        if edit.emoji_gesture {
            edit.emoji_gesture = false;
            self.dirty = true;
        }
        let pressed = edit.press.take().is_some() | edit.keys.pressed.take().is_some();
        // (a key held when the finger was taken writes nothing, and a held delete stops)
        edit.keys.cancel();
        if let Some(touch) = edit.touch.take() {
            if touch.scrolling {
                edit.log.borrow_mut().scroll.cancel(Instant::now());
            }
            self.dirty = true;
        }
        if pressed {
            self.dirty = true;
        }
    }

    pub fn cancel_dictation(&mut self) {
        if let Some(d) = self.composer.dictation.take() {
            self.send_json(serde_json::json!({"t":"dictation","action":"cancel","id":d.token}));
            self.update_mic();
        }
    }
    fn dictate(&mut self) {
        // the microphone key (agent.js: felt as it is let go, too)
        fp::feel::haptic("press");
        if let Some(d) = self.composer.dictation.as_mut() {
            if !d.finishing {
                d.ready = false;
                d.finishing = true;
                let token = d.token;
                self.update_mic();
                self.send_json(serde_json::json!({"t":"dictation","action":"finish","id":token}));
            }
            return;
        }
        if self.session.is_none() {
            self.composer.message = "Waiting for the paired Mac".into();
            return;
        }
        let token = u32::from_le_bytes(super::secure::random());
        self.end_voice_session(true);
        self.composer.typing = false;
        self.composer.message.clear();
        self.composer.dictation = Some(Dictation {
            token,
            ready: false,
            finishing: false,
            heard: String::new(),
            began: std::time::Instant::now(),
        });
        self.send_json(serde_json::json!({"t":"dictation","action":"start","id":token}));
    }
    pub fn dictation_reply(&mut self, packet: &serde_json::Value) {
        let Some(d) = self.composer.dictation.as_mut() else {
            return;
        };
        if packet["id"].as_u64() != Some(u64::from(d.token)) {
            return;
        }
        if let Some(text) = packet["text"].as_str() {
            d.heard = text.chars().take(1024).collect();
        }
        if packet["ready"] == true && !d.finishing {
            d.ready = true;
        }
        if packet["final"] == true {
            let text = std::mem::take(&mut d.heard);
            self.composer.dictation = None;
            self.composer.typing = true;
            if !text.trim().is_empty() {
                let draft = &mut self.composer.draft;
                if !draft.is_empty() && draft.len() < 1024 {
                    draft.push(' ')
                }
                for ch in text.trim().chars() {
                    if draft.len() + ch.len_utf8() > 1024 {
                        break;
                    }
                    draft.push(ch)
                }
            }
            if let Some(error) = packet["error"].as_str() {
                self.composer.message = error.chars().take(100).collect();
            }
        }
        self.update_mic();
        self.dirty = true;
    }
    /// The keyboard's own time, as at `now`: a held delete repeats (letters, then words, #181)
    /// and the letter over a lifted finger goes.
    pub fn tick_keys(&mut self, now: Instant) {
        if !self.composer.typing {
            return;
        }
        let (keys, redraw) = self.composer.keys.tick_at(now);
        for key in keys {
            self.typed_key(key);
        }
        self.dirty |= redraw;
    }

    pub fn typed_key(&mut self, key: Key) {
        if self.composer.dictation.is_some() {
            return;
        }
        if self.composer.keys.emoji_search_input(key) { self.dirty = true; return; }
        if key == Key::Go {
            self.send_draft()
        } else {
            self.composer
                .keys
                .press(key, &mut self.composer.draft, 1024);
        }
        self.dirty = true
    }
    fn send_draft(&mut self) {
        if self.models.blocks_send() { self.composer.message="Wait for the model change to finish.".into(); return }
        if self.composer.dictation.is_some() {
            return;
        }
        let mut message = self.composer.draft.trim().to_string();
        if !self.composer.attachments.is_empty() {
            if message.is_empty() {
                message.push_str("Look at this");
            }
            let tags = self
                .composer
                .attachments
                .iter()
                .map(|&i| ATTACHMENTS[i].1)
                .collect::<Vec<_>>()
                .join(", ");
            message.push_str(&format!(" [{tags}]"));
        }
        if message.is_empty() {
            return;
        }
        self.submit_handoff(message);
    }
    /// Receive any foreground draft (`/tmp/.faceplate-ask`) or one-tap auto-send
    /// (`/tmp/.faceplate-send`) handoff from built-in image apps.
    pub fn receive_handoff(&mut self) {
        self.composer.receive();
        self.receive_send();
    }
    /// Pick up `/tmp/.faceplate-send` and immediately submit it (or queue until the Mac session is up).
    pub fn receive_send(&mut self) {
        self.receive_send_from(fp::AGENT_SEND);
    }
    pub(crate) fn receive_send_from(&mut self, path: &str) {
        let Some(request) = Composer::take_send_from(path) else { return };
        self.submit_handoff(request);
    }
    fn submit_handoff(&mut self, request: String) {
        self.cancel_dictation();
        let previous_chat = self.chat.clone();
        let previous_lines = self.lines.clone();
        if let Err(error) = self.chat.enqueue(request.clone()) {
            self.composer.message = error.into();
            self.dirty = true;
            return;
        }
        self.lines.push((true, request.clone()));
        if self.lines.len() > 12 { self.lines.remove(0); }
        self.chat.error.clear();
        if !self.persist_chat() {
            self.chat = previous_chat;
            self.lines = previous_lines;
            self.composer.message = "Could not save your message. Try Send again.".into();
            self.dirty = true;
            return;
        }
        fp::feel::haptic("press");
        self.composer.typing = false;
        self.composer.draft.clear();
        self.composer.attachments.clear();
        self.composer.log.borrow_mut().at_end = true;
        self.pending_send = Some(request);
        self.typed_retry_at = None;
        self.flush_pending_send();
        self.dirty = true;
    }
    /// A build that failed shows in the chat also when its card is no longer there (scrolled away, a new chat, or
    /// asked for on the Mac): Home only says that it is over.
    pub(crate) fn tell_failed_builds(&mut self) {
        let mut added = false;
        for (number, title) in self.builds.failed() {
            if self.lines.iter().any(|(user, text)| {
                *user && MissionCard::from_brief(text).is_some_and(|card| card.number == number)
            }) {
                continue;
            }
            self.lines.push((true, format!("VioletOS Mission #{number}: {title}\nCategory: Apps | Tier: \nIssue: https://github.com/Immortal-Protocols/VioletOS/issues/{number}")));
            if self.lines.len() > 12 {
                self.lines.remove(0);
            }
            added = true;
        }
        if added {
            self.persist_chat();
        }
    }
    pub(crate) fn persist_chat(&mut self) -> bool {
        let pairing = self.saved.screenshot_pairing().unwrap_or_default();
        if let Err(error) = self.chat.save(&pairing, &self.lines) {
            println!("agent: could not save chat: {error}");
            return false;
        }
        true
    }
    pub(crate) fn chat_packet_current(&self, packet: &serde_json::Value) -> bool {
        match packet["conversation_id"].as_str() {
            Some(id) => id == self.chat.conversation,
            None => !self.typed_status_supported || packet["message_id"].is_null(),
        }
    }
    pub(crate) fn receive_typed_status(&mut self, packet: &serde_json::Value) {
        if packet["conversation_id"].as_str() != Some(&self.chat.conversation) { return }
        let Some(id) = packet["message_id"].as_str() else { return };
        if !matches!(packet["status"].as_str(), Some("accepted" | "error")) { return }
        let was_pending = self.chat.acknowledge(id);
        if !was_pending && !self.chat.seen(id, true) { return }
        if !was_pending && packet["status"] != "error" { return }
        if packet["status"] == "error" && !self.chat.seen(id, false) {
            self.chat.remember_transcript(id, false);
            if self.chat.known_ids().is_empty() {
                self.partial = None;
                if self.activity == Activity::Thinking { self.activity = Activity::Listening; }
            }
            self.chat.error = packet["error"].as_str().unwrap_or("Your Mac could not send this message.").chars().take(160).collect();
        }
        self.pending_send = self.chat.pending.last().map(|t|t.text.clone());
        self.persist_chat();
        self.typed_retry_at = None;
        self.update_chat_message();
        self.dirty = true;
    }
    pub(crate) fn receive_conversation_status(&mut self, packet: &serde_json::Value) {
        if packet["conversation_id"].as_str() != Some(&self.chat.conversation) { return }
        if packet["status"] == "accepted" {
            self.chat.reset_pending = false;
            self.persist_chat();
            self.typed_retry_at = None;
            self.flush_pending_send();
        } else if packet["status"] == "error" {
            self.chat.error = packet["error"].as_str().unwrap_or("Your Mac could not start a new chat.").chars().take(160).collect();
            self.persist_chat();
            self.update_chat_message();
        }
        self.dirty = true;
    }
    fn update_chat_message(&mut self) {
        self.composer.message = if !self.chat.error.is_empty() {
            self.chat.error.clone()
        } else if !self.chat.pending.is_empty() {
            if self.session.is_none() { "Connecting to send…".into() }
            else if !self.typed_status_supported { "Update Violet Agent on your Mac to send.".into() }
            else { "Sending…".into() }
        } else { String::new() };
    }
    /// Retry stable IDs only after the Mac advertises acknowledgement support.
    pub fn flush_pending_send(&mut self) {
        if self.models.blocks_send() { return }
        if self.chat.pending.is_empty() && !self.chat.reset_pending { return }
        self.update_chat_message();
        if self.session.is_none() || !self.typed_status_supported { return }
        if self.typed_retry_at.is_some_and(|at| at.elapsed() < std::time::Duration::from_secs(5)) { return }
        self.typed_retry_at = Some(Instant::now());
        if self.chat.reset_pending {
            self.send_json_sure(serde_json::json!({"t":"new_conversation","conversation_id":self.chat.conversation}));
            return;
        }
        if let Some(turn) = self.chat.pending.first().cloned() {
            self.send_json_sure(serde_json::json!({"t":"typed","text":turn.text,"message_id":turn.id,"conversation_id":self.chat.conversation}));
        }
        self.dirty = true;
    }
    pub(crate) fn receive_new_conversation(&mut self, packet: &serde_json::Value) {
        let Some(id) = packet["conversation_id"].as_str().filter(|id| crate::chat::valid_id(id)) else { return };
        if id == self.chat.conversation || self.chat.retired(id) { return }
        self.start_conversation(Some(id));
    }
    /// A new conversation (the reference draws the log anew).
    fn new_conversation(&mut self) { self.start_conversation(None); }
    fn start_conversation(&mut self, scope: Option<&str>) {
        let old_chat = self.chat.clone();
        let old_lines = self.lines.clone();
        self.chat.reset();
        if let Some(scope) = scope { self.chat.conversation = scope.into(); }
        self.lines.clear();
        if !self.persist_chat() {
            self.chat = old_chat; self.lines = old_lines;
            self.composer.message = "Could not save the new chat. Try again.".into();
            self.dirty = true;
            return;
        }
        let edit = &mut self.composer;
        edit.log.borrow_mut().at_end = true;
        edit.draft.clear();
        edit.attachments.clear();
        edit.message.clear();
        edit.typing = false;
        self.pending_send = None;
        self.cancel_dictation();
        self.lines.clear();
        self.partial = None;
        self.stop_speaking(true);
        self.activity = Activity::Listening;
        self.typed_retry_at = None;
        self.flush_pending_send();
    }

    /// Handle a tap on the orange voice/stop key when no draft or attachments are queued.
    /// Returns true when starting a new voice session from an idle Agent screen so the
    /// screen collapses to Home's compact edge/droplet surface; barge-in, unmuting, and
    /// stopping an already-active session stay in Liquid Agent view.
    pub(crate) fn orange_voice_tap(&mut self) -> bool {
        let was_active = self.home_session;
        self.toggle_voice();
        !was_active && self.home_session
    }

    pub fn compose_tap(&mut self, x: i32, y: i32, f: &Typography) {
        if self.model_tap(x as f32/2.,y as f32/2.,self.composer.tool_y(),studio::on()) { return }
        let edit = &mut self.composer;
        let (lx, ly) = (x as f32 / 2., y as f32 / 2.);
        if edit.attachment_menu {
            edit.attachment_menu = false;
            let start = edit.tool_y() - ATTACH_MENU_ABOVE;
            if (20. ..20. + attach_menu_w(f)).contains(&lx) && (start..start + ATTACH_MENU_H).contains(&ly) {
                // a choice in a menu (menu.js)
                fp::feel::haptic("tick");
                let i = (((ly - start) / 44.) as usize).min(ATTACHMENTS.len() - 1);
                if i == NEW_CONVERSATION {
                    // round 35 (agent.js): what was said, asked and attached goes; it listens
                    self.new_conversation();
                } else if !edit.attachments.contains(&i) {
                    edit.attachments.push(i);
                }
            }
            self.dirty = true;
            return;
        }
        if edit.menu {
            edit.menu = false;
            let n = ((ly - 97.) / 52.).floor() as i32;
            if lx >= 92. && ly >= 97. && n <= 1 + i32::from(self.built.is_some()) {
                // a choice in a menu (menu.js)
                fp::feel::haptic("tick");
            }
            if lx >= 92. && ly >= 97. {
                if n == 0 {
                    self.new_conversation()
                } else if n == 1 && self.built.is_some() {
                    let name = self.built.as_ref().unwrap().0.clone();
                    self.open_app(&name)
                } else if n == 1 + i32::from(self.built.is_some()) {
                    self.unpair(true)
                }
            }
            self.dirty = true;
            return;
        }
        let tools_y = edit.tool_y();
        let top = edit.plate_y(edit.field_rows(f).len());
        if studio::on() {
            let talk = has_talk(self);
            let edit = &mut self.composer;
            let bottom = tools_y + studio::KEY_SIDE + tokens::space::S8;
            let key = if (tools_y..tools_y + studio::KEY_SIDE).contains(&ly) { studio::tool_at(lx) } else { None };
            let mut tip = None;
            if edit.typing && y >= violet::keyboard::TOP {
                if let Some(k) = edit.keys.key_for_text(x, y, &edit.draft) {
                    self.typed_key(k)
                }
            } else if ly >= top && ly < bottom {
                let chip = (!edit.attachments.is_empty() && ly < top + 34.).then(|| edit.chips(f).into_iter().find(|(_, x, w)| lx >= *x && lx < *x + *w)).flatten();
                if let Some((index, _, _)) = chip {
                    edit.attachments.retain(|i| *i != index);
                } else if key == Some(Press::Send) && (!edit.draft.trim().is_empty() || !edit.attachments.is_empty()) {
                    self.send_draft()
                } else if key == Some(Press::Send) && edit.dictation.is_none() {
                    self.toggle_voice();
                    if self.home_session {
                        violet::home();
                    }
                } else if key == Some(Press::Mic) {
                    self.dictate()
                } else if key == Some(Press::Plus) {
                    edit.attachment_menu = true
                } else {
                    edit.typing = true;
                    edit.message.clear()
                }
            } else if !talk {
                tip = studio::tip_at(edit, top, lx, ly);
            }
            if let Some(i) = tip {
                let tip = TIPS[i];
                self.composer.draft = format!("{} {}", tip.0, tip.1);
                self.send_draft()
            }
            self.dirty = true;
            return;
        }
        if edit.typing && y >= violet::keyboard::TOP {
            if let Some(k) = edit.keys.key_for_text(x, y, &edit.draft) {
                self.typed_key(k)
            }
        } else if ly >= top && ly < tools_y + 40. {
            if !edit.attachments.is_empty() && ly < top + 32. {
                if let Some((index, _, _)) = edit
                    .chips(f)
                    .iter()
                    .find(|(_, x, w)| lx >= *x && lx < *x + *w)
                {
                    edit.attachments.retain(|i| i != index);
                }
            } else if ly >= tools_y
                && lx >= 306.
                && (!edit.draft.trim().is_empty() || !edit.attachments.is_empty())
            {
                self.send_draft()
            } else if ly >= tools_y && lx >= 306. && edit.dictation.is_none() {
                if self.orange_voice_tap() {
                    violet::home();
                }
            } else if ly >= tools_y && lx >= 268. {
                self.dictate()
            } else if ly >= tools_y && lx <= 55. {
                edit.attachment_menu = true
            } else {
                edit.typing = true;
                edit.message.clear()
            }
        } else {
            let first = edit.first(f).tips;
            if self.lines.iter().all(|(user, _)| !*user)
                && ly >= first
                && ly < first + 166.
                && lx >= 12.
                && lx <= 348.
            {
                let i = (((ly - first) / 85.) as usize).min(1) * 2 + usize::from(lx >= 182.);
                let tip = TIPS[i];
                edit.draft = format!("{} {}", tip.0, tip.1);
                self.send_draft()
            }
        }
        self.dirty = true;
    }
}

/// The bare defaults ("the classic look"), worn for the whole of a test and held until the guard
/// is dropped. The look is one for the whole process: a test that reads it (draws, or lays out)
/// must not see another test's look come in between. (9 Dec, CI on Linux: a test machine reads
/// the classic phone's defaults, keys split; `the_first_ring_rides_on_the_text_box` wore the bare
/// defaults, keys centred, between the two frames of
/// `the_code_arrives_in_its_square_and_then_stands`, whose foot key then differed, device px
/// (74, 1467)-(641, 1523). On the Mac both are the bare defaults.) Every test of this crate that
/// reads the look takes it, so Linux and the Mac test the same look.
#[cfg(test)]
pub(crate) fn classic() -> std::sync::MutexGuard<'static, ()> {
    let held = violet::faceplate::look::hold_worn();
    violet::faceplate::look::wear(violet::faceplate::look::settings_from(&[]));
    held
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_square_keys_and_the_orange_key_press_as_they_go_down_and_the_plain_ones_do_not() {
        let _look = classic();
        for p in [Press::Close, Press::New, Press::Plus, Press::Mic, Press::Send] {
            assert_eq!(p.feel(), Some("press"), "{p:?}");
        }
        assert_eq!(Press::Foot.feel(), None);
        assert_eq!(Press::Local.feel(), None);
    }

    #[test]
    fn the_ring_stands_where_the_answer_will_be() {
        let _look = classic();
        let asked = [(true, "Build a weather application")];
        // thinking: alone, after everything
        assert_eq!(pending_index(true, false, &asked), Some(1));
        // speaking with nothing of its words yet: alone; with its words: over them
        assert_eq!(pending_index(false, true, &asked), Some(1));
        let saying = [(true, "Build a weather application"), (false, "I would write")];
        assert_eq!(pending_index(false, true, &saying), Some(1));
        // thinking again after an answer: a new place under it
        assert_eq!(pending_index(true, false, &saying), Some(2));
        // listening: none
        assert_eq!(pending_index(false, false, &saying), None);
    }

    #[test]
    fn an_item_is_as_high_as_its_ring_and_words() {
        let _look = classic();
        let line = fp::t().body.line;
        assert_eq!(item_height(false, true, 0), PENDING_SIDE);
        assert_eq!(item_height(false, true, 2), PENDING_SIDE + tokens::space::S8 + 2. * line);
        assert_eq!(item_height(false, false, 3), 3. * line);
        assert_eq!(item_height(true, false, 1), line + 2. * tokens::layout::PAD);
    }

    #[test]
    fn a_still_grain_asks_for_no_frames() {
        let _look = classic();
        // the grain moves only when it is live: otherwise the key alone never wakes the screen
        let c = Composer::new();
        assert_eq!(c.grain_due(), fp::parts::grain_live() && fp::parts::grain_step() != 0);
        c.grain_drawn.set(fp::parts::grain_step());
        assert!(!c.grain_due());
    }

    #[test]
    fn the_first_ring_rides_on_the_text_box() {
        // (the classic look, worn here: what a machine has stored must not decide it)
        let _look = classic();
        let f = Typography::load();
        let mut c = Composer::new();
        // the text box's keys 12 + 8 over the bottom edge, or over the keyboard
        assert_eq!(c.tool_y(), 748.);
        let first = c.first(&f);
        // 128 across, 4 over the heading and the log's 16: at (16, 254) over the tips at 494
        // (agent-app), on whole points
        assert_eq!(FIRST_SIDE, 128.);
        assert_eq!(first.tips, 494.);
        assert_eq!(first.ring, 254.);
        assert_eq!(first.heading - first.ring, 147.5);
        // (9 Dec: the iPhone's keyboard, 5.55 taller than 8 Dec's, so the text box rides at 518.45)
        c.typing = true;
        // the keyboard glides up; once there, the text box rides on it
        let now = Instant::now();
        assert_eq!(c.keyboard_at(now), 0.);
        let rising = c.keyboard_at(now + std::time::Duration::from_millis(16));
        assert!(rising > 0. && rising < 0.1 && c.tool_y() < 748. && c.tool_y() > 518.45, "{rising}");
        // nine tenths of the way or more after one response, not yet at rest
        let most = c.keyboard_at(now + std::time::Duration::from_secs_f32(fp::spring::GLIDE_OPEN));
        assert!(most >= 0.9 && most < 1. && c.tool_y() < 748. && c.tool_y() > 518.45, "{most}");
        c.keyboard_at(now + std::time::Duration::from_secs(2));
        assert!((c.tool_y() - 518.45).abs() < 0.01, "{}", c.tool_y());
        let up = c.first(&f);
        // the keyboard up, it no longer fits: it starts at the window's top (agent-app-typing;
        // round 35, no row of keys over it: the ring at 64)
        assert_eq!(up.ring, WINDOW_TOP + 32.);
        assert_eq!(up.ring, 64.);
        assert_eq!(up.tips, 304.);
        assert_eq!(up.heading - up.ring, first.heading - first.ring);
        assert_eq!(up.tips - up.ring, first.tips - first.ring);
    }

    // ------------------------------------------------------------ the agent's own screens, round 4

    use std::time::Duration;

    fn screen() -> Canvas {
        Canvas::new(720, 1600)
    }

    fn copy(from: &Canvas) -> Canvas {
        let mut c = Canvas::new(from.w, from.h);
        c.copy_rows(from, 0, from.h as i32);
        c
    }

    /// The box round every pixel that differs (None: the two are the same).
    fn differ(a: &Canvas, b: &Canvas) -> Option<violet::Rect> {
        let mut out: Option<violet::Rect> = None;
        for y in 0..a.h as i32 {
            for x in 0..a.w as i32 {
                if a.get(x, y) != b.get(x, y) {
                    let px = violet::Rect::new(x, y, x + 1, y + 1);
                    out = Some(out.map_or(px, |o| o.union(px)));
                }
            }
        }
        out
    }

    fn inside(inner: violet::Rect, outer: violet::Rect) -> bool {
        inner.x0 >= outer.x0 && inner.y0 >= outer.y0 && inner.x1 <= outer.x1 && inner.y1 <= outer.y1
    }

    /// The design's picture of a scene (handoff/screens/SCENE.json), when the design is here:
    /// FACEPLATE, the repository's pinned copy (build/faceplate-reference-current, 3909347), or
    /// the design's own folder.
    fn reference(scene: &str) -> Option<serde_json::Value> {
        let here = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let home = std::env::var("HOME").ok().map(|h| std::path::PathBuf::from(h).join("Desktop/CLAUDE CODE/faceplate"));
        let dirs = [std::env::var("FACEPLATE").ok().map(std::path::PathBuf::from), Some(here.join("../../../build/faceplate-reference-current")), home];
        dirs.into_iter().flatten().find_map(|d| std::fs::read_to_string(d.join("handoff/screens").join(format!("{scene}.json"))).ok()).and_then(|t| serde_json::from_str(&t).ok())
    }

    /// A part of a reference picture: the first box of `part` (and `w`, when given), or the text
    /// that says `text`; (x, y, w, h), a text's y being its line box's top.
    fn part(scene: &serde_json::Value, part: &str, w: Option<f32>) -> (f32, f32, f32, f32) {
        let parts = scene["parts"].as_array().unwrap();
        let n = |p: &serde_json::Value, k: &str| p[k].as_f64().unwrap() as f32;
        let p = parts
            .iter()
            .find(|p| if p["kind"] == "text" { p["text"] == part } else { p["part"] == part && w.is_none_or(|w| (n(p, "w") - w).abs() < 0.5) })
            .unwrap_or_else(|| panic!("{} has no {part}", scene["scene"]));
        let y = if p["kind"] == "text" { n(p, "y") + (n(p, "h") - n(p, "line") * (n(p, "h") / n(p, "line")).floor()) / 2. } else { n(p, "y") };
        (n(p, "x"), y, n(p, "w"), n(p, "h"))
    }

    fn near(port: f32, design: f32, what: &str) {
        assert!((port - design).abs() <= 0.501, "{what}: the port has {port}, the design {design}");
    }

    /// (9 Dec) Studio's white pairing page (studio.rs) where the design has it: studio-pair.json,
    /// but for the code's tile 291.6 high, as the owner's settings (gaps 4) make it on localhost,
    /// where the picture (no gap set) has 294.3; everything under it is 2.7 higher.
    #[test]
    fn the_studio_pairing_page_stands_where_the_design_has_it() {
        let _look = classic();
        let f = Typography::load();
        let (primary, secondary, list) = pair_words(Pairing::Code, "Studio Mac");
        let laid = pair_layout_in(true, &f, Pairing::Code, &secondary, &[list[0].as_str(), list[1].as_str()]);
        let lower = 294.3 - 291.6;
        near(laid.head, 112., "Pair");
        assert_eq!(laid.rows, ["with your Mac"]);
        near(laid.plate, 172., "the code's tile");
        near(laid.high, 291.6, "its height");
        near(laid.steps, 482.3 - lower, "the steps");
        near(laid.steps_high, 112., "their height");
        near(laid.relay, 610.3 - lower, "the relay's row");
        near(laid.row, 64., "its height");
        assert_eq!(foot_key_in(true), (12., 725., 336., 63.));
        let (lx, ly) = studio::relay_trail(laid.relay, tokens::size::LAMP_MD);
        near(lx - 5., 312., "the lamp");
        near(ly - 5., 637.3 - lower, "the lamp");
        let Some(design) = reference("studio-pair") else { return };
        let (x, y, w, h) = part(&design, "div.hs-plate", None);
        assert_eq!((x, w), (studio::PAIR_X, studio::PAIR_W));
        near(laid.plate, y, "the code's tile");
        near(laid.high + lower, h, "its height");
        let (x, y, w, h) = part(&design, "div.hs-steps", None);
        assert_eq!((x, w), (studio::PAIR_X, studio::PAIR_W));
        near(laid.steps + lower, y, "the steps");
        near(laid.steps_high, h, "their height");
        let (x, y, w, h) = part(&design, "fp-row.row", None);
        assert_eq!((x, w, h), (studio::RELAY_X, studio::RELAY_W, studio::RELAY_H));
        near(laid.relay + lower, y, "the relay's row");
        // (a text's box in Studio's pictures is its glyphs' 20 or 17, inside its line: the line's
        // top is half the difference over it)
        let top = |text: &str| {
            let p = design["parts"].as_array().unwrap().iter().find(|p| p["text"] == text).unwrap();
            let n = |k: &str| p[k].as_f64().unwrap() as f32;
            (n("x"), n("y") - (n("line") - n("h")) / 2.)
        };
        near(laid.head, top(primary).1, primary);
        near(laid.head + studio::pair_head().line, top(&secondary).1, &secondary);
        let (x, y) = top(&list[0]);
        near(studio::STEP_WORDS_X, x, &list[0]);
        near(laid.steps + lower + (studio::STEP_H - 20.) / 2., y, &list[0]);
        let (x, y, w, h) = part(&design, "fp-button.press", Some(336.));
        assert_eq!((x, y, w, h), foot_key_in(true));
    }

    #[test]
    fn the_pairing_screen_stands_where_the_design_has_it() {
        let _look = classic();
        let f = Typography::load();
        // (scene, mode, heading, plate top and height, steps, relay) as handoff/screens has them
        let scenes = [
            ("pair-code", Pairing::Code, 112., 204., 291.59, 511.59, 623.59),
            ("pair-relay", Pairing::Code, 112., 204., 291.59, 511.59, 623.59),
            ("pair-scan", Pairing::Scan, 112., 242., 336., 594., 706.),
            ("pair-nocam", Pairing::NoCamera, 112., 242., 336., 594., 706.),
            ("pair-pairing", Pairing::Pairing, 112., 204., 336., 556., 668.),
        ];
        for (scene, mode, head, plate, high, steps, relay) in scenes {
            let (primary, secondary, list) = pair_words(mode, "Studio Mac");
            let laid = pair_layout(&f, mode, &secondary, &[list[0].as_str(), list[1].as_str()]);
            // the heading under the key that closes and the 8 under it, never on it (round 35
            // put it at 48, over the key at 40 to 88)
            assert!(laid.head >= HEAD_KEY.1 + HEAD_KEY.2 + tokens::space::S8, "{scene}");
            near(laid.head, head, scene);
            near(laid.plate, plate, scene);
            near(laid.high, high, scene);
            near(laid.steps, steps, scene);
            near(laid.steps_high, 96., scene);
            near(laid.relay, relay, scene);
            near(laid.row, 56., scene);
            // the deck's key, and the cut a seam over it; while it pairs there is no key
            assert_eq!(foot_key(), (12., 707., 336., 81.));
            assert_eq!(laid.cut, (mode != Pairing::Pairing).then_some(703.), "{scene}");
            // with the camera's view the relay's row lies under the cut (pair-scan: hidden)
            assert_eq!(laid.cut.is_some_and(|cut| laid.relay >= cut), matches!(mode, Pairing::Scan | Pairing::NoCamera), "{scene}");
            let Some(design) = reference(scene) else { continue };
            // and against the design's own picture, part by part
            assert_eq!(part(&design, "fp-button.press", Some(48.)), (HEAD_KEY.0, HEAD_KEY.1, HEAD_KEY.2, HEAD_KEY.2), "{scene}: the key that closes");
            let (x, y, _, _) = part(&design, primary, None);
            near(x, tokens::layout::INSET, scene);
            near(laid.head, y, &format!("{scene}: {primary}"));
            let (_, y, _, _) = part(&design, &laid.rows.join(" "), None);
            near(laid.head + fp::t().readout_md.line, y, &format!("{scene}: {secondary}"));
            let (_, y, _, h) = part(&design, "div.hs-plate", None);
            near(laid.plate, y, &format!("{scene}: plate"));
            near(laid.high, h, &format!("{scene}: plate's height"));
            let (_, y, _, h) = part(&design, "div.hs-steps", None);
            near(laid.steps, y, &format!("{scene}: steps"));
            near(laid.steps_high, h, &format!("{scene}: steps' height"));
            let mut top = laid.steps;
            for (words, lines) in list.iter().zip(&laid.step_rows) {
                let (x, y, _, _) = part(&design, words, None);
                near(STEP_LEFT, x, &format!("{scene}: {words}"));
                near(top + (step_height(lines) - fp::t().label.line) / 2., y, &format!("{scene}: {words}"));
                top += step_height(lines);
            }
            let (_, y, _, h) = part(&design, "fp-list.plate", None);
            near(laid.relay, y, &format!("{scene}: relay"));
            near(laid.row, h, &format!("{scene}: relay's height"));
            let said = if scene == "pair-relay" { "Connecting to the relay" } else { "Relay connected" };
            let (x, y, _, _) = part(&design, said, None);
            near(tokens::layout::MARGIN + tokens::layout::PAD_LG, x, &format!("{scene}: {said}"));
            near(laid.relay + (laid.row - fp::t().label.line) / 2., y, &format!("{scene}: {said}"));
            if scene != "pair-relay" {
                let (x, y, w, h) = part(&design, "fp-lamp", None);
                let drawn = PairDrawn { mode, plate: laid.plate, high: laid.high, relay: laid.relay, row: laid.row, cut: laid.cut, spinning: false, code_whole: true };
                let (cx, cy, _) = drawn.spinner();
                // the lamp stands where the small ring turns: 16 in from the row's right edge
                near(cx + SPINNER / 2. - tokens::size::LAMP_MD / 2., x + w / 2., &format!("{scene}: lamp"));
                near(cy, y + h / 2., &format!("{scene}: lamp"));
            }
            if mode != Pairing::Pairing {
                let (x, y, w, h) = part(&design, "fp-button.press", Some(336.));
                assert_eq!(foot_key(), (x, y, w, h), "{scene}: the deck's key");
            }
            if mode == Pairing::Pairing {
                let ring = PairDrawn { mode, plate: laid.plate, high: laid.high, relay: laid.relay, row: laid.row, cut: None, spinning: false, code_whole: true };
                let (x, y) = ring.ring_at();
                let p = design["parts"].as_array().unwrap().iter().find(|p| p["w"] == 96 && p["h"] == 96).expect("the ring's canvas");
                assert_eq!((x, y), (p["x"].as_f64().unwrap() as f32, p["y"].as_f64().unwrap() as f32), "{scene}: the ring");
            }
        }
    }

    #[test]
    fn nothing_of_the_heading_stands_on_the_key_that_closes() {
        let _look = classic();
        let f = Typography::load();
        let fonts = Fonts::load();
        let a = crate::test_agent();
        let mut cv = screen();
        frame_at(&a, &mut cv, &f, &fonts, Instant::now());
        let chassis = pair_dress().chassis;
        // the rows of the key (40 to 88): right of it nothing at all but the casing (round 35's
        // heading stood there, its "P" over the key)
        let key = fp::bounds(HEAD_KEY.0, HEAD_KEY.1, HEAD_KEY.2, HEAD_KEY.2);
        for y in key.y0..key.y1 {
            for x in key.x1..720 {
                assert_eq!(cv.get(x, y), chassis, "({x}, {y}) is drawn on");
            }
        }
        // and the heading's own print begins under it
        let lit = (key.y1..400).find(|&y| (0..720).any(|x| cv.get(x, y) != chassis && !(key.x0..key.x1).contains(&x)));
        assert!(lit.is_some_and(|y| y >= fp::px(PAIR_TOP)), "{lit:?}");
    }

    /// The five pairing scenes as the port draws them, to set beside handoff/screens/pair-*.png:
    /// `AGENT_SCREEN_OUT=dir cargo test -p agent pictures` writes dir/pair-*.ppm. Each is drawn
    /// whole; the casing shows round every part and the deck's key stands at 707.
    #[test]
    fn pictures_of_the_pairing_screen() {
        let _look = classic();
        let f = Typography::load();
        let fonts = Fonts::load();
        let long_ago = Instant::now() - Duration::from_secs(5);
        let scenes: [(&str, fn(&mut crate::Agent)); 5] = [
            ("pair-code", |a| a.relay_up = true),
            ("pair-relay", |_| {}),
            ("pair-scan", |a| {
                a.relay_up = true;
                a.scanning = Some(std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)));
            }),
            ("pair-nocam", |a| {
                a.relay_up = true;
                a.scanning = Some(std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)));
                a.camera_failed = true;
            }),
            ("pair-pairing", |a| {
                a.relay_up = true;
                a.invitation = Some(crate::secure::Invitation { relay: String::new(), key: [0; 32], secret: [1; 32], name: "Studio Mac".into(), from_mac: true });
            }),
        ];
        for (scene, set) in scenes {
            let mut a = crate::test_agent();
            set(&mut a);
            a.composer.pair.code_shown.set(Some(long_ago));
            let mut cv = screen();
            frame_at(&a, &mut cv, &f, &fonts, Instant::now());
            let d = pair_dress();
            assert_eq!(cv.get(4, 1000), d.chassis, "{scene}");
            if scene != "pair-pairing" {
                // the deck's key: its plate from 707 (the large key's tone), the casing above it
                assert_eq!(cv.get(360, fp::px(707.) + 4), d.key, "{scene}");
                assert_eq!(cv.get(360, fp::px(707.) - 2), d.chassis, "{scene}");
            }
            picture(&cv, scene);
        }
    }

    /// With AGENT_SCREEN_OUT=dir, the screen as dir/SCENE.ppm, to set beside the design's picture.
    fn picture(cv: &Canvas, scene: &str) {
        let Ok(dir) = std::env::var("AGENT_SCREEN_OUT") else { return };
        let mut ppm = format!("P6\n{} {}\n255\n", cv.w, cv.h).into_bytes();
        for y in 0..cv.h as i32 {
            for x in 0..cv.w as i32 {
                let p = cv.get(x, y);
                ppm.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, p as u8]);
            }
        }
        std::fs::write(std::path::Path::new(&dir).join(format!("{scene}.ppm")), ppm).unwrap();
    }

    #[test]
    fn the_waiting_pairing_screen_draws_only_its_small_ring_and_idle_draws_nothing() {
        let _look = classic();
        let f = Typography::load();
        let fonts = Fonts::load();
        let mut a = crate::test_agent();
        let t0 = Instant::now() + Duration::from_secs(10);
        // the code shown long ago, the relay reached: nothing moves, no frame is asked for
        a.relay_up = true;
        a.composer.pair.code_shown.set(Some(t0 - Duration::from_secs(5)));
        let mut cv = screen();
        frame_at(&a, &mut cv, &f, &fonts, t0);
        assert_eq!(motion(&a), Motion::Still);
        // the relay is lost: news, drawn whole once
        a.relay_up = false;
        assert_eq!(motion(&a), Motion::Whole);
        frame_at(&a, &mut cv, &f, &fonts, t0);
        assert_eq!(motion(&a), Motion::Parts);
        // a tenth of a second on: the small ring alone, in its own square of the relay's row
        let t1 = t0 + Duration::from_millis(100);
        let mut parts = copy(&cv);
        let shown = super::parts(&a, &mut parts, &f, t1).expect("the parts alone");
        assert_eq!(shown.len(), 1);
        let r = shown[0];
        assert!(r.width() <= 48 && r.height() <= 48, "{r:?}");
        let row = fp::bounds(tokens::layout::MARGIN, 623.59, FULL, 56.);
        assert!(inside(r, row), "{r:?} in {row:?}");
        // what changed lies in it, and the screen is then exactly as if drawn whole at t1
        let changed = differ(&cv, &parts).expect("the ring turned");
        assert!(inside(changed, r), "{changed:?} outside {r:?}");
        let mut whole = screen();
        frame_at(&a, &mut whole, &f, &fonts, t1);
        assert_eq!(differ(&parts, &whole), None, "the parts are the whole frame");
        assert_eq!(motion(&a), Motion::Parts);
        // with the camera's view the relay's row is under the deck's cut: nothing turns there
        a.scanning = Some(std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)));
        assert_eq!(motion(&a), Motion::Whole);
        frame_at(&a, &mut cv, &f, &fonts, t1);
        assert_eq!(motion(&a), Motion::Still);
    }

    #[test]
    fn the_code_arrives_in_its_square_and_then_stands() {
        let _look = classic();
        let f = Typography::load();
        let fonts = Fonts::load();
        let mut a = crate::test_agent();
        a.relay_up = true;
        let t0 = Instant::now() + Duration::from_secs(10);
        let mut cv = screen();
        // shown now: it arrives ring by ring (handset.js `.hs-ring`)
        frame_at(&a, &mut cv, &f, &fonts, t0);
        assert_eq!(motion(&a), Motion::Parts);
        let t1 = t0 + Duration::from_millis(300);
        let mut parts = copy(&cv);
        let shown = super::parts(&a, &mut parts, &f, t1).unwrap();
        let side = tokens::module(360., 4.) * super::super::code::PLATE_MODULES;
        assert_eq!(shown, vec![fp::bounds(tokens::layout::MARGIN + (FULL - side) / 2., 204., side, side)]);
        let mut whole = screen();
        frame_at(&a, &mut whole, &f, &fonts, t1);
        assert_eq!(differ(&parts, &whole), None, "the parts are the whole frame");
        // arrived: drawn once more whole in its square, then nothing
        let t2 = t0 + Duration::from_secs_f32(super::super::code::arrival() + 0.05);
        assert!(super::parts(&a, &mut parts, &f, t2).is_some());
        assert_eq!(motion(&a), Motion::Still);
        let mut rest = screen();
        frame_at(&a, &mut rest, &f, &fonts, t2 + Duration::from_secs(1));
        assert_eq!(differ(&parts, &rest), None, "it stands as it arrived");
    }

    #[test]
    fn while_it_pairs_only_the_ring_moves() {
        let _look = classic();
        let f = Typography::load();
        let fonts = Fonts::load();
        let mut a = crate::test_agent();
        a.relay_up = true;
        a.invitation = Some(crate::secure::Invitation { relay: String::new(), key: [0; 32], secret: [1; 32], name: "Studio Mac".into(), from_mac: true });
        let t0 = Instant::now();
        let mut cv = screen();
        frame_at(&a, &mut cv, &f, &fonts, t0);
        assert_eq!(motion(&a), Motion::Parts);
        let t1 = t0 + Duration::from_millis(50);
        let mut parts = copy(&cv);
        let shown = super::parts(&a, &mut parts, &f, t1).unwrap();
        // the ring's own 96 (pair-pairing: 132, 324), 192 device px square
        assert_eq!(shown, vec![fp::bounds(132., 324., 96., 96.)]);
        let changed = differ(&cv, &parts).expect("the comet ran on");
        assert!(inside(changed, shown[0]), "{changed:?}");
        // and the screen is then exactly as if drawn whole at that time
        let mut whole = screen();
        frame_at(&a, &mut whole, &f, &fonts, t1);
        assert_eq!(differ(&parts, &whole), None, "the parts are the whole frame");
    }

    #[test]
    fn while_it_thinks_only_the_ring_where_the_answer_will_stand_is_drawn() {
        let _look = classic();
        // perf-7: the conversation was drawn whole at every frame while the agent thought (its
        // comet); with Display's edge over the screen (a voice is live) only the ring moves
        let f = Typography::load();
        let fonts = Fonts::load();
        let mut a = crate::test_agent();
        a.saved.peer = Some([9; 32]);
        a.composer.edge_by_display = true;
        a.home_session = true;
        a.muted = false;
        a.lines = vec![(true, "Build a weather application".into())];
        a.activity = crate::Activity::Thinking;
        // (it has come in: agent.js's 120 ms and 260 ms are long past)
        a.composer.ring_in.set(Some(Instant::now() - Duration::from_secs(2)));
        let mut cv = screen();
        let t0 = Instant::now();
        frame_at(&a, &mut cv, &f, &fonts, t0);
        assert_eq!(motion(&a), Motion::Parts);
        let RingDrawn { x, y, .. } = a.composer.pending_drawn.get().expect("the ring stands in the window");
        let t1 = t0 + Duration::from_millis(50);
        let mut over = copy(&cv);
        let shown = super::parts(&a, &mut over, &f, t1).unwrap();
        // its own 48 (96 device px square), at the window's 12 in, where its answer will be
        assert_eq!(shown, vec![fp::bounds(x, y, PENDING_SIDE, PENDING_SIDE)]);
        assert_eq!(x, tokens::layout::MARGIN + tokens::layout::PAD);
        let changed = differ(&cv, &over).expect("the comet ran on");
        assert!(inside(changed, shown[0]), "{changed:?}");
        // and the screen is then exactly as if drawn whole at that time (its casing, its
        // window's corners, its tone)
        let mut whole = screen();
        frame_at(&a, &mut whole, &f, &fonts, t1);
        assert_eq!(differ(&over, &whole), None, "the parts are the whole frame");
        // a menu over the window, or the conversation scrolling: whole frames
        a.composer.menu = true;
        assert_eq!(motion(&a), Motion::Whole);
        a.composer.menu = false;
        // done thinking, nothing moves: no frames
        a.activity = crate::Activity::Listening;
        a.home_session = false;
        a.muted = true;
        a.composer.pending_ring.borrow_mut().hide();
        frame_at(&a, &mut cv, &f, &fonts, Instant::now());
        assert_eq!(a.composer.pending_drawn.get(), None);
        assert_eq!(motion(&a), Motion::Still);
    }

    #[test]
    fn the_pages_ground_is_what_the_liquid_pours_in() {
        let _look = classic();
        // the liquid gives way to the agent's page's own casing (main.rs `island_word`)
        let f = Typography::load();
        let fonts = Fonts::load();
        let mut a = crate::test_agent();
        let mut cv = screen();
        frame_at(&a, &mut cv, &f, &fonts, Instant::now());
        assert_eq!(cv.get(4, 800), page_ground(false));
        a.saved.peer = Some([9; 32]);
        a.composer = Composer::new();
        frame_at(&a, &mut cv, &f, &fonts, Instant::now());
        assert_eq!(cv.get(4, 800), page_ground(true));
    }

    #[test]
    fn the_ring_of_dust_stays_while_the_keyboard_is_up() {
        let _look = classic();
        // agent-app-typing: the ring at 16, 64, 128 across over "Ask," with the keyboard up
        // (design-parity-6: it was hidden, under room for keys round 35 took away)
        let f = Typography::load();
        let fonts = Fonts::load();
        let mut a = crate::test_agent();
        a.saved.peer = Some([9; 32]);
        a.composer.typing = true;
        a.composer.kb.set(motion::Slide::at(1.));
        a.composer.kb_on.set(true);
        let mut cv = screen();
        draw(&a, &mut cv, &f, &fonts, Instant::now());
        picture(&cv, "agent-app-typing");
        assert_eq!(a.composer.first(&f).ring, 64.);
        let ground = fp::look().opposite.chassis;
        let ring = fp::bounds(tokens::layout::MARGIN + FIRST_INSET, 64., FIRST_SIDE, FIRST_SIDE);
        let dust = (ring.y0..ring.y1).flat_map(|y| (ring.x0..ring.x1).map(move |x| (x, y))).filter(|&(x, y)| cv.get(x, y) != ground).count();
        assert!(dust > 1000, "{dust} grains' pixels");
        // nothing over the window's top
        assert!((0..fp::px(WINDOW_TOP)).all(|y| (0..720).all(|x| cv.get(x, y) == ground)));
    }

    /// What a frame costs on this Mac, whole and its moving part alone: the waiting pairing
    /// screen (its small ring) and the thinking conversation (the ring where the answer will
    /// stand). `cargo test --release -p agent alone_cost -- --nocapture`.
    #[test]
    fn the_moving_parts_alone_cost_a_fraction_of_the_whole_screen() {
        let _look = classic();
        let f = Typography::load();
        let fonts = Fonts::load();
        let waiting = crate::test_agent();
        waiting.composer.pair.code_shown.set(Some(Instant::now() - Duration::from_secs(5)));
        let mut thinking = crate::test_agent();
        thinking.saved.peer = Some([9; 32]);
        thinking.composer.edge_by_display = true;
        (thinking.home_session, thinking.muted) = (true, false);
        thinking.lines = vec![(true, "Build a weather application".into())];
        thinking.activity = crate::Activity::Thinking;
        thinking.composer.ring_in.set(Some(Instant::now() - Duration::from_secs(2)));
        let mut speaking = crate::test_agent();
        speaking.saved.peer = Some([9; 32]);
        speaking.composer.edge_by_display = true;
        (speaking.activity, speaking.speaking, speaking.out_level) = (crate::Activity::Speaking, true, 0.7);
        for (screen_is, a, part) in [("pairing screen", &waiting, "its small ring"), ("thinking conversation", &thinking, "its ring"), ("first words, speaking", &speaking, "the ring over them")] {
            let mut cv = screen();
            let runs = 40;
            let mut whole = Vec::new();
            for _ in 0..runs {
                let t = Instant::now();
                frame_at(a, &mut cv, &f, &fonts, t);
                whole.push(t.elapsed());
            }
            let mut parts = Vec::new();
            let mut area = 0;
            for _ in 0..runs {
                let t = Instant::now();
                let shown = super::parts(a, &mut cv, &f, t).unwrap();
                parts.push(t.elapsed());
                area = shown.iter().map(|r| r.width() * r.height()).sum::<i32>();
            }
            whole.sort();
            parts.sort();
            let (w, p) = (whole[runs / 2], parts[runs / 2]);
            println!("{screen_is} on this Mac: whole frame {w:?}, {part} alone {p:?} (medians of {runs}); presented {area} px a frame, not 1,152,000");
            assert!(p < w, "{screen_is}: whole {w:?}, parts {p:?}");
            // what Display composes a frame: a small part of the screen (the ring over the first
            // words, 256 device px square, is the largest: under 6 %)
            assert!(area * 100 < 6 * 720 * 1600, "{screen_is}: {area} px");
        }
    }

    #[test]
    fn while_it_speaks_over_the_first_words_only_that_ring_is_drawn() {
        let _look = classic();
        // the ring over the first words with the agent's voice in it (it speaks before anything
        // was asked here): its own 128 square, exactly as a whole frame draws it
        let f = Typography::load();
        let fonts = Fonts::load();
        let mut a = crate::test_agent();
        a.saved.peer = Some([9; 32]);
        a.composer.edge_by_display = true;
        (a.activity, a.speaking, a.out_level) = (crate::Activity::Speaking, true, 0.7);
        let mut cv = screen();
        let t0 = Instant::now();
        frame_at(&a, &mut cv, &f, &fonts, t0);
        assert_eq!(motion(&a), Motion::Parts);
        let at = a.composer.first_drawn.get().expect("the ring over the first words");
        assert_eq!((at.x, at.side), (tokens::layout::MARGIN + FIRST_INSET, FIRST_SIDE));
        let t1 = t0 + Duration::from_millis(50);
        let mut over = copy(&cv);
        let shown = super::parts(&a, &mut over, &f, t1).unwrap();
        assert_eq!(shown, vec![fp::bounds(at.x, at.y, FIRST_SIDE, FIRST_SIDE)]);
        let changed = differ(&cv, &over).expect("the voice moved it");
        assert!(inside(changed, shown[0]), "{changed:?}");
        let mut whole = screen();
        frame_at(&a, &mut whole, &f, &fonts, t1);
        assert_eq!(differ(&over, &whole), None, "the parts are the whole frame");
        // 256 device px square: about 6 % of the screen, not all of it
        assert!(shown[0].width() * shown[0].height() * 100 < 6 * 720 * 1600);
    }

    #[test]
    fn a_finger_taken_away_leaves_no_key_down_and_nothing_held() {
        let _look = classic();
        // focus lost with a finger on the screen (Home's gesture took the touch): no lift comes
        let f = Typography::load();
        let mut a = crate::test_agent();
        let (kx, ky, kw, kh) = foot_key();
        a.touch_down(fp::px(kx + kw / 2.), fp::px(ky + kh / 2.), 1_000, &f);
        assert_eq!(a.composer.press, Some(Press::Foot));
        a.dirty = false;
        a.let_go();
        assert_eq!(a.composer.press, None);
        assert!(a.composer.touch.is_none());
        assert!(a.dirty, "drawn again without the key down");
        // the conversation held by a finger: let go as by a lift with no speed
        let mut a = crate::test_agent();
        a.saved.peer = Some([9; 32]);
        a.lines = (0..30).map(|i| (i % 2 == 0, format!("line {i} of a long conversation"))).collect();
        let fonts = Fonts::load();
        let mut cv = screen();
        frame_at(&a, &mut cv, &f, &fonts, Instant::now());
        let (x, y) = (fp::px(180.), fp::px(300.));
        a.touch_down(x, y, 1_000, &f);
        assert!(a.composer.touch.is_some_and(|t| t.scrolling));
        for i in 1..6 {
            a.touch_move(x, y + fp::px(12. * i as f32), 1_000 + 8_000 * i as u64);
        }
        assert!(a.composer.log.borrow().scroll.tracking());
        a.let_go();
        assert!(a.composer.touch.is_none());
        assert!(!a.composer.log.borrow().scroll.tracking(), "not held when it comes back");
    }

    /// (#181, PR #353 review) Delete held in the composer goes through the shared keyboard:
    /// letters at first, then whole words; it stops as the finger lifts or is taken away.
    #[test]
    fn delete_held_in_the_composer_takes_letters_then_words() {
        let _look = classic();
        let f = Typography::load();
        let typing = || {
            let mut a = crate::test_agent();
            a.saved.peer = Some([9; 32]);
            a.composer.typing = true;
            a.composer.keys.stand();
            a.composer.draft = "one two three four five six seven eight nine ten".into();
            a
        };
        // the delete key's middle, in logical px from the keyboard's top (the third row)
        let (x, y) = (fp::px(333.5), violet::keyboard::TOP + fp::px(136.));
        let mut a = typing();
        assert_eq!(a.composer.keys.key_at(x, y), Some(Key::Back));
        let t0 = Instant::now();
        a.touch_down(x, y, 1_000, &f);
        assert_eq!(a.composer.draft, "one two three four five six seven eight nine te", "one letter as it goes down");
        // (each check falls midway between two repeats, so a slow machine has room)
        a.tick_keys(t0 + Duration::from_millis(1590));
        assert_eq!(a.composer.draft, "one two three four five six", "twenty letters, one every 60 ms");
        a.tick_keys(t0 + Duration::from_millis(1820));
        assert_eq!(a.composer.draft, "one two three four ", "then a word every 150 ms");
        assert!(a.touch_up(2_000), "the keyboard's touch is no tap");
        a.tick_keys(t0 + Duration::from_secs(10));
        assert_eq!(a.composer.draft, "one two three four ", "lifted, it stops");
        // taken away with no lift: it stops too
        let mut a = typing();
        a.touch_down(x, y, 1_000, &f);
        a.let_go();
        a.tick_keys(Instant::now() + Duration::from_secs(10));
        assert_eq!(a.composer.draft, "one two three four five six seven eight nine te");
        assert_eq!(a.composer.keys.pressed, None);
    }

    /// (PR #353 review) Send on the keyboard goes as the finger lifts on it, not as it lands:
    /// slid off before the lift, nothing is sent and the draft stays.
    #[test]
    fn send_slid_off_before_the_lift_sends_nothing() {
        let _look = classic();
        let f = Typography::load();
        let mut a = crate::test_agent();
        a.saved.peer = Some([9; 32]);
        a.composer.typing = true;
        a.composer.keys.stand();
        a.composer.draft = "hello".into();
        // send, and space beside it, in the bottom row
        let y = violet::keyboard::TOP + fp::px(184.);
        let (go, space) = (fp::px(312.), fp::px(180.));
        assert_eq!(a.composer.keys.key_at(go, y), Some(Key::Go));
        assert_eq!(a.composer.keys.key_at(space, y), Some(Key::Space));
        a.touch_down(go, y, 1_000, &f);
        assert_eq!(a.composer.draft, "hello", "nothing goes as the finger lands");
        assert!(a.lines.is_empty());
        // (a finger slides in small steps: one jump that far is a second thumb)
        for (n, x) in (space..go).rev().step_by(fp::px(6.) as usize).enumerate() {
            a.touch_move(x, y, 1_000 + 16 * n as u64);
        }
        assert_eq!(a.composer.keys.pressed, None, "off send, it is let go");
        assert!(a.touch_up(2_000));
        assert_eq!(a.composer.draft, "hello", "slid off, the draft stays");
        assert!(a.lines.is_empty() && a.chat.pending.is_empty(), "and nothing is sent");
        // a whole tap on send sends it
        a.touch_down(go, y, 3_000, &f);
        a.touch_move(go + fp::px(2.), y, 3_200);
        assert!(a.touch_up(3_500));
        assert!(a.composer.draft.is_empty());
        assert_eq!(a.lines, vec![(true, "hello".into())]);
        assert_eq!(a.chat.pending.len(), 1);
    }

    /// A letter tapped in the composer is written once, as the finger lifts.
    #[test]
    fn a_letter_tapped_in_the_composer_is_written_once_as_it_lifts() {
        let _look = classic();
        let f = Typography::load();
        let mut a = crate::test_agent();
        a.saved.peer = Some([9; 32]);
        a.composer.typing = true;
        a.composer.keys.stand();
        // `x` in the third row
        let (x, y) = (fp::px(109.), violet::keyboard::TOP + fp::px(136.));
        assert_eq!(a.composer.keys.key_at(x, y), Some(Key::Char('x')));
        a.touch_down(x, y, 1_000, &f);
        assert_eq!(a.composer.draft, "", "nothing while it is down");
        assert!(a.touch_up(2_000), "no tap after it, so not written twice");
        assert_eq!(a.composer.draft, "x");
    }

    #[test]
    fn the_small_ring_turns_only_where_it_can_be_seen() {
        let _look = classic();
        // its square, not its row's top, decides: a row that begins over the cut but whose ring
        // stands under it asks for no frames
        let at = |relay: f32| PairDrawn { mode: Pairing::Code, plate: 204., high: 291.59, relay, row: 56., cut: Some(703.), spinning: true, code_whole: true };
        assert!(at(623.59).spinner_seen());
        assert!(!at(690.).spinner_seen());
        assert!(!at(706.).spinner_seen());
        assert!(!PairDrawn { spinning: false, ..at(623.59) }.spinner_seen());
    }

    #[test]
    fn a_ring_put_away_while_its_voice_still_falls_asks_for_no_frames() {
        let _look = classic();
        // round 4 review: the ring where the answer will stand, put away the moment the agent
        // has said it, kept its voice's last level (nothing moved it on while it was away) and
        // with it `lively`: the conversation was drawn whole at every frame from then on
        let f = Typography::load();
        let fonts = Fonts::load();
        let mut a = crate::test_agent();
        a.saved.peer = Some([9; 32]);
        a.lines = vec![(true, "Build a weather application".into())];
        a.composer.ring_in.set(Some(Instant::now() - Duration::from_secs(2)));
        (a.activity, a.speaking, a.out_level) = (crate::Activity::Speaking, true, 1.);
        let mut cv = screen();
        for _ in 0..8 {
            frame_at(&a, &mut cv, &f, &fonts, Instant::now());
            std::thread::sleep(Duration::from_millis(17));
        }
        assert!(a.composer.pending_ring.borrow().dust.lively());
        // said: the ring goes with the next frame, its voice still falling off
        (a.activity, a.speaking, a.out_level) = (crate::Activity::Listening, false, 0.);
        frame_at(&a, &mut cv, &f, &fonts, Instant::now());
        assert_eq!(motion(&a), Motion::Still, "idle after the answer: no frames");
        // the same for the ring over the first words, put away while you talk here
        let mut a = crate::test_agent();
        a.saved.peer = Some([9; 32]);
        (a.activity, a.speaking, a.out_level) = (crate::Activity::Speaking, true, 1.);
        for _ in 0..8 {
            frame_at(&a, &mut cv, &f, &fonts, Instant::now());
            std::thread::sleep(Duration::from_millis(17));
        }
        assert!(a.composer.first_ring.borrow().dust.lively());
        (a.activity, a.speaking, a.out_level) = (crate::Activity::Listening, false, 0.);
        (a.home_session, a.muted) = (true, false);
        frame_at(&a, &mut cv, &f, &fonts, Instant::now());
        // (Display's edge carries the voice now; this screen's own sides are not drawn)
        a.composer.sides_off.set(true);
        assert_eq!(motion(&a), Motion::Still, "the first ring away while you talk: no frames");
    }

    fn paired_sessions() -> (crate::secure::Session, crate::secure::Session) {
        use crate::secure::{self, Identity};
        let phone = Identity::from_seed([11; 32]);
        let mac = Identity::from_seed([22; 32]);
        let (pk, mk) = (phone.public(), mac.public());
        let room = secure::session_room(&pk, &mk);
        let p = secure::offer(&phone, secure::PHONE, secure::SESSION, &room, None);
        let hp = secure::parse_hello(&p.message, &room).unwrap();
        let m = secure::answer(&mac, secure::MAC, secure::SESSION, &room, None, &hp.x);
        let hm = secure::parse_hello(&m.message, &room).unwrap();
        let phone_s = secure::complete(p, &hm, secure::PHONE, &room, &pk, &mk).unwrap();
        let mac_s = secure::complete(m, &hp, secure::MAC, &room, &pk, &mk).unwrap();
        (phone_s, mac_s)
    }

    #[test]
    fn ask_handoff_populates_editable_draft_without_sending() {
        let _look = classic();
        let mut a = crate::test_agent();
        let (phone_s, _mac_s) = paired_sessions();
        let (tx, rx) = std::sync::mpsc::channel();
        a.saved.peer = Some([9; 32]);
        a.session = Some(phone_s);
        a.link = Some(crate::link::Outbox::from_sender(tx));
        let path = std::env::temp_dir().join(format!(".faceplate-ask-unit-{}", std::process::id()));
        let path_s = path.to_string_lossy().into_owned();
        std::fs::write(&path, "Draft a note about missions").unwrap();
        a.composer.receive_from(&path_s);
        assert!(!path.exists(), "handoff file is removed after read");
        assert_eq!(a.composer.draft, "Draft a note about missions");
        assert!(a.composer.typing);
        assert!(a.pending_send.is_none());
        assert!(rx.try_recv().is_err(), "draft handoff must not auto-send");
    }

    #[test]
    fn missions_display_as_cards_without_affecting_plain_chat() {
        let _look = classic();
        let brief = "VioletOS Mission #178: Focus Timer\nCategory: Apps | Tier: Medium\nIssue: https://github.com/Immortal-Protocols/VioletOS/issues/178\n\nGoal:\nBuild a timer.";
        let card = MissionCard::from_brief(brief).unwrap();
        assert_eq!(card.title, "Focus Timer");
        assert!(card.app);
        assert!(!MissionCard::from_brief(&brief.replace("Apps", "OS")).unwrap().app);
        assert!(MissionCard::from_brief("VioletOS Mission #178: Focus Timer").is_none());

        let mut a = crate::test_agent();
        a.saved.peer = Some([9; 32]);
        a.submit_handoff(brief.into());
        assert!(has_talk(&a));
        assert_eq!(queued_mission(&a), Some(brief));
        assert_eq!(card.status(&a, true, true), "Connecting to Violet Agent…");

        let (phone, _) = paired_sessions();
        a.session = Some(phone);
        a.flush_pending_send();
        a.on_json(serde_json::json!({"t": "transcript", "who": "user", "text": brief,"message_id":a.chat.pending[0].id,"conversation_id":a.chat.conversation}));
        assert_eq!(a.lines, vec![(true, brief.into())]);
        assert_eq!(card.status(&a, false, true), "App creation requested");
        let mut cv = screen();
        frame_at(&a, &mut cv, &Typography::load(), &Fonts::load(), Instant::now());
        picture(&cv, "agent-mission-build-card");
    }

    /// The Mac's list moves the card of the mission it names, and adds no line: after a reconnection the conversation
    /// used to be pushed out by the missions of weeks ago.
    #[test]
    fn the_macs_builds_update_the_cards_that_are_there() {
        let _look = classic();
        let (mut a, rx, mut mac, ..) = crate::tests::connected_agent();
        let brief = "VioletOS Mission #178: Focus Timer\nCategory: Apps | Tier: Medium\nIssue: https://example.com/178";
        a.lines = vec![(true, brief.into()), (false, "It will show here.".into())];
        a.lines.extend((0..10).map(|n| (n % 2 == 0, format!("line {n}"))));
        let before = a.lines.clone();
        for (n, (stage, label)) in [
            ("queued", "App build queued"),
            ("building", "Creating app…"),
            ("ready", "App built · awaiting delivery"),
            ("installing", "Installing app…"),
            ("installed", "Installed on this phone"),
            ("failed", "Didn’t finish · retry on your Mac"),
        ].into_iter().enumerate() {
            let mut rows = vec![serde_json::json!({"id": 178, "title": "Focus Timer", "stage": stage})];
            rows.extend((1..=20).map(|id| serde_json::json!({"id": id, "title": "Focus Timer", "stage": "failed"})));
            a.on_json(serde_json::json!({"t": "builds", "sequence": n + 1, "builds": rows}));
            assert_eq!(MissionCard::from_brief(&a.lines[0].1).unwrap().status(&a, false, true), label);
            let answer = crate::tests::drain_json(&rx, &mut mac);
            assert!(answer.iter().any(|m| m["t"] == "builds_applied" && m["sequence"] == n + 1), "{answer:?}");
        }
        assert_eq!(a.lines, before);
        // its card has gone from the chat, and then it fails: that is still said, once
        a.lines.remove(0);
        for (n, stage) in [(7, "building"), (8, "failed"), (9, "failed")] {
            a.on_json(serde_json::json!({"t": "builds", "sequence": n, "builds": [{"id": 178, "title": "Focus Timer", "stage": stage}]}));
            assert_eq!(a.lines.len(), if n == 7 { 11 } else { 12 });
        }
        let card = MissionCard::from_brief(&a.lines[11].1).unwrap();
        assert_eq!((card.number, card.status(&a, false, true)), (178, "Didn’t finish · retry on your Mac"));
        a.lines = before.clone();
        // an older Mac's word for one build does the same
        a.on_json(serde_json::json!({"t": "mission_build", "number": 178, "title": "Focus Timer", "stage": "building"}));
        assert_eq!(MissionCard::from_brief(&a.lines[0].1).unwrap().status(&a, false, true), "Creating app…");
        assert_eq!(a.lines, before);
    }

    #[test]
    fn send_handoff_submits_immediately_when_session_is_ready() {
        let _look = classic();
        let mut a = crate::test_agent();
        let (phone_s, mut mac_s) = paired_sessions();
        let (tx, rx) = std::sync::mpsc::channel();
        a.saved.peer = Some([9; 32]);
        a.session = Some(phone_s);
        a.typed_status_supported = true;
        a.link = Some(crate::link::Outbox::from_sender(tx));
        a.composer.draft = "old draft".into();
        a.composer.typing = true;
        let path = std::env::temp_dir().join(format!(".faceplate-send-now-{}", std::process::id()));
        let path_s = path.to_string_lossy().into_owned();
        std::fs::write(&path, "  Start Mission #178: Build Missions App \n").unwrap();
        a.receive_send_from(&path_s);
        assert!(!path.exists(), "send handoff file is removed after read");
        assert!(a.pending_send.is_some());
        assert!(a.composer.draft.is_empty());
        assert!(!a.composer.typing);
        assert_eq!(a.composer.message, "Sending…");
        let sealed = rx.try_recv().expect("immediate typed turn sent to Mac");
        let plain = mac_s.open(&sealed).expect("valid sealed record");
        assert_eq!(plain[0], 0x10);
        let json: serde_json::Value = serde_json::from_slice(&plain[1..]).unwrap();
        assert_eq!(json["t"], "typed");
        assert_eq!(json["text"], "Start Mission #178: Build Missions App");
        assert_eq!(json["message_id"], a.chat.pending[0].id);
        assert_eq!(a.lines, vec![(true, "Start Mission #178: Build Missions App".into())]);
        a.receive_typed_status(&serde_json::json!({"conversation_id":a.chat.conversation,"message_id":json["message_id"],"status":"accepted"}));
        assert!(a.pending_send.is_none());
    }

    #[test]
    fn send_handoff_queues_while_connecting_and_flushes_when_session_comes_up() {
        let _look = classic();
        let mut a = crate::test_agent();
        let (phone_s, mut mac_s) = paired_sessions();
        let (tx, rx) = std::sync::mpsc::channel();
        a.saved.peer = Some([9; 32]);
        a.relay_up = true;
        a.link = Some(crate::link::Outbox::from_sender(tx));
        let path = std::env::temp_dir().join(format!(".faceplate-send-queue-{}", std::process::id()));
        let path_s = path.to_string_lossy().into_owned();
        std::fs::write(&path, "Execute Mission #42").unwrap();
        a.receive_send_from(&path_s);
        assert!(!path.exists());
        assert_eq!(a.pending_send.as_deref(), Some("Execute Mission #42"));
        assert_eq!(a.composer.message, "Connecting to send…");
        assert!(rx.try_recv().is_err(), "nothing sent before session handshake");
        // Session comes up: queued mission submits automatically.
        a.session = Some(phone_s);
        a.typed_status_supported = true;
        a.flush_pending_send();
        assert!(a.pending_send.is_some());
        assert_eq!(a.composer.message, "Sending…");
        let sealed = rx.try_recv().expect("queued typed turn flushed on session ready");
        let plain = mac_s.open(&sealed).expect("valid sealed record");
        assert_eq!(plain[0], 0x10);
        let json: serde_json::Value = serde_json::from_slice(&plain[1..]).unwrap();
        assert_eq!(json["t"], "typed");
        assert_eq!(json["text"], "Execute Mission #42");
        assert_eq!(json["message_id"], a.chat.pending[0].id);
        assert_eq!(a.lines, vec![(true, "Execute Mission #42".into())]);
    }

    #[test]
    fn keyboard_send_echoes_offline_in_both_designs_and_keeps_twelve_lines() {
        let _look = classic();
        for form in ["faceplate", "studio"] {
            violet::faceplate::look::wear(violet::faceplate::look::settings_from(&[("form", form)]));
            let mut a = crate::test_agent();
            a.saved.peer = Some([9; 32]);
            for n in 0..14 {
                a.composer.draft = format!("Harmless message {n}");
                a.composer.typing = true;
                a.typed_key(Key::Go);
            }
            assert_eq!(a.lines.len(), 12);
            assert_eq!(a.lines.first().unwrap().1, "Harmless message 2");
            assert_eq!(a.lines.last().unwrap().1, "Harmless message 13");
            assert_eq!(a.chat.pending.len(), 14);
            assert!(a.composer.draft.is_empty());
            assert_eq!(a.composer.message, "Connecting to send…");
            let mut cv = screen();
            frame_at(&a, &mut cv, &Typography::load(), &Fonts::load(), Instant::now());
            picture(&cv, &format!("agent-send-local-echo-{form}"));
        }
    }

    #[test]
    fn model_picker_confirmation_fits_above_keyboard_and_keeps_draft() {
        let _look = classic();
        let f=Typography::load(); let fonts=Fonts::load();
        for form in ["faceplate","studio"] {
            violet::faceplate::look::wear(violet::faceplate::look::settings_from(&[("form",form)]));
            let mut a=crate::test_agent();a.saved.peer=Some([9;32]);
            let (phone,_) = paired_sessions();a.session=Some(phone);
            a.composer.draft="Keep this unsent draft".into();a.composer.typing=true;
            a.models.receive(&serde_json::json!({"selected":"local","revision":"r1","options":[{"id":"local","available":true},{"id":"bro","available":false,"reason":"Sign in on Mac"},{"id":"codex","available":true}]}));
            let mut cv=screen();let now=Instant::now();
            frame_at(&a,&mut cv,&f,&fonts,now);
            frame_at(&a,&mut cv,&f,&fonts,now+Duration::from_secs(2));
            a.models.open=true;
            frame_at(&a,&mut cv,&f,&fonts,now+Duration::from_secs(2));
            picture(&cv,&format!("agent-model-picker-{form}-typing"));
            let tools=a.composer.tool_y();let top=tools-246.;
            assert!(a.model_tap(100.,top+160.,tools,form=="studio"));
            assert_eq!(a.models.confirming.as_deref(),Some("codex"));
            assert!(!a.models.pending());
            frame_at(&a,&mut cv,&f,&fonts,now+Duration::from_secs(2));
            picture(&cv,&format!("agent-model-confirm-{form}-typing"));
            assert_eq!(a.composer.draft,"Keep this unsent draft");
            assert!(top>=32. && top+236.<violet::keyboard::TOP as f32/2.);
            a.model_tap(80.,top+190.,tools,form=="studio");
            assert!(!a.models.pending());assert!(!a.models.open);
        }
    }

    #[test]
    fn send_handoff_ignores_empty_and_oversized_files() {
        let _look = classic();
        let mut a = crate::test_agent();
        let (phone_s, _mac_s) = paired_sessions();
        let (tx, rx) = std::sync::mpsc::channel();
        a.saved.peer = Some([9; 32]);
        a.session = Some(phone_s);
        a.link = Some(crate::link::Outbox::from_sender(tx));
        let empty = std::env::temp_dir().join(format!(".faceplate-send-empty-{}", std::process::id()));
        std::fs::write(&empty, "   \n").unwrap();
        a.receive_send_from(&empty.to_string_lossy());
        assert!(!empty.exists());
        let big = std::env::temp_dir().join(format!(".faceplate-send-big-{}", std::process::id()));
        std::fs::write(&big, "x".repeat(4097)).unwrap();
        a.receive_send_from(&big.to_string_lossy());
        assert!(!big.exists());
        assert!(a.pending_send.is_none());
        assert!(rx.try_recv().is_err());
    }
}
