//! Shared Faceplate geometry, type and dot artwork. Public dimensions are logical pixels.
//! Colours, type sizes and corners are those of the look in use (look.rs), never constants:
//! `g()` gives the roles of the ground, `b()` those of a box, `t()` the text styles.
pub mod art;
pub mod back;
/// (9 Dec) the build on Home: what the agent tells Home of the Mac's build (`agent.build`).
pub mod building;
pub mod colours;
pub mod edge;
/// What a touch feels like: the six haptic signals, at their moments (src/motion/haptics.js).
pub mod feel;
pub mod interactions;
pub mod look;
pub mod looks;
/// (8 Dec) the marker pictures (the design's rough icons), flattened by tools/import_faceplate.py.
pub mod marks;
pub mod orb;
pub mod parts;
pub mod scroll;
pub mod semantics;
pub mod soft;
pub mod spring;
/// (8 Dec) Studio's parts: the page, rows, keys, the places at the foot, the search field, figures.
pub mod studio;
/// (8 Dec) the agent's ring (os/ring.js).
pub mod ring;
pub mod themes;
pub mod tokens;
/// (9 Dec) Home's picture, handed to the agent for the first run's card over it (os/pairsheet.js).
pub mod under;
pub mod voice;
/// Round 23: the soft edge at the top of a scrolling window (`fp-screen window`).
pub mod window;

pub mod swipe;
pub mod tape;
pub const OPEN_REQUEST: &str = "/tmp/.faceplate-open";
pub const AGENT_SEND: &str = "/tmp/.faceplate-send";

/// An application that makes or hears sound tells the system its level (0 to 1), about
/// thirty times a second while there is sound, so that its tile on Home can move with it
/// (`os.sound(id, fn)` in the reference). `None` when the sound has stopped. The value is
/// kept in memory only (a shared setting `sound.<app>` that is never written to storage).
pub fn tell_sound(app: &str, level: Option<f32>) {
    let value = level.map_or("-".to_string(), |l| ((l.clamp(0.0, 1.0) * 255.0).round() as u32).to_string());
    let _ = crate::sys(&format!("set sound.{app} {value}"));
}

/// The level an application last told, or None when it makes no sound.
pub fn sound_of(app: &str) -> Option<f32> {
    crate::sys(&format!("get sound.{app}")).trim().parse::<u32>().ok().map(|n| n.min(255) as f32 / 255.0)
}

/// Image apps ask Home to open a catalog entry, without gaining the system capability.
pub fn request_open(name: &str) -> std::io::Result<()> {
    if name.is_empty()
        || name.len() > 64
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(std::io::Error::other("Invalid application name"));
    }
    let pending = format!("{OPEN_REQUEST}.{}", std::process::id());
    std::fs::write(&pending, name)?;
    std::fs::rename(pending, OPEN_REQUEST)?;
    if crate::sys("home") != "ok" {
        let _ = std::fs::remove_file(OPEN_REQUEST);
        return Err(std::io::Error::other("Couldn’t reach Home"));
    }
    Ok(())
}

/// Hand an editable request to the foreground Agent through its declared shared directory.
pub fn write_agent_draft(request: &str) -> std::io::Result<()> {
    let tmp = format!("/tmp/.faceplate-ask.{}", std::process::id());
    std::fs::write(&tmp, request.trim())?;
    std::fs::rename(tmp, "/tmp/.faceplate-ask")?;
    Ok(())
}

pub fn ask_agent(request: &str) -> std::io::Result<()> {
    write_agent_draft(request)?;
    request_open("agent")
}

fn write_agent_send_to(path: &str, request: &str) -> std::io::Result<()> {
    let text = request.trim();
    if text.is_empty() {
        return Err(std::io::Error::other("Empty request"));
    }
    let tmp = format!("{path}.{}", std::process::id());
    std::fs::write(&tmp, text)?;
    std::fs::rename(tmp, path)?;
    Ok(())
}

/// Hand a request to the Agent for immediate submission through its declared shared file.
pub fn write_agent_send(request: &str) -> std::io::Result<()> {
    write_agent_send_to(AGENT_SEND, request)
}

/// Hand a request to the Agent, bring it to the foreground, and immediately submit it.
pub fn send_to_agent(request: &str) -> std::io::Result<()> {
    write_agent_send(request)?;
    if let Err(err) = request_open("agent") {
        let _ = std::fs::remove_file(AGENT_SEND);
        return Err(err);
    }
    Ok(())
}
pub use self::look::{look, refresh, Look};
pub use self::looks::{Style, Type};
pub use self::themes::Roles;
use self::tokens::{device, size, TextStyle};
use crate::{Canvas, Color, Face, Rect};

pub const TYPEFACE: &str = look::TYPEFACE;
pub const SCALE: f32 = device::HANDSET.scale;

/// The roles of the ground: the casing, print that stands on it, wells cut into it.
pub fn g() -> &'static Roles {
    &look().ground
}

/// The roles of a box set into the ground (a tile, a key, a row, a field) and of what stands in it.
pub fn b() -> &'static Roles {
    &look().boxes
}

/// The text styles of the type scale in use.
pub fn t() -> &'static Type {
    &look().text
}

impl From<TextStyle> for Style {
    fn from(s: TextStyle) -> Self {
        Style { mono: s.mono, size: s.size, line: s.line, weight: s.weight, tracking_em: s.tracking_em, uppercase: s.uppercase }
    }
}

pub fn px(logical: f32) -> i32 {
    (logical * SCALE).round() as i32
}

/// A logical position on the nearest whole device pixel: what a list's offset (or a sheet's,
/// a panel's) is drawn at, so that everything in it moves by whole device pixels together
/// with its text (`Canvas::shifted`). The physics keeps the exact value.
pub fn snap(logical: f32) -> f32 {
    (logical * SCALE).round() / SCALE
}

pub fn bounds(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect::new(px(x), px(y), px(x + w), px(y + h))
}

/// A box: one rounded rectangle with the corner of a key (8, or 16 when corners are round).
pub fn plate(canvas: &mut Canvas, rect: Rect, fill: Color) {
    canvas.round_rect(rect, look().corner.key * SCALE, fill)
}

/// A tile or a plate: the same rectangle with the corner of a tile (8, or 18 when round).
pub fn tile(canvas: &mut Canvas, rect: Rect, fill: Color) {
    canvas.round_rect(rect, look().corner.tile * SCALE, fill)
}

/// A part nested in a box (a thumb, a tag, a fill): the inner corner.
pub fn inner(canvas: &mut Canvas, rect: Rect, fill: Color) {
    canvas.round_rect(rect, look().corner.inner * SCALE, fill)
}

/// Static fonts share a glyph cache across every point size within one application.
pub struct Typography {
    light: Face,
    regular: Face,
    medium: Face,
    mono: Face,
}

macro_rules! handoff_face {
    ($name:literal) => {{
        #[cfg(feature = "image-fonts")]
        let face = Face::named(concat!("/etc/fonts/faceplate/", $name), || {
            std::borrow::Cow::Owned(std::fs::read(concat!("/etc/fonts/faceplate/", $name)).expect(concat!("missing ", $name)))
        });
        #[cfg(not(feature = "image-fonts"))]
        let face = Face::named(concat!("/etc/fonts/faceplate/", $name), || {
            std::borrow::Cow::Borrowed(&include_bytes!(concat!("../../fonts/faceplate/", $name))[..])
        });
        face
    }};
}

impl Typography {
    pub fn load() -> Self {
        crate::frame::start_mark("fonts begin");
        let me = Self {
            light: handoff_face!("Inter-Light.ttf"),
            regular: handoff_face!("Inter-Regular.ttf"),
            medium: handoff_face!("Inter-Medium.ttf"),
            mono: handoff_face!("GeistMono-Regular.ttf"),
        };
        crate::frame::start_mark("faceplate fonts");
        me
    }

    fn face(&self, style: &Style) -> Face {
        let base = match (style.mono, style.weight) {
            (true, _) => &self.mono,
            (_, 300) => &self.light,
            (_, 500) => &self.medium,
            _ => &self.regular,
        };
        base.resized(style.size * SCALE)
    }

    pub fn width(&self, style: impl Into<Style>, value: &str) -> f32 {
        let style = style.into();
        self.face(&style)
            .tracked_width(value, style.tracking_em * style.size * SCALE)
            / SCALE
    }

    /// x and top refer to the CSS line box, not the glyph's ink box.
    pub fn label(
        &self,
        canvas: &mut Canvas,
        style: impl Into<Style>,
        value: &str,
        x: f32,
        top: f32,
        color: Color,
    ) {
        let style = style.into();
        let face = self.face(&style);
        // The line box as the reference's browser lays it out: ascent and descent rounded to
        // whole logical pixels, the leading shared above and below, the upper half rounded down.
        let (ascent, descent) = face.line_metrics();
        let (ascent, descent) = ((ascent / SCALE).round(), (descent / SCALE).round());
        // A line that begins on half a pixel is set on the next whole one, as the browser sets it.
        // That rule is applied where the line stands at rest, and the line is then moved by
        // the canvas's whole-device-pixel shift (a list's snapped scroll, a sheet on its way):
        // so it moves with its box pixel for pixel instead of in steps of a whole logical
        // pixel (with no shift this is the rule as it was, bit for bit).
        let shift = canvas.shift_y();
        let rest = if shift == 0 { top } else { top - shift as f32 / SCALE };
        let baseline = px((rest + ((style.line - (ascent + descent)) / 2.0).floor() + ascent + 0.5).floor()) + shift;
        face.draw_run(
            canvas,
            value,
            px(x),
            baseline,
            color,
            style.tracking_em * style.size * SCALE,
            true,
        );
    }

    /// The same line set so that it ends at `right`.
    pub fn label_end(&self, canvas: &mut Canvas, style: impl Into<Style>, value: &str, right: f32, top: f32, color: Color) {
        let style = style.into();
        self.label(canvas, style, value, right - self.width(style, value), top, color)
    }

    /// The same line centred between `left` and `right`.
    pub fn label_mid(&self, canvas: &mut Canvas, style: impl Into<Style>, value: &str, left: f32, right: f32, top: f32, color: Color) {
        let style = style.into();
        self.label(canvas, style, value, (left + right - self.width(style, value)) / 2.0, top, color)
    }

    /// Shorten a line with an ellipsis until it is no wider than `width`.
    pub fn fit(&self, style: impl Into<Style>, value: &str, width: f32) -> String {
        let style = style.into();
        if self.width(style, value) <= width {
            return value.to_string();
        }
        let mut text = value.to_string();
        while crate::emoji::pop(&mut text) && !text.is_empty() {
            let trial = text.trim_end().to_string() + "…";
            if self.width(style, &trial) <= width {
                return trial;
            }
        }
        "…".into()
    }
}

/// The 48 by 2 footer mark in the handset shell.
pub fn home_indicator(canvas: &mut Canvas) {
    let bounds = bounds(
        (tokens::device::HANDSET.width - tokens::space::S48) / 2.,
        tokens::device::HANDSET.height - tokens::space::S4 - tokens::space::S2,
        tokens::space::S48,
        tokens::space::S2,
    );
    let tone = g().line_strong;
    canvas.round_rect_alpha(bounds, SCALE, tone, (tone >> 24) as f32 / 255.);
}

// ---------------------------------------------------------------- the dot (HANDOFF 4.4)

/// Where the drawn part of a picture (not its empty grid) meets its box, along one axis.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Hold {
    Grid,
    Start,
    Centre,
    End,
}

/// `dotLayout` in src/components/dots.js: how a matrix is laid out in a box `side` high.
#[derive(Clone, Copy, Debug)]
struct Layout {
    pitch: f32,
    width: f32,
    height: f32,
    size: f32,
    inset: f32,
    radius: f32,
    /// A square on its point.
    turn: bool,
    /// Square pixels that touch.
    fine: bool,
    round: bool,
}

fn layout(shape: &str, side: f32, cols: usize, rows: usize) -> Layout {
    let (c, r) = (cols as f32, rows as f32);
    let round = |k: f32| {
        let p = side / r;
        Layout { pitch: p, width: c * p, height: side, size: k * p, inset: (1.0 - k) / 2.0 * p, radius: k / 2.0 * p, turn: false, fine: false, round: true }
    };
    match shape {
        "bold" => round(art::DOT_BOLD),
        "fine" => round(art::DOT_FINE),
        "diamond" => {
            let p = side / r;
            let k = art::DOT_DIAMOND;
            Layout { pitch: p, width: c * p, height: side, size: k * p, inset: (1.0 - k) / 2.0 * p, radius: 0.0, turn: true, fine: false, round: false }
        }
        "pixel" => {
            let fine = rows == 31 || rows == 17;
            let pitch = if fine { (((side / r) * 2.0).round() / 2.0).max(1.0) } else { (side / r).round().max(2.0) };
            let size = if fine { pitch } else { pitch - if pitch >= 4.0 { 1.0 } else { 0.5 } };
            Layout { pitch, width: c * pitch, height: r * pitch, size, inset: (pitch - size) / 2.0, radius: 0.0, turn: false, fine, round: false }
        }
        "square" => {
            let pitch = (side / r).round().max(2.0);
            let size = ((pitch * 0.64 * 2.0).round() / 2.0).min(pitch - 1.0).max(1.0);
            let radius = if size >= 3.0 { 1.0 } else if size >= 2.0 { 0.5 } else { 0.0 };
            Layout { pitch, width: c * pitch, height: r * pitch, size, inset: (pitch - size).floor() / 2.0, radius, turn: false, fine: false, round: false }
        }
        _ => round(art::DOT_ROUND),
    }
}

/// `joinRuns` in src/components/dots.js, as written: which lit cells are drawn (1 = a dot or
/// the head of a line, 2 = swallowed by a line) and how far each head reaches right and down.
#[cfg(test)]
fn join_runs(lit: &dyn Fn(i32, i32) -> bool, w: usize, h: usize, mode: &str) -> (Vec<u8>, Vec<(i32, i32)>) {
    let mut j = Joined::default();
    join_runs_in(lit, w, h, mode, &mut j);
    (j.state, j.reach)
}

/// What `join_runs` works in: kept from one picture to the next, so a picture drawn every
/// frame allocates nothing (perf-12).
#[derive(Default)]
struct Joined {
    state: Vec<u8>,
    reach: Vec<(i32, i32)>,
    runs: Vec<(i32, i32, i32, i32, i32)>,
    sorted: Vec<(i32, i32, i32, i32, i32)>,
    taken: Vec<bool>,
}

thread_local! {
    static JOINED: std::cell::RefCell<Joined> = const { std::cell::RefCell::new(Joined { state: Vec::new(), reach: Vec::new(), runs: Vec::new(), sorted: Vec::new(), taken: Vec::new() }) };
}

/// `join_runs` into `j` (its `state` and `reach`).
fn join_runs_in(lit: &dyn Fn(i32, i32) -> bool, w: usize, h: usize, mode: &str, j: &mut Joined) {
    let (wi, hi) = (w as i32, h as i32);
    let on = |x: i32, y: i32| x >= 0 && y >= 0 && x < wi && y < hi && lit(x, y);
    let Joined { state, reach, runs, sorted, taken } = j;
    state.clear();
    state.resize(w * h, 0);
    reach.clear();
    reach.resize(w * h, (0, 0));
    runs.clear();
    let (across, down, least) = (mode != "slats", mode != "slots", if mode == "strokes" { 4 } else { 2 });
    for y in 0..hi {
        for x in 0..wi {
            if !on(x, y) {
                continue;
            }
            state[(y * wi + x) as usize] = 1;
            if across && !on(x - 1, y) {
                let mut n = 1;
                while on(x + n, y) {
                    n += 1;
                }
                if n >= least {
                    runs.push((n, x, y, 1, 0));
                }
            }
            if down && !on(x, y - 1) {
                let mut n = 1;
                while on(x, y + n) {
                    n += 1;
                }
                if n >= least {
                    runs.push((n, x, y, 0, 1));
                }
            }
        }
    }
    // JavaScript's sort is stable: the longest first, equal ones in the order they were found.
    // (counted by length into the buffer kept for it: no allocation, and linear)
    let longest = runs.iter().map(|r| r.0).max().unwrap_or(0).max(0) as usize;
    let mut at = [0usize; 33];
    if longest < at.len() {
        for r in runs.iter() {
            at[r.0 as usize] += 1;
        }
        // where each length begins, the longest first
        let mut place = 0;
        for n in (0..=longest).rev() {
            let count = at[n];
            at[n] = place;
            place += count;
        }
        sorted.clear();
        sorted.resize(runs.len(), (0, 0, 0, 0, 0));
        for &r in runs.iter() {
            sorted[at[r.0 as usize]] = r;
            at[r.0 as usize] += 1;
        }
        std::mem::swap(runs, sorted);
    } else {
        runs.sort_by(|a, b| b.0.cmp(&a.0));
    }
    taken.clear();
    taken.resize(w * h, false);
    for &(n, x, y, dx, dy) in runs.iter() {
        let mut s = -1;
        for i in 0..=n {
            let open = i < n && !taken[((y + dy * i) * wi + x + dx * i) as usize];
            if open && s < 0 {
                s = i;
            }
            if !open && s >= 0 {
                if i - s >= least {
                    for k in s..i {
                        let at = ((y + dy * k) * wi + x + dx * k) as usize;
                        taken[at] = true;
                        if k > s {
                            state[at] = 2;
                        }
                    }
                    reach[((y + dy * s) * wi + x + dx * s) as usize] = (dx * (i - s - 1), dy * (i - s - 1));
                }
                s = -1;
            }
        }
    }
}

/// `fineGrid` in src/icons/dots.js, as written: a picture of dots set on a grid twice as fine.
pub fn fine_grid(rows: &[u32], w: usize) -> Vec<u32> {
    let h = rows.len();
    let lit = |x: i32, y: i32| x >= 0 && y >= 0 && (x as usize) < w && (y as usize) < h && rows[y as usize] >> x & 1 == 1;
    let deep = |x: i32, y: i32| (-1..=1).all(|dy| (-1..=1).all(|dx| lit(x + dx, y + dy)));
    let edge = |x: i32, y: i32| lit(x, y) && !deep(x, y);
    let mut out = vec![0u32; 2 * h - 1];
    let mut set = |x: i32, y: i32| {
        if x >= 0 && y >= 0 && (y as usize) < 2 * h - 1 && (x as usize) < 2 * w - 1 {
            out[y as usize] |= 1 << x;
        }
    };
    for y in 0..h as i32 {
        for x in 0..w as i32 {
            if !lit(x, y) {
                continue;
            }
            set(2 * x, 2 * y);
            if deep(x, y) {
                continue;
            }
            let (r, d) = (edge(x + 1, y), edge(x, y + 1));
            if r {
                set(2 * x + 1, 2 * y);
            }
            if d {
                set(2 * x, 2 * y + 1);
            }
            if edge(x + 1, y + 1) && r == d && lit(x + 1, y) == lit(x, y + 1) {
                set(2 * x + 1, 2 * y + 1);
            }
            if edge(x - 1, y + 1) && !lit(x, y + 1) && !lit(x - 1, y) {
                set(2 * x - 1, 2 * y + 1);
            }
        }
    }
    out
}

/// A picture that moves with a sound (`react` in src/components/dots.js): the eased level
/// and its last 24 values, so a beat starts in the middle of the picture and runs outward.
#[derive(Clone, Default)]
pub struct Live {
    history: [f32; 24],
    at: usize,
    eased: f32,
    on: bool,
}

impl Live {
    /// Hand it the level now (0 to 1) and the seconds since the last call.
    pub fn push(&mut self, level: f32, dt: f32) {
        let level = if level.is_finite() { level.clamp(0.0, 1.0) } else { 0.0 };
        let dt = dt.clamp(0.0, 0.1);
        self.eased += (level - self.eased) * (1.0 - (-dt * if level > self.eased { 26.0 } else { 7.0 }).exp());
        self.history[self.at] = self.eased;
        self.at = (self.at + 1) % 24;
        self.on = true;
    }

    pub fn stop(&mut self) {
        *self = Self::default();
    }

    pub fn active(&self) -> bool {
        self.on
    }

    fn past(&self, calls: f32) -> f32 {
        let n = calls.round().clamp(0.0, 23.0) as usize;
        self.history[(self.at + 48 - 1 - n) % 24]
    }

    /// The scale of a lit dot at `far` (0 the middle of the picture, 1 its corner).
    fn swell(&self, far: f32) -> f32 {
        0.7 + 0.56 * self.past(far * 7.0) * (1.0 - 0.25 * far)
    }
}

/// How a matrix of dots is to be drawn.
#[derive(Clone, Copy)]
pub struct Dots<'a> {
    /// The shape of a dot: the system's, or `pixel` for an application's picture in that theme.
    pub shape: &'a str,
    /// How dots melt into lines: "" or "dots" for none.
    pub join: &'a str,
    pub hold: (Hold, Hold),
    pub live: Option<&'a Live>,
    pub alpha: f32,
}

impl Dots<'_> {
    /// As the system is set.
    pub fn system() -> Dots<'static> {
        let s = &look().settings;
        Dots { shape: s.get("dots"), join: s.get("join"), hold: (Hold::Grid, Hold::Grid), live: None, alpha: 1.0 }
    }
}

/// Draw a matrix of dots. `rows` are bit masks, bit 0 the leftmost column. (x, y) is the top
/// left of a box `side` high in logical pixels. Returns the rectangle the grid took, after
/// the optical move, in logical pixels: (x, y, width, height).
pub fn matrix(canvas: &mut Canvas, rows: &[u32], cols: usize, x: f32, y: f32, side: f32, color: Color, how: Dots) -> (f32, f32, f32, f32) {
    let (taken, l, inked) = placed(rows, cols, x, y, side, how);
    if !inked {
        return taken;
    }
    draw_matrix(canvas, rows, cols, taken, l, color, how);
    taken
}

/// Where `matrix` would put the grid (the rectangle it returns), without drawing it.
pub fn matrix_place(rows: &[u32], cols: usize, x: f32, y: f32, side: f32, how: Dots) -> (f32, f32, f32, f32) {
    placed(rows, cols, x, y, side, how).0
}

/// The grid's place after the optical move, its layout, and whether anything is lit.
fn placed(rows: &[u32], cols: usize, x: f32, y: f32, side: f32, how: Dots) -> ((f32, f32, f32, f32), Layout, bool) {
    let h = rows.len();
    let l = layout(how.shape, side, cols, h);
    // optical alignment: what is drawn in this frame's rest pose meets the edge asked for
    let mut ink: Option<(usize, usize, usize, usize)> = None;
    for (cy, row) in rows.iter().enumerate() {
        if *row == 0 {
            continue;
        }
        let (lo, hi) = (row.trailing_zeros() as usize, 31 - row.leading_zeros() as usize);
        ink = Some(match ink {
            None => (lo, cy, hi, cy),
            Some((x0, y0, x1, _)) => (x0.min(lo), y0, x1.max(hi), cy),
        });
    }
    let one = |hold: Hold, lo: f32, hi: f32, full: f32| match hold {
        Hold::Start => -lo,
        Hold::End => full - hi,
        Hold::Centre => (full - hi - lo) / 2.0,
        Hold::Grid => 0.0,
    };
    // A grid on whole pixels (square dots, pixels) may be a little smaller or larger than its
    // box: it keeps to the side it is held at, and is centred where it is not held.
    let spare = side - l.width;
    let (mut ox, mut oy) = (
        x + match how.hold.0 {
            Hold::Start => 0.0,
            Hold::End => spare,
            Hold::Centre | Hold::Grid => spare / 2.0,
        },
        y + (side - l.height) / 2.0,
    );
    if let Some((x0, y0, x1, y1)) = ink {
        ox += one(how.hold.0, x0 as f32 * l.pitch + l.inset, (x1 + 1) as f32 * l.pitch - l.inset, l.width);
        oy += one(how.hold.1, y0 as f32 * l.pitch + l.inset, (y1 + 1) as f32 * l.pitch - l.inset, l.height);
    }
    if !l.round {
        // square dots and pixels are cut on whole device pixels
        ox = (ox * SCALE).round() / SCALE;
        oy = (oy * SCALE).round() / SCALE;
    }
    ((ox, oy, l.width, l.height), l, ink.is_some())
}

/// Draw the lit cells of a grid placed at `taken` (from `placed`).
fn draw_matrix(canvas: &mut Canvas, rows: &[u32], cols: usize, taken: (f32, f32, f32, f32), l: Layout, color: Color, how: Dots) {
    let (ox, oy) = (taken.0, taken.1);
    let h = rows.len();
    let lit = |cx: i32, cy: i32| rows[cy as usize] >> cx & 1 == 1;
    let ink_color = |c: Color| c;
    let alpha = how.alpha;
    let centre = ((cols as f32 - 1.0) / 2.0, (h as f32 - 1.0) / 2.0);
    let reach_all = centre.0.hypot(centre.1).max(1.0);
    let swell = |cx: usize, cy: usize| how.live.filter(|live| live.active()).map_or(1.0, |live| {
        live.swell((cx as f32 - centre.0).hypot(cy as f32 - centre.1) / reach_all)
    });
    let dev = |v: f32| v * SCALE;
    if l.fine {
        // pixels that touch: runs along each row as one rectangle
        for (cy, row) in rows.iter().enumerate() {
            let mut cx = 0;
            while cx < cols {
                if row >> cx & 1 == 0 {
                    cx += 1;
                    continue;
                }
                let mut n = 1;
                while cx + n < cols && row >> (cx + n) & 1 == 1 {
                    n += 1;
                }
                let r = Rect::new(
                    dev(ox + cx as f32 * l.pitch).round() as i32,
                    dev(oy + cy as f32 * l.pitch).round() as i32,
                    dev(ox + (cx + n) as f32 * l.pitch).round() as i32,
                    dev(oy + (cy + 1) as f32 * l.pitch).round() as i32,
                );
                canvas.round_rect_alpha(r, 0.0, color, alpha);
                cx += n;
            }
        }
        return;
    }
    let joined = !matches!(how.join, "" | "dots") && !l.turn;
    JOINED.with_borrow_mut(|j| {
    if joined {
        join_runs_in(&lit, cols, h, how.join, j);
    }
    let (state, reach) = (&j.state, &j.reach);
    for cy in 0..h {
        for cx in 0..cols {
            if !lit(cx as i32, cy as i32) {
                continue;
            }
            let at = cy * cols + cx;
            let (rx, ry) = if joined {
                if state[at] != 1 {
                    continue;
                }
                reach[at]
            } else {
                (0, 0)
            };
            let k = swell(cx, cy);
            let (left, top) = (ox + cx as f32 * l.pitch + l.inset, oy + cy as f32 * l.pitch + l.inset);
            let (mx, my) = (left + l.size / 2.0, top + l.size / 2.0);
            if l.round {
                let radius = l.radius * k;
                if rx == 0 && ry == 0 {
                    if alpha >= 1.0 {
                        canvas.circle(dev(mx), dev(my), dev(radius), ink_color(color));
                    } else {
                        disc_alpha(canvas, dev(mx), dev(my), dev(radius), color, alpha);
                    }
                } else {
                    // a line as thick and as round as a dot, as long as the run
                    canvas.line(dev(mx), dev(my), dev(mx + rx as f32 * l.pitch), dev(my + ry as f32 * l.pitch), dev(radius * 2.0), color);
                }
            } else if l.turn {
                let half = l.size * k * std::f32::consts::FRAC_1_SQRT_2;
                let p = |dx: f32, dy: f32| [dev(mx + dx * half), dev(my + dy * half)];
                canvas.triangle([p(0.0, -1.0), p(1.0, 0.0), p(0.0, 1.0)], color);
                canvas.triangle([p(0.0, -1.0), p(-1.0, 0.0), p(0.0, 1.0)], color);
            } else {
                let size = l.size * k;
                let r = Rect::new(
                    dev(mx - size / 2.0).round() as i32,
                    dev(my - size / 2.0).round() as i32,
                    dev(mx + size / 2.0 + rx as f32 * l.pitch).round() as i32,
                    dev(my + size / 2.0 + ry as f32 * l.pitch).round() as i32,
                );
                canvas.round_rect_alpha(r, dev(l.radius), color, alpha);
            }
        }
    }
    });
}

fn disc_alpha(canvas: &mut Canvas, cx: f32, cy: f32, r: f32, color: Color, alpha: f32) {
    let d = (r * 2.0).round().max(1.0) as i32;
    let rect = Rect::new((cx - r).round() as i32, (cy - r).round() as i32, (cx - r).round() as i32 + d, (cy - r).round() as i32 + d);
    canvas.round_rect_alpha(rect, r, color, alpha);
}

fn widen<const N: usize>(rows: &[u16; N]) -> [u32; N] {
    rows.map(u32::from)
}

/// The stroke of a drawn icon by its size (--fp-icon-stroke-*): it does not scale with it.
fn stroke(side: f32) -> f32 {
    if side <= size::ICON_XS { 1.25 } else if side <= size::ICON_MD { size::STROKE_ICON } else if side <= size::ICON_LG { size::STROKE_MARK } else { 2.5 }
}

/// Draw operations of icons.json › line on a 24 by 24 field scaled to `side` (`op` in
/// src/icons/icons.js). Angles are degrees clockwise from twelve o'clock.
pub fn drawing(canvas: &mut Canvas, ops: &[(char, &[f32])], x: f32, y: f32, side: f32, width: f32, color: Color) {
    let k = side / 24.0;
    let at = |a: f32, b: f32| ((x + a * k) * SCALE, (y + b * k) * SCALE);
    let w = width * SCALE;
    let segment = |cv: &mut Canvas, a: (f32, f32), b: (f32, f32)| cv.line(a.0, a.1, b.0, b.1, w, color);
    let sweep = |cv: &mut Canvas, cx: f32, cy: f32, r: f32, from: f32, to: f32| {
        // as short straight pieces: the canvas's arc has no round ends, a line has
        let total = ((to - from) % 360.0 + 360.0) % 360.0;
        let total = if total == 0.0 && to != from { 360.0 } else { total };
        let steps = ((total / 8.0).ceil() as usize).max(1);
        let point = |deg: f32| {
            let a = deg.to_radians();
            at(cx + r * a.sin(), cy - r * a.cos())
        };
        for i in 0..steps {
            let (a, b) = (from + total * i as f32 / steps as f32, from + total * (i + 1) as f32 / steps as f32);
            cv.line(point(a).0, point(a).1, point(b).0, point(b).1, w, color);
        }
    };
    for (op, a) in ops {
        match op {
            'l' => segment(canvas, at(a[0], a[1]), at(a[2], a[3])),
            'p' | 'g' => {
                let points: Vec<_> = a.chunks(2).map(|p| at(p[0], p[1])).collect();
                for pair in points.windows(2) {
                    segment(canvas, pair[0], pair[1]);
                }
                if *op == 'g' && points.len() > 2 {
                    segment(canvas, points[points.len() - 1], points[0]);
                }
            }
            'c' => {
                let (cx, cy) = at(a[0], a[1]);
                canvas.ring(cx, cy, a[2] * k * SCALE, w, color);
            }
            'a' => sweep(canvas, a[0], a[1], a[2], a[3], a[4]),
            'r' => {
                let (rx, ry, rw, rh, rr) = (a[0], a[1], a[2], a[3], a[4]);
                segment(canvas, at(rx + rr, ry), at(rx + rw - rr, ry));
                segment(canvas, at(rx + rw, ry + rr), at(rx + rw, ry + rh - rr));
                segment(canvas, at(rx + rw - rr, ry + rh), at(rx + rr, ry + rh));
                segment(canvas, at(rx, ry + rh - rr), at(rx, ry + rr));
                if rr > 0.0 {
                    sweep(canvas, rx + rw - rr, ry + rr, rr, 0.0, 90.0);
                    sweep(canvas, rx + rw - rr, ry + rh - rr, rr, 90.0, 180.0);
                    sweep(canvas, rx + rr, ry + rh - rr, rr, 180.0, 270.0);
                    sweep(canvas, rx + rr, ry + rr, rr, 270.0, 360.0);
                }
            }
            'd' => {
                let (cx, cy) = at(a[0], a[1]);
                canvas.circle(cx, cy, a[2] * k * SCALE, color);
            }
            'f' => canvas.round_rect(bounds(x + a[0] * k, y + a[1] * k, a[2] * k, a[3] * k), a[4] * k * SCALE, color),
            't' => {
                let p: Vec<_> = a.chunks(2).map(|p| at(p[0], p[1])).collect();
                for i in 1..p.len().saturating_sub(1) {
                    canvas.triangle([[p[0].0, p[0].1], [p[i].0, p[i].1], [p[i + 1].0, p[i + 1].1]], color);
                }
            }
            'w' => {
                let (cx, cy, r, from, to) = (a[0], a[1], a[2], a[3], a[4]);
                let total = ((to - from) % 360.0 + 360.0) % 360.0;
                let steps = ((total / 10.0).ceil() as usize).max(1);
                let point = |deg: f32| {
                    let rad = deg.to_radians();
                    let (px, py) = at(cx + r * rad.sin(), cy - r * rad.cos());
                    [px, py]
                };
                let (mx, my) = at(cx, cy);
                for i in 0..steps {
                    canvas.triangle([[mx, my], point(from + total * i as f32 / steps as f32), point(from + total * (i + 1) as f32 / steps as f32)], color);
                }
            }
            _ => {}
        }
    }
}

/// Whether a picture in a box `side` square at (x, y) may put ink in the canvas's clip: its
/// box, with room for strokes and the optical move round it.
fn beside_clip(canvas: &Canvas, x: f32, y: f32, side: f32) -> bool {
    let room = (side * SCALE / 2.0).ceil() as i32 + 4;
    bounds(x, y, side, side).inset(-room).touches(canvas.clip())
}

/// A small icon (icons.json) in a box `side` square at (x, y): dots on a 9 by 9 matrix,
/// centred on what is lit, or drawn lines when the system's icons are `line`. The transport
/// symbols are always solid shapes.
pub fn icon(canvas: &mut Canvas, name: &str, x: f32, y: f32, side: f32, color: Color) {
    let name = if name == "previous" { "prev" } else { name };
    // its box on whole device pixels: an icon carried by a spring (a sheet, a key, the
    // keyboard) is the same raster wherever it stands, moved, and does not shimmer
    let (x, y) = (snap(x), snap(y));
    // nothing of it in what is drawn now (a frame that draws only some rows): no work
    if !beside_clip(canvas, x, y, side) {
        return;
    }
    let settings = &look().settings;
    if art::SOLID.contains(&name) || (settings.is("icons", "line") && !art::line(name).is_empty()) {
        drawing(canvas, art::line(name), x, y, side, stroke(side), color);
        return;
    }
    let Some(rows) = art::symbol(name) else { return };
    let rows = widen(rows);
    let columns = rows.iter().fold(0u32, |all, row| all | row);
    if columns == 0 {
        return;
    }
    let shape = settings.get("dots");
    let l = layout(shape, side, 9, 9);
    let (x0, x1) = (columns.trailing_zeros() as f32, (31 - columns.leading_zeros()) as f32);
    let y0 = rows.iter().position(|&row| row != 0).unwrap() as f32;
    let y1 = rows.iter().rposition(|&row| row != 0).unwrap() as f32;
    let half = |v: f32| if l.inset == 0.0 || l.pitch.fract() == 0.0 { (v * 2.0).round() / 2.0 } else { v };
    let ox = half(((9.0 - (x1 - x0 + 1.0)) / 2.0 - x0) * l.pitch);
    let oy = half(((9.0 - (y1 - y0 + 1.0)) / 2.0 - y0) * l.pitch);
    // the grid may be smaller than the box (square dots): it is centred in it
    let join = if settings.is("join", "dots") { "" } else { "lines" };
    matrix(canvas, &rows, 9, x + ox, y + oy, side, color, Dots { shape, join, hold: (Hold::Grid, Hold::Grid), live: None, alpha: 1.0 });
}

/// The figure of a point on the map (round 16): the system's 9 by 9 glyph at a pitch of its
/// own, each dot a disc, centred on (cx, cy). `pitch` 1.7 in a marker of 40, 2 when chosen.
pub fn figure(canvas: &mut Canvas, name: &str, cx: f32, cy: f32, pitch: f32, color: Color) {
    let Some(rows) = art::symbol(name) else { return };
    let columns = rows.iter().fold(0u16, |all, row| all | row);
    if columns == 0 {
        return;
    }
    let (x0, x1) = (columns.trailing_zeros() as f32, (15 - columns.leading_zeros()) as f32);
    let y0 = rows.iter().position(|&row| row != 0).unwrap() as f32;
    let y1 = rows.iter().rposition(|&row| row != 0).unwrap() as f32;
    let (left, top) = (cx - (x0 + x1 + 1.0) / 2.0 * pitch, cy - (y0 + y1 + 1.0) / 2.0 * pitch);
    for (row, mask) in rows.iter().enumerate() {
        for col in 0..9 {
            if mask >> col & 1 == 1 {
                canvas.circle((left + (col as f32 + 0.5) * pitch) * SCALE, (top + (row as f32 + 0.5) * pitch) * SCALE, pitch * art::DOT_ROUND / 2.0 * SCALE, color);
            }
        }
    }
}

/// Dot numerals (timers, counters): 7 rows, glyphs one column apart. They stay dots.
pub fn numerals(canvas: &mut Canvas, value: &str, mut x: f32, y: f32, height: f32, color: Color) {
    let shape = look().settings.get("dots");
    for ch in value.chars() {
        let Some((width, rows)) = art::numeral(ch) else {
            continue;
        };
        let l = layout(shape, height, width, 7);
        let (_, _, taken, _) = matrix(canvas, &widen(rows), width, x - (height - l.width) / 2.0, y, height, color, Dots { shape, join: "", hold: (Hold::Grid, Hold::Grid), live: None, alpha: 1.0 });
        x += taken / width as f32 * (width as f32 + 1.0);
    }
}

/// The width of a line of dot numerals `height` high.
pub fn numerals_width(value: &str, height: f32) -> f32 {
    let pitch = layout(look().settings.get("dots"), height, 5, 7).pitch;
    let cols: usize = value.chars().filter_map(art::numeral).map(|(w, _)| w + 1).sum();
    (cols.saturating_sub(1)) as f32 * pitch
}

/// The picture an application's name stands for now: Notes has five to choose from,
/// and `ladybird`/`bitchat` map to their Faceplate icons (`browser`/`messages`).
pub fn picture_name(name: &str) -> String {
    match name {
        "notes" => {
            let choice = look().settings.get("notesIcon");
            if choice != "page" { format!("notes-{choice}") } else { name.to_string() }
        }
        "ladybird" => "browser".to_string(),
        "bitchat" => "messages".to_string(),
        _ => name.to_string(),
    }
}

/// An application's picture in a box `side` square whose top left is (x, y), held where
/// `hold` says by what is lit in its rest frame. At 32 and under it is the 9 by 9 form, one
/// still picture; above, the film's frame `frame`. In the pixel theme it is cut in pixels.
#[allow(clippy::too_many_arguments)]
pub fn picture(canvas: &mut Canvas, name: &str, frame: usize, x: f32, y: f32, side: f32, hold: (Hold, Hold), color: Color, live: Option<&Live>) {
    let own = look().own_icon(name).copied();
    let name = picture_name(name);
    let settings = &look().settings;
    // (8 Dec) in a marker set the design's own drawings, where there is one for this picture
    // (Notes' picture is chosen among five; the marker sets draw one, `notes`)
    let marked = if marks::film(&name).is_some() { name.as_str() } else { name.split('-').next().unwrap_or(&name) };
    if marks::on(settings.get("iconTheme")) && marks::draw(canvas, marked, frame, x * SCALE, y * SCALE, side * SCALE, color) {
        return;
    }
    let pixel = settings.is("iconTheme", "pixel") && name != "build";
    let fine = pixel && settings.is("pixelGrid", "fine");
    let join = match settings.get("join") {
        "chosen" => art::join_chosen(&name),
        other => other,
    };
    let how = Dots { shape: if pixel { "pixel" } else { settings.get("dots") }, join: if pixel { "" } else { join }, hold, live: if pixel { None } else { live }, alpha: 1.0 };
    // (its box on whole device pixels, as an icon's; nothing done when it is outside the clip)
    let (x, y) = (snap(x), snap(y));
    if !beside_clip(canvas, x, y, side) {
        return;
    }
    // The optical move is worked out once, from the rest frame, so a film does not wander:
    // only measure it (nothing drawn, nothing allocated), then draw the frame asked for there.
    let mut at = |rows: &[u32], rest: &[u32], cols: usize| {
        let (rx, ry, _, _) = matrix_place(rest, cols, x, y, side, how);
        let l = layout(how.shape, side, cols, rows.len());
        matrix(canvas, rows, cols, rx - (side - l.width) / 2.0, ry - (side - l.height) / 2.0, side, color, Dots { hold: (Hold::Grid, Hold::Grid), ..how });
    };
    // a picture the owner has drawn (the Icons application) is shown everywhere: at nine dots
    // it is the same picture read at every 16/9th place, above that its film
    if let Some(own) = own {
        if side <= size::ICON_LG {
            let rows = own_small(&own);
            at(&rows, &rows, 9);
        } else {
            at(&widen(&own_frame(&own, frame)), &widen(&own), 16);
        }
        return;
    }
    if side <= size::ICON_LG {
        if let Some((_, frames)) = art::small_film(&name).filter(|_| frame > 0) {
            let (now, rest) = (widen(&frames[frame % frames.len()]), widen(&frames[0]));
            if fine {
                at(&fine_grid(&now, 9), &fine_grid(&rest, 9), 17);
            } else {
                at(&now, &rest, 9);
            }
            return;
        }
        if fine {
            if let Some(rows) = art::pixel_small(&name) {
                at(rows, rows, 17);
                return;
            }
        }
        if let Some(rows) = art::small(&name) {
            let rows = widen(rows);
            at(&rows, &rows, 9);
            return;
        }
    }
    if fine {
        if let Some(frames) = art::pixel_film(&name) {
            at(&frames[frame % frames.len()], &frames[0], 31);
            return;
        }
    }
    if let Some((_, frames)) = art::film(&name) {
        at(&widen(&frames[frame % frames.len()]), &widen(&frames[0]), 16);
    }
}

/// The steps of the film the system makes for a picture of the owner's, and its pace.
pub const OWN_STEPS: usize = 9;
pub const OWN_FPS: f64 = 16.0;

/// A frame of that film: the dots gather from the middle outward in nine steps, and it rests
/// complete (frame 0). (`registerDotIcon` in the reference's src/components/dots.js.)
pub fn own_frame(rows: &[u16; 16], frame: usize) -> [u16; 16] {
    let frame = frame % (OWN_STEPS + 1);
    if frame == 0 {
        return *rows;
    }
    let mut lit: Vec<(usize, usize, f32)> = Vec::new();
    for (y, row) in rows.iter().enumerate() {
        for x in 0..16 {
            if row >> x & 1 == 1 {
                lit.push((x, y, (x as f32 - 7.5).hypot(y as f32 - 7.5)));
            }
        }
    }
    lit.sort_by(|a, b| a.2.total_cmp(&b.2));
    let count = (lit.len() * frame).div_ceil(OWN_STEPS);
    let mut out = [0u16; 16];
    for (x, y, _) in lit.into_iter().take(count) {
        out[y] |= 1 << x;
    }
    out
}

/// The same picture at nine dots: read at every 16/9th place.
pub fn own_small(rows: &[u16; 16]) -> [u32; 9] {
    let at = |i: usize| ((((i as f32 + 0.5) * 16.0) / 9.0 - 0.5 + 0.5).floor() as usize).min(15);
    let mut out = [0u32; 9];
    for (j, row) in out.iter_mut().enumerate() {
        for i in 0..9 {
            if rows[at(j)] >> at(i) & 1 == 1 {
                *row |= 1 << i;
            }
        }
    }
    out
}

/// An application's picture with its grid at (x, y), not moved: for boxes that centre it.
pub fn application_picture(canvas: &mut Canvas, name: &str, frame: usize, x: f32, y: f32, side: f32, color: Color) {
    picture(canvas, name, frame, x, y, side, (Hold::Grid, Hold::Grid), color, None)
}

/// Which frame of a film shows `elapsed_ms` after it began. Played once it slows into its
/// rest pose and, on Home, waits `rest_ms` before playing again (3 s; 0 = once only).
/// While its application is doing something it loops frames 1 … n − 1 at a constant rate.
pub fn film_frame_with(name: &str, elapsed_ms: f64, running: bool, rest_ms: f64) -> usize {
    let own = look().own_icon(name).is_some();
    let name = picture_name(name);
    // (8 Dec) a marker picture draws itself once (interactions.artIcons.drawOnce), then either plays its
    // film for as long as it is shown (the flag, the record, the voice …) or rests and, now and then,
    // boils (9 Dec: as dots.js plays it, marks::at)
    if let Some(at) = mark_at(&name, own, elapsed_ms, running, rest_ms) {
        return at.0;
    }
    let (fps, count) = if own {
        (OWN_FPS, OWN_STEPS + 1)
    } else {
        let Some((fps, frames)) = art::film(&name) else {
            return 0;
        };
        (fps, frames.len())
    };
    // with reduced motion a picture stays on its rest pose
    if count < 2 || elapsed_ms < 0.0 || look().settings.is("reduce", "on") {
        return 0;
    }
    let interval = 1000.0 / fps;
    // Two films never stop: the browser's globe and the picture of Notes (TURNING in os/shell.js).
    if running || (!own && (name.starts_with("notes") || name == "browser")) {
        return 1 + (elapsed_ms / interval) as usize % (count - 1);
    }
    let duration = |i: usize| interval * (1.0 + 2.2 * (i as f64 / count as f64).powi(3));
    let once = (1..count).map(duration).sum::<f64>();
    let mut t = if rest_ms > 0.0 { elapsed_ms % (once + rest_ms) } else { elapsed_ms };
    for i in 1..count {
        t -= duration(i);
        if t < 0.0 {
            return i;
        }
    }
    0
}

/// A marker picture's frame `elapsed_ms` in and how long until the next (marks::at), for a picture
/// the marker set draws; None for any other (and for an owner's own picture).
fn mark_at(name: &str, own: bool, elapsed_ms: f64, running: bool, rest_ms: f64) -> Option<(usize, Option<f64>)> {
    if own || !marks::on(look().settings.get("iconTheme")) {
        return None;
    }
    let base = name.split('-').next().unwrap_or(name);
    let (key, (fps, count, from, turns)) = marks::film(name).map(|f| (name, f)).or_else(|| marks::film(base).map(|f| (base, f)))?;
    if count < 2 || look().settings.is("reduce", "on") {
        return Some((0, None));
    }
    Some(marks::at(key, fps, count, from, turns || running, elapsed_ms, rest_ms > 0.0))
}

/// For a picture the marker set draws: how long (ms) until it shows another frame than it does
/// `elapsed_ms` in (None: it holds still from here); the outer None for any other picture.
pub fn mark_next(name: &str, elapsed_ms: f64, running: bool, rest_ms: f64) -> Option<Option<f64>> {
    let own = look().own_icon(name).is_some();
    mark_at(&picture_name(name), own, elapsed_ms, running, rest_ms).map(|(_, next)| next)
}

/// Home's rest between plays (`rest="3"` on its tiles with motion always; 0: they play once).
pub fn home_rest_ms() -> f64 {
    if look().settings.is("motion", "always") { 3000.0 } else { 0.0 }
}

pub fn film_frame(name: &str, elapsed_ms: f64, running: bool) -> usize {
    film_frame_with(name, elapsed_ms, running, home_rest_ms())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_of_the_owners_gathers_from_the_middle_and_reads_small_at_nine_dots() {
        // a frame round the board and a block in its middle
        let mut rows = [0u16; 16];
        rows[0] = 0xffff;
        rows[15] = 0xffff;
        for row in rows.iter_mut() {
            *row |= 0x8001;
        }
        rows[7] |= 0x0180;
        rows[8] |= 0x0180;
        let all: u32 = rows.iter().map(|r| r.count_ones()).sum();
        // it rests complete; the first step holds the dots nearest the middle
        assert_eq!(own_frame(&rows, 0), rows);
        let first = own_frame(&rows, 1);
        assert_eq!(first.iter().map(|r| r.count_ones()).sum::<u32>(), all.div_ceil(9));
        assert_eq!((first[7] & 0x0180, first[8] & 0x0180), (0x0180, 0x0180));
        assert_eq!(own_frame(&rows, 9), rows);
        let mut seen = 0;
        for step in 1..=9 {
            let now = own_frame(&rows, step).iter().map(|r| r.count_ones()).sum::<u32>();
            assert!(now >= seen);
            seen = now;
        }
        // at nine dots: places 0, 2, 4, 6, 8, 9, 11, 13, 15 of the sixteen
        let small = own_small(&rows);
        assert_eq!(small[0], 0x1ff);
        assert_eq!(small[8], 0x1ff);
        assert_eq!(small[4] & 0x10, 0x10, "the middle block is read at place 8");
        assert_eq!(small[1], 0x101);
    }

    #[test]
    fn square_dots_follow_the_examples_of_the_handoff() {
        // pitch 3 → 2, pitch 4 → 2.5, pitch 6 → 4 (HANDOFF 4.4). At pitch 2 the handoff's prose
        // says 1.5; the reference's own rule (dotLayout: never more than pitch − 1) gives 1,
        // and the reference pictures are drawn by that rule.
        for (side, rows, pitch, dot) in [(32.0, 16, 2.0, 1.0), (48.0, 16, 3.0, 2.0), (64.0, 16, 4.0, 2.5), (96.0, 16, 6.0, 4.0)] {
            let l = layout("square", side, 16, rows);
            assert_eq!((l.pitch, l.size), (pitch, dot));
        }
        let round = layout("round", 48.0, 16, 16);
        assert!((round.size - 2.16).abs() < 1e-4 && (round.inset - 0.42).abs() < 1e-4);
    }

    #[test]
    fn runs_melt_into_lines_the_longest_first() {
        // ####
        // #...
        let rows = [0b1111u32, 0b0001];
        let lit = |x: i32, y: i32| rows[y as usize] >> x & 1 == 1;
        let (state, reach) = join_runs(&lit, 4, 2, "lines");
        assert_eq!(state, vec![1, 2, 2, 2, 1, 0, 0, 0]);
        assert_eq!(reach[0], (3, 0));
        // strokes take only runs of four or more; slats only columns
        let (state, _) = join_runs(&lit, 4, 2, "slats");
        assert_eq!(state, vec![1, 1, 1, 1, 2, 0, 0, 0]);
    }

    /// perf-12: the runs joined in buffers kept from one picture to the next (no allocation,
    /// a counting sort) are those of the reference's `joinRuns` as first written here, for
    /// every mode, on many grids.
    #[test]
    fn joined_runs_are_the_reference_s_on_many_grids() {
        fn reference(lit: &dyn Fn(i32, i32) -> bool, w: usize, h: usize, mode: &str) -> (Vec<u8>, Vec<(i32, i32)>) {
            let (wi, hi) = (w as i32, h as i32);
            let on = |x: i32, y: i32| x >= 0 && y >= 0 && x < wi && y < hi && lit(x, y);
            let (mut state, mut reach, mut runs) = (vec![0u8; w * h], vec![(0, 0); w * h], Vec::new());
            let (across, down, least) = (mode != "slats", mode != "slots", if mode == "strokes" { 4 } else { 2 });
            for y in 0..hi {
                for x in 0..wi {
                    if !on(x, y) {
                        continue;
                    }
                    state[(y * wi + x) as usize] = 1;
                    if across && !on(x - 1, y) {
                        let mut n = 1;
                        while on(x + n, y) {
                            n += 1;
                        }
                        if n >= least {
                            runs.push((n, x, y, 1, 0));
                        }
                    }
                    if down && !on(x, y - 1) {
                        let mut n = 1;
                        while on(x, y + n) {
                            n += 1;
                        }
                        if n >= least {
                            runs.push((n, x, y, 0, 1));
                        }
                    }
                }
            }
            runs.sort_by(|a: &(i32, i32, i32, i32, i32), b| b.0.cmp(&a.0));
            let mut taken = vec![false; w * h];
            for (n, x, y, dx, dy) in runs {
                let mut s = -1;
                for i in 0..=n {
                    let open = i < n && !taken[((y + dy * i) * wi + x + dx * i) as usize];
                    if open && s < 0 {
                        s = i;
                    }
                    if !open && s >= 0 {
                        if i - s >= least {
                            for k in s..i {
                                let at = ((y + dy * k) * wi + x + dx * k) as usize;
                                taken[at] = true;
                                if k > s {
                                    state[at] = 2;
                                }
                            }
                            reach[((y + dy * s) * wi + x + dx * s) as usize] = (dx * (i - s - 1), dy * (i - s - 1));
                        }
                        s = -1;
                    }
                }
            }
            (state, reach)
        }
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        for round in 0..300 {
            let (w, h) = if round % 3 == 0 { (9, 9) } else if round % 3 == 1 { (16, 16) } else { (31, 31) };
            let rows: Vec<u32> = (0..h)
                .map(|_| {
                    seed ^= seed << 13;
                    seed ^= seed >> 7;
                    seed ^= seed << 17;
                    let dense = (seed >> 32) as u32 | (seed as u32);
                    dense & ((1u64 << w) - 1) as u32
                })
                .collect();
            let lit = |x: i32, y: i32| rows[y as usize] >> x & 1 == 1;
            for mode in ["lines", "slats", "slots", "strokes"] {
                assert_eq!(join_runs(&lit, w, h, mode), reference(&lit, w, h, mode), "{mode} {round}");
            }
        }
    }

    #[test]
    fn a_line_of_dots_is_a_line_of_pixels_on_the_fine_grid() {
        assert_eq!(fine_grid(&[0b111], 3), vec![0b11111]);
        // a diagonal stays a diagonal
        assert_eq!(fine_grid(&[0b01, 0b10], 2), vec![0b001, 0b010, 0b100]);
    }

    #[test]
    fn a_film_played_once_comes_to_rest_and_plays_again_after_three_seconds() {
        let _look = look::hold_look();
        look::wear(look::Settings::default());
        assert_eq!(film_frame_with("music", 0.0, false, 3000.0), 1);
        assert_eq!(film_frame_with("music", 1.0e5, false, 0.0), 0);
        assert!(film_frame_with("music", 500.0, true, 0.0) >= 1);
    }

    /// diag-look (MISSED) and perf-2: a list scrolled by a snapped offset, its text shifted with
    /// it (`Canvas::shifted`), moves text, boxes and dot pictures together by whole device
    /// pixels: the distance from a plate's top to its label's ink never changes, and a picture
    /// is the raster it is at rest, moved. Unshifted, the label stepped 41/42/43 against it.
    #[test]
    fn text_boxes_and_dots_move_together_by_whole_device_pixels() {
        let _look = look::hold_look();
        look::wear(look::settings_from(&[]));
        let f = Typography::load();
        let style = t().heading;
        let first_ink = |cv: &Canvas, x0: i32, x1: i32| (0..cv.h as i32).find(|&y| (x0..x1).any(|x| cv.get(x, y) & 0xff < 0x80));
        let draw = |scroll: f32, shifted: bool| {
            let mut cv = Canvas::new(800, 600);
            cv.fill(cv.bounds(), 0xffff_ffff);
            let off = if shifted { snap(scroll) } else { scroll };
            let y = 100.0 - off;
            let plate = bounds(10.0, y, 150.0, 66.0);
            cv.fill(plate, 0xffdd_dddd);
            let dy = if shifted { -px(off) } else { 0 };
            cv.shifted(dy, |cv| {
                f.label(cv, style, "Recording 12", 30.0, y + 16.0, 0xff00_0000);
                icon(cv, "trash", 250.0, y + 20.25, 20.0, 0xff00_0000);
            });
            (cv, plate.y0)
        };
        let mut distances = Vec::new();
        let mut unshifted = Vec::new();
        let (rest, top0) = draw(0.0, true);
        let rest_icon = first_ink(&rest, 480, 560).unwrap();
        for q in 0..9 {
            let scroll = q as f32 * 0.25;
            let (cv, top) = draw(scroll, true);
            distances.push(first_ink(&cv, 60, 180).unwrap() - top);
            // the picture: the rest raster moved by the plate's own whole-pixel move
            let moved = top - top0;
            assert_eq!(first_ink(&cv, 480, 560).unwrap() - rest_icon, moved, "the icon moves with its box at {scroll}");
            for yy in 0..600 {
                let from = yy - moved;
                if (0..600).contains(&from) {
                    for xx in 480..560 {
                        // (the same raster, moved; a float's last bit may change one level of
                        // an edge's anti-aliasing)
                        let (a, b) = (cv.get(xx, yy), rest.get(xx, from));
                        let near = (0..3).all(|c| (((a >> (8 * c)) & 0xff) as i32 - ((b >> (8 * c)) & 0xff) as i32).abs() <= 1);
                        assert!(near, "icon raster at {scroll}: {xx},{yy}: {a:x} {b:x}");
                    }
                }
            }
            let (cv, top) = draw(scroll, false);
            unshifted.push(first_ink(&cv, 60, 180).unwrap() - top);
        }
        assert!(distances.windows(2).all(|w| w[0] == w[1]), "{distances:?}");
        assert!(unshifted.windows(2).any(|w| w[0] != w[1]), "the old rule stepped: {unshifted:?}");
        // with no shift the rule is the one the reference scenes were measured with
        let mut a = Canvas::new(300, 100);
        let mut b = Canvas::new(300, 100);
        f.label(&mut a, style, "Recording", 10.0, 20.5, 0xffff_ffff);
        b.shifted(0, |b| f.label(b, style, "Recording", 10.0, 20.5, 0xffff_ffff));
        assert!(a.px[..] == b.px[..]);
    }

    #[test]
    fn a_sound_runs_outward_through_a_picture() {
        let mut live = Live::default();
        for _ in 0..3 {
            live.push(1.0, 0.033);
        }
        assert!(live.swell(0.0) > live.swell(1.0));
        live.stop();
        assert!(!live.active());
    }

    #[test]
    fn write_agent_send_writes_trimmed_atomically_and_rejects_empty() {
        let path = std::env::temp_dir().join(format!(".faceplate-send-test-{}", std::process::id()));
        let path_s = path.to_string_lossy().into_owned();
        let _ = std::fs::remove_file(&path);
        assert!(write_agent_send_to(&path_s, "   \n\t ").is_err());
        assert!(!path.exists());
        write_agent_send_to(&path_s, "  Build a compass mission \n").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "Build a compass mission");
        assert!(!std::path::Path::new(&format!("{path_s}.{}", std::process::id())).exists());
        let _ = std::fs::remove_file(&path);
    }
}
