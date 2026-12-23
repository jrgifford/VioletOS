//! Icons (os/apps/pixels.js, Faceplate round 23): the owner makes the picture of an
//! application on the sixteen by sixteen dots every picture is made of, by words or by hand.
//!
//! The first screen: the title, 8 under it the words (a field, "Describe a picture", and the
//! agent's orange key, the pair that search on Home is; with words the key sends them, the
//! arrow up, with none it summons the agent, the microphone), 16 under them the label
//! "Applications" (the list's own label: caption, the ground's second ink, 12 in, 8 over its
//! group) and the applications, each with the picture it has now. At the foot the key
//! "Create your own icon" (key height, the accent, plus): an empty board.
//!
//! One builder for every way in: the back key and the name (an application's, or "New
//! icon", and for an application the key System), the same field and key ("Describe it,
//! the agent draws"), the board as wide as the screen allows, 4 under it Undo, Mirror and
//! Clear (a control high, a third each, an icon and a word; Mirror strong while it is on),
//! and at the foot the black key "Use for …". Nothing on it moves or shrinks when the
//! keyboard comes: the keyboard lies over the key at the foot, whose black key says send.
//! Words sent: the key turns, then the picture arrives ring by ring from the middle of the
//! board, 46 ms a ring; it is one step for Undo and can be drawn over at once. Come from an
//! application, "Use for Notes" gives it the picture; come from a new picture, "Use for an
//! application" asks which in a sheet of the applications three to a row.
//!
//! The hand draws with one finger and no tools (the first place touched decides: on an empty
//! one the finger draws, on a lit one it erases, and every place it passes follows). Mirror
//! draws the opposite place in the row too; Undo takes one step back (up to sixty), Clear
//! puts every dot out; "System" puts the system's own picture on the board.
//!
//! Not here: the reference's ticks (a place, a ring) and its success and commit (touch
//! signals are another piece of work). On the handset the words go to the agent (its
//! composer, "Draw an icon: …"), which opens: the design's agent that comes to the edge and
//! thinks while this screen stays (`os.agent.work`) has no call an application can make, and
//! the sixteen rows the design has come back have no way back yet (no message of the agent's
//! protocol carries a picture), so the board waits for the hand. The Mac build draws the
//! reference's own stand-in (`conjure`), as its scenes do.
#[allow(dead_code)]
#[path = "../../home/src/games.rs"]
mod games;
use std::fs;
use std::time::{Duration, Instant};
use violet::{
    device,
    faceplate::{
        self as fp, art, look,
        parts::{self, Tone, FULL, H, TOP, W},
        spring::{project, rubberband, Glide, Motion, Tracker},
        tokens::{gesture, layout, size, space, spring},
        Typography,
    },
    keyboard::{self, Key, Keyboard},
    Canvas, Color, Fonts, Rect, Screen,
};

/// Places to a side of the board.
const N: usize = 16;
/// How many steps Undo keeps.
const UNDO: usize = 60;
/// The builder: its words under the bar, the board under them (a seam apart), 8 inside it.
const ASK_Y: f32 = TOP + size::CONTROL_MD;
const BOARD_Y: f32 = ASK_Y + size::CONTROL_MD + layout::SEAM;
const BOARD_PAD: f32 = space::S8;
/// A lit dot is 64 % of its place; an empty place a point of 30 % of that, at 0.16.
const DOT: f32 = 0.64;
const POINT: f32 = 0.3;
const FAINT: f32 = 0.16;
/// The agent's hand: it thinks 1.1 s (os/apps/pixels.js, round 23), then lays the picture
/// ring by ring.
const THINK_MS: u128 = 1100;
const RING_MS: u128 = 46;
const RINGS: usize = 8;
/// The which sheet: a cell three to a row, 82 high.
const CELL_H: f32 = 82.0;
/// After a cell is touched the sheet goes, then the picture is given.
const GIVE_AFTER: Duration = Duration::from_millis(240);
/// The longest words a field takes (the Store's).
const WORDS: usize = 256;
/// The spinner turns once in 800 ms; its ring at a fifth of the ink, the arc a quarter.
const SPIN_MS: f32 = 800.0;
const SPIN_TRACK: f32 = 0.2;
const SPIN_ARC: f32 = 14.1 / (14.1 + 42.4);

const fn parts_safe() -> f32 {
    fp::tokens::device::HANDSET.safe_bottom
}

/// Where the first screen's words stand: the head of a screen (round 23), the title and 8
/// under it what follows it in the head.
fn front_y() -> f32 {
    parts::head_follows(false)
}

/// The key at the foot of a screen with the keyboard `up` (0 to 1): its top and its height.
/// At rest a key's height over the safe foot; on the first screen it rides on the keyboard a
/// control high (the system's rule for the large key of a deck).
fn deck(up: f32) -> (f32, f32) {
    let h = keyboard::key_height(look().key, up);
    (H - keyboard::HEIGHT * up - keyboard::foot(up) - h, h)
}

/// The first screen's window: from 16 under the words to a seam over the key at the foot.
fn window(up: f32) -> (f32, f32) {
    (parts::head_foot(false, size::CONTROL_MD), deck(up).0 - layout::SEAM)
}

const ROW: f32 = size::CONTROL_LG;

/// The builder's measures: the board's side and left, the row of Undo, Mirror and Clear, the
/// Use key's top and height. They do not depend on the keyboard: nothing on this screen moves
/// or shrinks when it comes (round 23); it lies over the Use key.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Builder {
    side: f32,
    left: f32,
    key_row: f32,
    use_y: f32,
    use_h: f32,
}

impl Builder {
    fn at() -> Self {
        let (use_y, use_h) = deck(0.0);
        // the board as wide as the screen allows, the keys a seam under it
        let side = FULL;
        Builder { side, left: layout::MARGIN, key_row: BOARD_Y + side + layout::SEAM, use_y, use_h }
    }
    fn place(&self) -> f32 {
        (self.side - 2.0 * BOARD_PAD) / N as f32
    }
    /// The place under a point of the screen (logical pixels), if it is on the board.
    fn place_at(&self, x: f32, y: f32) -> Option<usize> {
        let (left, top, inner) = (self.left + BOARD_PAD, BOARD_Y + BOARD_PAD, self.side - 2.0 * BOARD_PAD);
        let (cx, cy) = (((x - left) / inner * N as f32).floor(), ((y - top) / inner * N as f32).floor());
        (cx >= 0.0 && cy >= 0.0 && cx < N as f32 && cy < N as f32).then(|| cy as usize * N + cx as usize)
    }
    fn deck_key(&self, i: usize) -> (f32, f32, f32, f32) {
        let w = (FULL - 2.0 * layout::SEAM) / 3.0;
        (layout::MARGIN + i as f32 * (w + layout::SEAM), self.key_row, w, size::CONTROL_MD)
    }
}

/// The reference's stand-in for the agent's hand (`conjure` in os/apps/pixels.js): a picture
/// the system has where the words name one, else a figure grown from the words, the left half
/// mirrored, the same for the same words.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn conjure(words: &str) -> Grid {
    const KNOWN: [(&str, &[&str]); 19] = [
        ("music", &["music", "song", "tape", "sound", "radio"]),
        ("recorder", &["record", "voice", "memo", "microphone"]),
        ("camera", &["camera", "photo", "lens"]),
        ("weather", &["weather", "sun", "rain", "cloud", "sky"]),
        ("messages", &["message", "chat", "mail", "letter"]),
        ("calendar", &["calendar", "date", "week", "plan"]),
        ("browser", &["browser", "web", "internet"]),
        ("clock", &["clock", "time", "alarm", "watch"]),
        ("globe", &["globe", "world", "earth", "travel"]),
        ("files", &["file", "folder", "document", "paper"]),
        ("maps", &["map", "place", "route"]),
        ("compass", &["compass", "north", "direction"]),
        ("health", &["health", "heart", "pulse"]),
        ("chess", &["chess", "game"]),
        ("notes", &["note", "write", "pen"]),
        ("store", &["store", "shop"]),
        ("calculator", &["calculator", "sum", "number"]),
        ("settings", &["setting", "gear", "tool"]),
        ("trail", &["trail", "walk", "hike", "path"]),
    ];
    let w = words.to_lowercase();
    for (name, keys) in KNOWN {
        if let Some((_, frames)) = art::film(name).filter(|_| keys.iter().any(|k| w.contains(k))) {
            return Grid::of(&frames[0]);
        }
    }
    let mut h: u32 = 2_166_136_261;
    for c in w.chars() {
        let mut unit = [0u16; 2];
        let first = c.encode_utf16(&mut unit)[0];
        h = (h ^ u32::from(first)).wrapping_mul(16_777_619);
    }
    let mut rnd = || {
        h ^= h << 13;
        h ^= h >> 17;
        h ^= h << 5;
        h as f64 / 4_294_967_296.0
    };
    let mut half = [0u8; 8 * N];
    for y in 2..14 {
        for x in 2..8 {
            half[y * 8 + x] = u8::from(rnd() < 0.52);
        }
    }
    let at = |g: &[u8; 8 * N], x: i32, y: i32| if y < 0 || y >= N as i32 || x < 0 { 0 } else { g[y as usize * 8 + (x as usize).min(7)] };
    for _ in 0..2 {
        let mut next = half;
        for y in 1..15i32 {
            for x in 1..8i32 {
                let mut n = 0;
                for dy in -1..=1 {
                    for dx in -1..=1 {
                        n += at(&half, x + dx, y + dy);
                    }
                }
                next[y as usize * 8 + x as usize] = u8::from(n >= 5);
            }
        }
        half = next;
    }
    let mut g = [false; N * N];
    for y in 0..N {
        for x in 0..8 {
            if half[y * 8 + x] == 1 {
                g[y * N + x] = true;
                g[y * N + (N - 1 - x)] = true;
            }
        }
    }
    if g.iter().filter(|on| **on).count() < 24 {
        for i in 4..12 {
            g[4 * N + i] = true;
            g[11 * N + i] = true;
            g[i * N + 4] = true;
            g[i * N + 11] = true;
        }
    }
    Grid(g)
}

/// The ring of the board a place is in: 0 the middle four, 7 the edge.
fn ring(i: usize) -> usize {
    let (x, y) = ((i % N) as f32, (i / N) as f32);
    (x - 7.5).abs().max((y - 7.5).abs()) as usize
}

/// One application on Home: its id, its name, and the name of its picture.
#[derive(Clone, Debug, PartialEq)]
struct App {
    id: String,
    name: String,
}

impl App {
    /// The name its picture is drawn by (Home's own aliases).
    fn picture(&self) -> &str {
        match self.id.as_str() {
            "locomo" => "music",
            "ladybird" => "browser",
            "violet-repos" => "store",
            id => id,
        }
    }
}

/// The applications on Home, in Home's order (`/apps/.home`, "name<TAB>title" lines). A game
/// is among them only if its owner put it on Home (round 25: games live in the Arcade).
fn applications(catalog: &str) -> Vec<App> {
    applications_with(catalog, &games::read())
}

fn applications_with(catalog: &str, games_on_home: &[String]) -> Vec<App> {
    let mut found: Vec<App> = Vec::new();
    for line in catalog.lines() {
        let Some((id, name)) = line.split_once('\t') else { continue };
        let (id, name) = (id.trim(), name.trim());
        if id.is_empty() || id == "home" || id == "bitchat" || id == "agent" || found.iter().any(|a| a.id == id)
            || (games::is_game(id) && !games_on_home.iter().any(|g| g == id)) {
            continue;
        }
        found.push(App { id: id.into(), name: name.into() });
    }
    if found.iter().any(|a| a.id == "locomo") {
        found.retain(|a| a.id != "music");
    }
    let mut out = Vec::with_capacity(found.len());
    for id in ["locomo", "music", "recorder", "calculator", "compass", "notes", "maps", "arcade", "chess", "meld", "health", "pixels", "community", "violet-repos", "store", "settings", "ladybird"] {
        if let Some(at) = found.iter().position(|a| a.id == id) {
            out.push(found.remove(at));
        }
    }
    out.extend(found);
    out
}

/// The system's own picture of an application: its film's resting frame.
fn system_picture(app: &App) -> [u16; 16] {
    art::film(&fp::picture_name(app.picture())).map_or([0; 16], |(_, frames)| frames[0])
}

/// The board: which places are lit.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Grid([bool; N * N]);

impl Grid {
    fn of(rows: &[u16; 16]) -> Self {
        let mut g = [false; N * N];
        for (y, row) in rows.iter().enumerate() {
            for x in 0..N {
                g[y * N + x] = row >> x & 1 == 1;
            }
        }
        Grid(g)
    }
    fn rows(&self) -> [u16; 16] {
        let mut rows = [0u16; 16];
        for (i, on) in self.0.iter().enumerate() {
            if *on {
                rows[i / N] |= 1 << (i % N);
            }
        }
        rows
    }
    fn any(&self) -> bool {
        self.0.iter().any(|on| *on)
    }
}

/// The place opposite in the same row.
fn twin(i: usize) -> usize {
    let x = i % N;
    i - x + (N - 1 - x)
}


/// The agent's picture on its way: what it will be, when the words went, how many rings are
/// laid.
struct Arrival {
    next: Grid,
    sent: Instant,
    rings: usize,
}

/// The builder of one picture: an application's, or a new one.
struct Editor {
    app: Option<usize>,
    system: [u16; 16],
    grid: Grid,
    /// How far each place is lit, 0.3 (a point) to 1 (a dot), on the spring `snap`.
    shown: Vec<Motion>,
    history: Vec<Grid>,
    mirror: bool,
    /// The stroke in hand: whether it draws, the last place it changed, the last point.
    stroke: Option<(bool, Option<usize>, (f32, f32))>,
    /// The words for the agent, in the builder's own field.
    words: String,
    arriving: Option<Arrival>,
}

impl Editor {
    fn new(app: Option<(usize, &App)>) -> Self {
        let (system, start) = match app {
            Some((_, a)) => {
                let system = system_picture(a);
                (system, look().own_icon(&a.id).copied().unwrap_or(system))
            }
            None => ([0; 16], [0; 16]),
        };
        let grid = Grid::of(&start);
        let shown = grid.0.iter().map(|on| Motion::at(if *on { 1.0 } else { POINT })).collect();
        Self { app: app.map(|(i, _)| i), system, grid, shown, history: Vec::new(), mirror: false, stroke: None, words: String::new(), arriving: None }
    }

    fn keep(&mut self) {
        self.history.push(self.grid);
        if self.history.len() > UNDO {
            self.history.remove(0);
        }
    }

    /// Show the board as it is, every place springing to where it belongs.
    fn settle(&mut self) {
        for (i, on) in self.grid.0.iter().enumerate() {
            self.shown[i].aim(if *on { 1.0 } else { POINT });
        }
    }

    /// The agent thinks: its key turns and the board takes no stroke.
    fn loading(&self) -> bool {
        self.arriving.as_ref().is_some_and(|a| a.sent.elapsed().as_millis() < THINK_MS)
    }

    /// The agent's picture is on its way: from now it arrives ring by ring (one step for
    /// Undo). Words sent again start it again; what has come stays.
    fn ask(&mut self, next: Grid) {
        self.arriving = None;
        self.keep();
        self.arriving = Some(Arrival { next, sent: Instant::now(), rings: 0 });
    }

    /// The finger reached place `i`: it, and its twin with Mirror on, follow the stroke.
    fn put(&mut self, i: usize) -> bool {
        let Some((draw, last, at)) = self.stroke else { return false };
        if last == Some(i) {
            return false;
        }
        self.stroke = Some((draw, Some(i), at));
        let mut changed = false;
        for j in if self.mirror { vec![i, twin(i)] } else { vec![i] } {
            if self.grid.0[j] != draw {
                self.grid.0[j] = draw;
                self.shown[j].aim(if draw { 1.0 } else { POINT });
                changed = true;
            }
        }
        changed
    }

    fn begin(&mut self, at: &Builder, x: f32, y: f32) -> bool {
        // while the agent's picture arrives the board is its
        if self.arriving.is_some() {
            return false;
        }
        let Some(i) = at.place_at(x, y) else { return false };
        self.keep();
        self.stroke = Some((!self.grid.0[i], None, (x, y)));
        // a dot drawn is felt (pixels.js `put`)
        if self.put(i) {
            fp::feel::haptic("tick");
        }
        true
    }

    /// The finger moved: every place between the last point and this one (in steps of 6, so a
    /// quick finger leaves no gaps).
    fn follow(&mut self, at: &Builder, x: f32, y: f32) -> bool {
        let Some((_, _, (x0, y0))) = self.stroke else { return false };
        let steps = ((x - x0).hypot(y - y0) / 6.0).ceil().max(1.0) as usize;
        let mut changed = false;
        for s in 1..=steps {
            let k = s as f32 / steps as f32;
            if let Some(i) = at.place_at(x0 + (x - x0) * k, y0 + (y - y0) * k) {
                changed |= self.put(i);
            }
        }
        if let Some(stroke) = self.stroke.as_mut() {
            stroke.2 = (x, y);
        }
        // one tick for the dots of this step (the reference's one a dot is held to the gap)
        if changed {
            fp::feel::haptic("tick");
        }
        changed
    }

    fn end(&mut self) {
        if self.stroke.take().is_some() {
            // a stroke that changed nothing is no step for Undo
            if self.history.last() == Some(&self.grid) {
                self.history.pop();
            }
        }
    }

    fn undo(&mut self) {
        if let Some(g) = self.history.pop() {
            fp::feel::haptic("tick");
            self.grid = g;
            self.settle();
        }
    }

    fn clear(&mut self) {
        if self.grid.any() {
            fp::feel::haptic("commit");
            self.keep();
            self.grid = Grid([false; N * N]);
            self.settle();
        }
    }

    fn system(&mut self) {
        fp::feel::haptic("tick");
        self.keep();
        self.grid = Grid::of(&self.system);
        self.settle();
    }

    fn moving(&self) -> bool {
        self.arriving.is_some() || self.shown.iter().any(|m| m.moving())
    }

    fn advance(&mut self, now: Instant) {
        let still = look().is("reduce", "on");
        if let Some(a) = self.arriving.as_mut() {
            let ms = now.saturating_duration_since(a.sent).as_millis();
            let due = if still { RINGS } else if ms < THINK_MS { 0 } else { RINGS.min(1 + ((ms - THINK_MS) / RING_MS) as usize) };
            for r in a.rings..due {
                for i in 0..N * N {
                    if ring(i) == r && self.grid.0[i] != a.next.0[i] {
                        self.grid.0[i] = a.next.0[i];
                        self.shown[i].aim(if a.next.0[i] { 1.0 } else { POINT });
                    }
                }
            }
            let came = due > a.rings;
            a.rings = a.rings.max(due);
            if a.rings >= RINGS {
                self.arriving = None;
                // the agent's picture has arrived
                fp::feel::haptic("success");
            } else if came {
                // a ring of it
                fp::feel::haptic("tick");
            }
        }
        for m in self.shown.iter_mut() {
            if still {
                if m.moving() {
                    let t = m.target;
                    m.set(t);
                }
            } else {
                m.advance(now, &spring::SNAP, 0.002);
            }
        }
    }
}

/// What a key is felt as on touch-down (fp-button's press): Create (accent), the agent's key
/// (square, accent), Back (square), Use (strong) and Mirror while it is on (strong).
fn key_feel(hit: Hit, mirror: bool) -> Option<&'static str> {
    match hit {
        Hit::Create | Hit::Go | Hit::Back | Hit::Use => Some("press"),
        Hit::Mirror if mirror => Some("press"),
        _ => None,
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Hit {
    Row(usize),
    Create,
    Back,
    System,
    Undo,
    Mirror,
    Clear,
    Use,
    Notice,
    Field,
    FieldClear,
    Go,
    Cell(usize),
    Scrim,
}

/// Which field holds the caret: the first screen's or the builder's.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Field {
    Front,
    Builder,
}

/// What the system says once a picture is used.
struct Notice {
    heading: String,
    message: &'static str,
    /// It drops in from above on the glide and goes back up after its time.
    drop: parts::Dropping,
}

impl Notice {
    fn new(heading: String, message: &'static str, was: Option<Notice>) -> Self {
        Self { heading, message, drop: parts::Dropping::new(Duration::from_millis(2000), was.map(|n| n.drop), Instant::now()) }
    }
}

struct Icons {
    apps: Vec<App>,
    f: Typography,
    old: Fonts,
    /// The first screen's list (fp::scroll, as every list on the phone).
    scroll: fp::scroll::Scroller,
    /// The touch being handled was sampled at this time (`Event::t_us`).
    stamp: u64,
    editor: Option<Editor>,
    /// How far the builder is from its place, in logical px: 0 (in place) to W (gone to the
    /// right). It moves on the one glide of round 27; let go fast, at the finger's speed.
    slide: Glide,
    pressed: Option<Hit>,
    /// How far each key that was touched has gone down: on the spring `press`, down under the
    /// finger and back after it (fp-button, gesture.js `pressable`), not in one frame.
    presses: parts::Presses,
    /// A finger on the list, at the builder's left edge or on the sheet: where it began, the
    /// value then, and whether it drags.
    down: Option<(f32, f32, f32, bool, Instant)>,
    /// The finger that is down came down at the builder's left edge: it draws the builder back
    /// until it lifts, wherever it goes (past the middle too).
    pulling: bool,
    /// The finger's samples by the touch's own times (gesture.js Tracker), along the way it
    /// drags.
    trail: Tracker,
    /// The sheet or the builder was caught on its way by this touch: where it was going, and
    /// whether that was opening; let go without moving it, it goes on there.
    resume: Option<(f32, bool)>,
    notice: Option<Notice>,
    keyboard: Keyboard,
    /// The keyboard was asked up (it rises and falls by itself).
    kb_on: bool,
    /// The finger that is down came down on the keyboard.
    on_keys: bool,
    typing: Option<Field>,
    /// The first screen's words.
    front: String,
    /// The which sheet: asked for, still to be seen, how far below its rest (on the glide).
    sheet: Glide,
    sheet_open: bool,
    sheet_shown: bool,
    /// A cell was touched: the application it gives the picture to, when.
    giving: Option<(usize, Instant)>,
    /// While the builder slides in or out nothing on either screen changes: both are drawn
    /// once and only moved (drawing them anew every frame took 49 ms a frame on the phone).
    sliding: std::cell::RefCell<Option<(Canvas, Canvas)>>,
}

impl Icons {
    fn new() -> Self {
        let mut me = Self {
            apps: Vec::new(),
            f: Typography::load(),
            old: Fonts::load(),
            scroll: fp::scroll::Scroller::new(1.0, 0.0),
            stamp: 0,
            editor: None,
            slide: Glide::at(W),
            pressed: None,
            presses: parts::Presses::default(),
            down: None,
            pulling: false,
            trail: Tracker::default(),
            resume: None,
            notice: None,
            // the fields hand words to the agent: the keyboard's black key says send
            keyboard: Keyboard::with_action("send"),
            kb_on: false,
            on_keys: false,
            typing: None,
            front: String::new(),
            sheet: Glide::at(0.0),
            sheet_open: false,
            sheet_shown: false,
            giving: None,
            sliding: std::cell::RefCell::new(None),
        };
        me.read();
        me
    }

    fn read(&mut self) {
        self.apps = applications(&fs::read_to_string("/apps/.home").unwrap_or_default());
    }

    /// How far the keyboard is up, 0 to 1 (the layout follows it in the same frame).
    fn up(&self) -> f32 {
        if self.typing.is_some() || self.keyboard.moving() {
            self.keyboard.up()
        } else {
            0.0
        }
    }

    fn builder(&self) -> Builder {
        Builder::at()
    }

    // ------------------------------------------------------------ the first screen

    /// The list in the window: the label of the group, 8 under it the applications, and 24
    /// under them (`.px-list:last-child`).
    fn content(&self) -> f32 {
        let n = self.apps.len() as f32;
        parts::caption_style().line + layout::STACK_SM + n * ROW + (n - 1.0).max(0.0) * layout::SEAM + space::S24
    }

    fn reach(&self) -> f32 {
        let (top, foot) = window(self.up());
        (self.content() - (foot - top)).max(0.0)
    }

    /// The top of the label "Applications" and of an application's row, as they scroll.
    fn caption_y(&self) -> f32 {
        // (at the list's offset on whole device pixels, as it is drawn)
        window(self.up()).0 - fp::snap(self.scroll.offset())
    }
    fn row_y(&self, i: usize) -> f32 {
        self.caption_y() + parts::caption_style().line + layout::STACK_SM + i as f32 * (ROW + layout::SEAM)
    }

    /// The key at the foot, "Create your own icon".
    fn create_key(&self) -> (f32, f32, f32, f32) {
        let (y, h) = deck(self.up());
        (layout::MARGIN, y, FULL, h)
    }

    fn open(&mut self, app: Option<usize>, words: &str) {
        let a = app.and_then(|i| self.apps.get(i).map(|a| (i, a)));
        let mut e = Editor::new(a);
        e.words = words.to_string();
        self.editor = Some(e);
        // round 27: a page from the right comes on the one glide (tau 0.085 s), never past its place
        self.slide.set(W);
        self.slide.to(0.0, true, 0.0, Instant::now());
    }

    fn close(&mut self) {
        self.close_at(0.0);
    }

    /// Back to the list: the builder leaves to the right on the glide (tau 0.07 s), at `speed`
    /// (logical px a second) if a finger threw it, or the speed it already has.
    fn close_at(&mut self, speed: f32) {
        self.typing = None;
        if let Some(e) = self.editor.as_mut() {
            e.arriving = None;
        }
        self.slide.to(W, false, speed, Instant::now());
    }

    fn editing(&self) -> bool {
        self.editor.is_some() && self.slide.value < 0.5 * W
    }

    fn system_key(&self) -> (f32, f32, f32, f32) {
        let w = self.f.width(fp::t().caption, "System") + 2.0 * space::S12;
        (W - layout::MARGIN - w, parts::BACK.1, w, size::CONTROL_SM)
    }

    /// The field and the agent's key of the screen in view.
    fn ask_frames(&self) -> ((f32, f32, f32, f32), (f32, f32, f32, f32)) {
        let y = if self.editing() { ASK_Y } else { front_y() };
        let w = FULL - size::CONTROL_MD - layout::SEAM;
        ((layout::MARGIN, y, w, size::CONTROL_MD), (layout::MARGIN + w + layout::SEAM, y, size::CONTROL_MD, size::CONTROL_MD))
    }

    fn words(&self, field: Field) -> &str {
        match field {
            Field::Front => &self.front,
            Field::Builder => self.editor.as_ref().map_or("", |e| e.words.as_str()),
        }
    }

    // ------------------------------------------------------------ the which sheet

    fn sheet_rows(&self) -> usize {
        self.apps.len().div_ceil(3).max(1)
    }

    /// The cells' top at rest, and how far the sheet travels to be gone.
    fn sheet_grid(&self) -> (f32, f32) {
        let rows = self.sheet_rows() as f32;
        let grid = rows * CELL_H + (rows - 1.0) * layout::SEAM;
        let bottom = H - parts_safe().max(layout::MARGIN);
        let travel = grid + layout::SEAM_TIGHT + space::S4 + space::S4 + layout::MARGIN + space::S8;
        (bottom - grid, travel)
    }

    fn cell(&self, i: usize) -> (f32, f32, f32, f32) {
        let (top, _) = self.sheet_grid();
        let w = (FULL - 2.0 * layout::SEAM) / 3.0;
        let (c, r) = ((i % 3) as f32, (i / 3) as f32);
        (layout::MARGIN + c * (w + layout::SEAM), top + self.sheet.value + r * (CELL_H + layout::SEAM), w, CELL_H)
    }

    fn show_sheet(&mut self) {
        self.typing = None;
        self.sheet_open = true;
        self.sheet_shown = true;
        // round 27: the sheet rises on the one glide (tau 0.085 s)
        self.sheet.set(self.sheet_grid().1);
        self.sheet.to(0.0, true, 0.0, Instant::now());
    }

    fn hide_sheet(&mut self, velocity: f32) {
        self.sheet_open = false;
        // closing (tau 0.07 s); flicked, it leaves at the finger's speed
        self.sheet.to(self.sheet_grid().1, false, velocity, Instant::now());
    }

    // ------------------------------------------------------------ what a touch is on

    fn hit(&self, x: f32, y: f32) -> Option<Hit> {
        let inside = |(fx, fy, fw, fh): (f32, f32, f32, f32)| x >= fx && x < fx + fw && y >= fy && y < fy + fh;
        if self.sheet_shown {
            return Some((0..self.apps.len()).find(|i| inside(self.cell(*i))).map_or(Hit::Scrim, Hit::Cell));
        }
        if let Some(n) = &self.notice {
            let ((nx, ny, nw, nh), _) = parts::notice_frames(&self.f, &n.heading, n.message, None, n.drop.top());
            if inside((nx, ny, nw, nh)) {
                return Some(Hit::Notice);
            }
        }
        let (field, go) = self.ask_frames();
        if inside(go) {
            return Some(Hit::Go);
        }
        if inside(field) {
            let words = self.words(if self.editing() { Field::Builder } else { Field::Front });
            return Some(if !words.is_empty() && parts::search_clear_hit(x, field.0, field.2) { Hit::FieldClear } else { Hit::Field });
        }
        if self.editing() {
            if parts::back_hit(x, y) {
                return Some(Hit::Back);
            }
            if self.editor.as_ref().is_some_and(|e| e.app.is_some()) && inside(self.system_key()) {
                return Some(Hit::System);
            }
            let at = self.builder();
            for (i, hit) in [Hit::Undo, Hit::Mirror, Hit::Clear].into_iter().enumerate() {
                if inside(at.deck_key(i)) {
                    return Some(hit);
                }
            }
            if inside((layout::MARGIN, at.use_y, FULL, at.use_h)) {
                return Some(Hit::Use);
            }
            return None;
        }
        if inside(self.create_key()) {
            return Some(Hit::Create);
        }
        let (top, foot) = window(self.up());
        if y < top || y >= foot {
            return None;
        }
        (0..self.apps.len()).find(|i| inside((layout::MARGIN, self.row_y(*i), FULL, ROW))).map(Hit::Row)
    }

    fn act(&mut self, hit: Hit) {
        // a touch on anything but a field takes the caret out of it, and the keyboard goes
        if !matches!(hit, Hit::Field | Hit::FieldClear | Hit::Go) {
            self.typing = None;
        }
        let field = if self.editing() { Field::Builder } else { Field::Front };
        match hit {
            Hit::Row(i) => self.open(Some(i), ""),
            Hit::Create => self.open(None, ""),
            Hit::Back => self.close(),
            Hit::Notice => {
                if let Some(n) = self.notice.as_mut() {
                    n.drop.leave(Instant::now());
                }
            }
            Hit::System => self.editor.as_mut().map_or((), |e| e.system()),
            Hit::Undo => self.editor.as_mut().map_or((), |e| e.undo()),
            Hit::Clear => self.editor.as_mut().map_or((), |e| e.clear()),
            Hit::Mirror => self.editor.as_mut().map_or((), |e| {
                fp::feel::haptic("tick");
                e.mirror = !e.mirror
            }),
            Hit::Use => self.use_picture(),
            Hit::Field => self.typing = Some(field),
            Hit::FieldClear => {
                match field {
                    Field::Front => self.front.clear(),
                    Field::Builder => self.editor.as_mut().map_or((), |e| e.words.clear()),
                }
                self.typing = Some(field);
            }
            Hit::Go => self.go(field),
            Hit::Cell(i) => {
                self.hide_sheet(0.0);
                self.giving = Some((i, Instant::now()));
            }
            Hit::Scrim => self.hide_sheet(0.0),
        }
    }

    /// The agent's key (or the keyboard's own): no words summon the agent; words go to it.
    fn go(&mut self, field: Field) {
        self.typing = None;
        let words = self.words(field).trim().to_string();
        if words.is_empty() {
            let _ = fp::request_open("agent");
            return;
        }
        if field == Field::Front {
            self.front.clear();
            self.open(None, &words);
        }
        self.send(&words);
    }

    /// The words go to the agent and its picture comes onto the board (see the head of this
    /// file for what the handset does until a picture can come back).
    fn send(&mut self, words: &str) {
        let Some(e) = self.editor.as_mut() else { return };
        if let Some(next) = agent_draws(words) {
            e.ask(next);
        }
    }

    /// A key of the keyboard, the screen's or one that is plugged in.
    fn input(&mut self, key: Key) {
        let Some(field) = self.typing else { return };
        if self.keyboard.emoji_search_input(key) { return; }
        if key == Key::Go {
            self.go(field);
            return;
        }
        let keyboard = &mut self.keyboard;
        match field {
            Field::Front => {
                keyboard.press(key, &mut self.front, WORDS);
            }
            Field::Builder => {
                if let Some(e) = self.editor.as_mut() {
                    keyboard.press(key, &mut e.words, WORDS);
                }
            }
        }
    }

    /// "Use for …": come from an application, it takes the picture; from a new picture the
    /// sheet asks which. With nothing lit nothing happens.
    fn use_picture(&mut self) {
        let Some(e) = self.editor.as_ref() else { return };
        if !e.grid.any() {
            return;
        }
        match e.app {
            Some(i) => self.give(i),
            None => self.show_sheet(),
        }
    }

    /// The application takes the picture everywhere; if it is the system's own, it goes back
    /// to that. An application is never left without a picture.
    fn give(&mut self, to: usize) {
        let Some(e) = self.editor.as_ref() else { return };
        let Some(app) = self.apps.get(to).cloned() else { return };
        let rows = e.grid.rows();
        let same = rows == system_picture(&app);
        if !look::set_own_icon(&app.id, (!same).then_some(rows)) {
            self.notice = Some(Notice::new(app.name, "has no room for another picture", self.notice.take()));
            return;
        }
        // a picture given to an application
        fp::feel::haptic("success");
        self.notice = Some(Notice::new(app.name, if same { "has the system’s picture" } else { "has your picture" }, self.notice.take()));
        self.close();
    }

    fn enabled(&self, hit: Hit) -> bool {
        let Some(e) = &self.editor else { return true };
        match hit {
            Hit::Undo => !e.history.is_empty(),
            Hit::Clear | Hit::Use => e.grid.any(),
            Hit::Go => !e.loading(),
            _ => true,
        }
    }

    /// A touch, in device pixels. True when the screen changed.
    fn touch(&mut self, kind: u16, px: i32, py: i32) -> bool {
        // what is under a finger may change: the screens are drawn anew
        self.sliding.get_mut().take();
        // a touch that begins on the keyboard is the keyboard's until it lifts
        if self.typing.is_some() && (self.on_keys || (kind == device::TOUCH_DOWN && py >= keyboard::TOP)) {
            self.on_keys = kind != device::TOUCH_UP;
            let context = self.typing.map_or(String::new(), |f| self.words(f).to_string());
            for key in self.keyboard.touch(kind, px, py, &context) {
                self.input(key);
            }
            return true;
        }
        let (x, y) = (px as f32 / fp::SCALE, py as f32 / fp::SCALE);
        let now = Instant::now();
        let t_us = fp::scroll::stamp(self.stamp, now);
        match kind {
            device::TOUCH_DOWN => {
                self.trail.clear();
                self.pulling = false;
                self.resume = None;
                if self.sheet_shown {
                    // the sheet follows a finger that drags it; a touch on a cell or the scrim is a key
                    self.down = Some((x, y, self.sheet.value, false, now));
                    self.trail.start(t_us, y, 0.0);
                    // caught on its way, where it is (and sent on if the touch lets go still)
                    if self.sheet.moving() {
                        self.resume = Some((self.sheet.target, self.sheet.target <= 0.0));
                    }
                    self.sheet.set(self.sheet.value);
                    self.pressed = self.hit(x, y);
                    return true;
                }
                if self.editing() {
                    let at = self.builder();
                    // the strip at the builder's left edge, where it stands (on its way in, it
                    // is the strip's before it is the board's). One leaving is let go: the app has
                    // gone back to the list, and a finger there does not catch it (unfrozen it
                    // would run on under the finger and jump back as the drag began)
                    let leaving = self.slide.moving() && self.slide.target > 0.0;
                    let strip = !leaving && x >= self.slide.value && x < self.slide.value + fp::back::edge();
                    if let Some(e) = self.editor.as_mut().filter(|_| !(strip && self.slide.value >= 1.0)) {
                        // a stroke on the board is never the gesture that draws the pane back
                        if e.begin(&at, x, y) {
                            return true;
                        }
                    }
                    if strip {
                        if self.slide.moving() && self.slide.target <= 0.0 {
                            // caught on its way in, where it is
                            self.resume = Some((0.0, true));
                            self.slide.set(self.slide.value);
                        }
                        self.down = Some((x, y, self.slide.value, false, now));
                        self.trail.start(t_us, x, 0.0);
                        self.pulling = true;
                        return false;
                    }
                } else {
                    let (top, foot) = window(self.up());
                    self.scroll.resize(foot - top, self.reach());
                    if !self.scroll.moving() {
                        let at = self.scroll.offset();
                        self.scroll.set(at);
                    }
                    let caught = y >= top && y < foot && self.scroll.down(y, t_us, now);
                    self.down = Some((x, y, self.scroll.offset(), caught, now));
                    if caught {
                        self.pressed = None;
                        return true;
                    }
                }
                self.pressed = self.hit(x, y).filter(|h| self.enabled(*h));
                // the strong, accent and square keys are felt as they go down
                if let Some(hit) = self.pressed {
                    let mirror = self.editor.as_ref().is_some_and(|e| e.mirror);
                    if let Some(feel) = key_feel(hit, mirror) {
                        fp::feel::haptic(feel);
                    }
                }
                self.pressed.is_some()
            }
            device::TOUCH_MOVE => {
                if let Some(e) = self.editor.as_mut().filter(|e| e.stroke.is_some()) {
                    let at = Builder::at();
                    return e.follow(&at, x, y);
                }
                let Some((x0, y0, from, dragging, at)) = self.down else { return false };
                if self.sheet_shown {
                    self.trail.add(t_us, y, 0.0);
                    if dragging || (y - y0).abs() > gesture::SLOP {
                        // the slop is taken out where the drag is recognised (gesture.js)
                        let y0 = if dragging { y0 } else { y0 + (y - y0).signum() * gesture::SLOP };
                        self.down = Some((x0, y0, from, true, at));
                        self.pressed = None;
                        let to = from + (y - y0);
                        let travel = self.sheet_grid().1;
                        self.sheet.set(if to < 0.0 { rubberband(to, travel) } else { to });
                        return true;
                    }
                    return false;
                }
                if self.pulling {
                    // the builder drawn back from the left edge (past the middle too: the
                    // finger keeps it until it lifts)
                    self.trail.add(t_us, x, 0.0);
                    if dragging || (x - x0).abs() > gesture::SLOP {
                        let x0 = if dragging { x0 } else { x0 + (x - x0).signum() * gesture::SLOP };
                        self.down = Some((x0, y0, from, true, at));
                        self.pressed = None;
                        let to = from + (x - x0);
                        // to the left of its place it resists
                        self.slide.set(if to < 0.0 { rubberband(to, W) } else { to.min(W) });
                        return true;
                    }
                    return false;
                }
                if dragging || (y - y0).abs() > gesture::SLOP {
                    self.down = Some((x0, y0, from, true, at));
                    self.pressed = None;
                    self.scroll.moved(y, t_us);
                    return true;
                }
                self.scroll.sample(y, t_us);
                let still = self.hit(x, y).filter(|h| self.enabled(*h));
                let changed = still != self.pressed && self.pressed.is_some();
                if still != self.pressed {
                    self.pressed = None;
                }
                changed
            }
            device::TOUCH_UP => {
                if let Some(e) = self.editor.as_mut().filter(|e| e.stroke.is_some()) {
                    e.end();
                    return true;
                }
                let down = self.down.take();
                // the last sample, along the way it was dragged
                if self.sheet_shown {
                    self.trail.add(t_us, y, 0.0);
                } else if self.pulling {
                    self.trail.add(t_us, x, 0.0);
                }
                let speed = self.trail.velocity().0;
                // caught on its way and let go without moving it: it goes on where it was going
                if let (Some((to, opening)), Some((_, _, _, false, _))) = (self.resume.take(), down) {
                    if self.sheet_shown {
                        self.sheet.to(to, opening, 0.0, now);
                    } else if self.pulling {
                        self.slide.to(to, opening, 0.0, now);
                    }
                }
                if self.sheet_shown {
                    if let Some((_, _, _, true, _)) = down {
                        let travel = self.sheet_grid().1;
                        if self.sheet.value + project(speed, gesture::DECELERATION_FAST) > travel * gesture::DISMISS_FRACTION {
                            // a sheet flicked away is felt (sheet.js)
                            if speed.abs() > gesture::FLICK_VELOCITY {
                                fp::feel::haptic("commit");
                            }
                            self.hide_sheet(speed);
                        } else {
                            self.sheet.to(0.0, true, speed, Instant::now());
                        }
                        return true;
                    }
                }
                let pulling = std::mem::take(&mut self.pulling);
                if let Some((_, _, _, true, _)) = down {
                    if pulling && self.editor.is_some() {
                        // round 21 (interactions.push): it leaves if where it would come to rest
                        // is past half the width; either way it goes on the glide (round 27),
                        // leaving at the finger's speed when that is the faster
                        // (9 Dec) iOS's rule (faceplate interactions.swipeBack, fp::back): where
                        // it is + 0.35 s of its speed and acceleration past half the width
                        let (leaves, thrown) = fp::back::release(&self.trail, self.slide.value / W, W);
                        if leaves {
                            // let go far enough: the builder goes (pane.js)
                            fp::feel::haptic("tick");
                            self.close_at(thrown);
                        } else {
                            self.slide.to(0.0, true, speed, Instant::now());
                        }
                    } else {
                        // let go: the list goes on, or comes back from past an end
                        self.scroll.up(t_us, now);
                    }
                    return true;
                }
                self.scroll.cancel(now);
                if let Some(hit) = self.pressed.take() {
                    if self.hit(x, y) == Some(hit) {
                        self.act(hit);
                    }
                    return true;
                }
                // a touch on nothing takes the caret out
                if self.typing.take().is_some() {
                    return true;
                }
                false
            }
            _ => false,
        }
    }

    fn moving(&self) -> bool {
        // (a key on its way down or back, drawn where its spring has it)
        self.presses.moving()
            || self.scroll.moving()
            || self.slide.moving()
            || self.editor.as_ref().is_some_and(|e| e.moving())
            || self.notice.as_ref().is_some_and(|n| n.drop.moving())
            || self.keyboard.moving()
            || self.sheet.moving()
            || self.giving.is_some()
            || self.typing.is_some() != self.kb_on
    }

    /// One frame of what moves by itself. True when the screen changed.
    fn advance(&mut self) -> bool {
        // the instant of the frame to be drawn, on the panel's grid (diag-perf M1)
        let now = violet::frame::time();
        let mut changed = self.moving();
        let on = self.typing.is_some();
        if on != self.kb_on {
            if on { self.keyboard.show() } else { self.keyboard.hide() }
            self.kb_on = on;
        }
        self.keyboard.advance(now);
        if self.scroll.moving() {
            self.scroll.step(now);
        }
        // a page from the right and the sheet move on the one glide (round 27)
        self.slide.advance(now);
        self.sheet.advance(now);
        if self.sheet_shown && !self.sheet_open && !self.sheet.moving() {
            self.sheet_shown = false;
        }
        if let Some((to, at)) = self.giving {
            if now.saturating_duration_since(at) >= GIVE_AFTER {
                self.giving = None;
                self.give(to);
            }
        }
        if let Some(e) = self.editor.as_mut() {
            if e.moving() {
                self.sliding.get_mut().take();
            }
            e.advance(now);
        }
        if self.keyboard.moving() || self.scroll.moving() || self.sheet.moving() {
            self.sliding.get_mut().take();
        }
        if self.slide.target >= W && !self.slide.moving() && self.editor.is_some() {
            self.editor = None;
            changed = true;
        }
        if let Some(n) = self.notice.as_mut() {
            n.drop.step(now, false);
            if n.drop.gone() {
                self.notice = None;
                changed = true;
            }
        }
        changed
    }

    /// The keyboard's own time: delete repeats while it is held, the letter above the finger goes.
    fn tick(&mut self) -> bool {
        if self.typing.is_none() {
            return false;
        }
        let (keys, redraw) = self.keyboard.tick();
        let typed = !keys.is_empty();
        for key in keys {
            self.input(key);
        }
        typed || redraw
    }

    fn wait(&self) -> Option<Duration> {
        let now = Instant::now();
        let keys = self.keyboard.next_tick().filter(|_| self.typing.is_some()).map(|at| at.saturating_duration_since(now));
        // a notice that stands wakes the screen when it is time for it to go
        let notice = self.notice.as_ref().and_then(|n| n.drop.due(now));
        [keys, notice].into_iter().flatten().min()
    }

    /// How far a key stands down now, held or not (on the spring `press`).
    fn travel(&self, key: Hit) -> f32 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        key.hash(&mut h);
        self.presses.travel(h.finish(), self.pressed == Some(key))
    }

    // ------------------------------------------------------------ drawing

    fn draw(&self, cv: &mut Canvas) {
        if self.pressed.is_none() {
            // a key let go on a screen that has gone (Create, Back, Use) comes back there too,
            // so it is not still down when that screen is seen again
            self.presses.let_go();
        }
        let off = (self.slide.value.clamp(0.0, W) * fp::SCALE).round() as i32;
        match &self.editor {
            Some(e) if off <= 0 => self.draw_editor(cv, e),
            Some(e) => {
                let mut cache = self.sliding.borrow_mut();
                let (under, pane) = cache.get_or_insert_with(|| {
                    let mut under = Canvas::new(cv.w, cv.h);
                    self.draw_list(&mut under);
                    let mut pane = Canvas::new(cv.w, cv.h);
                    self.draw_editor(&mut pane, e);
                    (under, pane)
                });
                let (w, h) = (cv.w, cv.h);
                let off = (off as usize).min(w);
                // what lies under gives way: it moves the other way by 0.3 of the page's travel
                let shift = ((w - off) as f32 * fp::interactions::push::UNDER).round() as usize;
                // (9 Dec) dimmed, with the page's shadow, as iOS (fp::back::Shade)
                let shade = fp::back::Shade::new(off, w);
                for y in 0..h {
                    let row = y * w;
                    shade.copy(&mut cv.px[row..row + off], &under.px[row + shift..row + shift + off]);
                    cv.px[row + off..row + w].copy_from_slice(&pane.px[row..row + w - off]);
                }
            }
            None => self.draw_list(cv),
        }
        if off <= 0 || self.editor.is_none() {
            self.sliding.borrow_mut().take();
        }
        if self.sheet_shown {
            self.draw_sheet(cv);
        }
        if let Some(n) = &self.notice {
            parts::notice(cv, &self.f, &n.heading, n.message, None, false, n.drop.top());
        }
        // (a keyboard never asked up or down stands: it is drawn only while typing or moving)
        if self.typing.is_some() || self.keyboard.moving() {
            self.keyboard.draw(cv, &self.old);
        } else {
            fp::home_indicator(cv);
        }
    }

    /// The field and the agent's orange key: the arrow up with words, the microphone with
    /// none, the spinner while the agent thinks.
    fn draw_ask(&self, cv: &mut Canvas, field: Field, placeholder: &str, loading: bool) {
        let bx = fp::b();
        let ((fx, fy, fw, _), (kx, ky, kw, kh)) = self.ask_frames();
        let words = self.words(field);
        parts::search(cv, &self.f, fx, fy, fw, placeholder, words, self.typing == Some(field));
        let pressed = self.pressed == Some(Hit::Go);
        // the accent key: lit from its corner and grained (round 25, `parts::key_plate`); a
        // grained key keeps its surface when pressed, so it shows the press by its travel (on
        // the spring `press`)
        let travel = self.travel(Hit::Go);
        parts::key_plate(cv, fp::bounds(kx + travel, ky + travel, kw - 2.0 * travel, kh - 2.0 * travel), Tone::Accent, pressed);
        // pressed, its icon shrinks with it round the same middle (parts::key)
        let glyph = size::ICON_SM * (kh - 2.0 * travel) / kh;
        if loading {
            let turn = Instant::now().duration_since(*started()).as_secs_f32() * 1000.0 / SPIN_MS;
            spinner(cv, kx + kw / 2.0, ky + kh / 2.0, glyph, turn.fract(), bx.on_accent, bx.accent);
        } else {
            let name = if words.trim().is_empty() { "mic" } else { "arrow-up" };
            fp::icon(cv, name, kx + (kw - glyph) / 2.0, ky + (kh - glyph) / 2.0, glyph, bx.on_accent);
        }
    }

    fn draw_list(&self, cv: &mut Canvas) {
        let (f, bx) = (&self.f, fp::b());
        parts::ground(cv);
        parts::title(cv, f, "Icons", false);
        self.draw_ask(cv, Field::Front, "Describe a picture", false);
        let (top, foot) = window(self.up());
        let clip = cv.clip();
        cv.set_clip(clip.intersect(fp::bounds(layout::MARGIN, top, FULL, foot - top)));
        let heading = fp::t().heading;
        let lead = layout::MARGIN + space::S12;
        let side = size::ICON_LG;
        let chevron = W - layout::MARGIN - space::S12 - size::ICON_SM;
        let name_x = lead + space::S40 + space::S12;
        // the list's words move with it by whole device pixels (diag-look)
        let shift = cv.shift_by(-fp::px(fp::snap(self.scroll.offset())));
        // the label of the group (`.app-cap`: the list's own), then the applications
        f.label(cv, parts::caption_style(), "Applications", layout::MARGIN + layout::PAD, self.caption_y(), fp::g().ink_2);
        for (i, app) in self.apps.iter().enumerate() {
            let y = self.row_y(i);
            if y + ROW < top || y > foot {
                continue;
            }
            let pressed = self.pressed == Some(Hit::Row(i));
            fp::plate(cv, fp::bounds(layout::MARGIN, y, FULL, ROW), if pressed { bx.key_pressed } else { bx.key });
            // the picture it has now, in a column of 40, its name, "yours", a chevron
            fp::application_picture(cv, app.picture(), 0, lead + (space::S40 - side) / 2.0, y + (ROW - side) / 2.0, side, bx.ink_1);
            let mine = look().own_icon(&app.id).is_some();
            let yours = if mine { f.width(fp::t().fine, "yours") + space::S12 } else { 0.0 };
            let name = f.fit(heading, &app.name, chevron - space::S12 - yours - name_x);
            f.label(cv, heading, &name, name_x, y + (ROW - heading.line) / 2.0, bx.ink_1);
            if mine {
                f.label_end(cv, fp::t().fine, "yours", chevron - space::S12, y + (ROW - fp::t().fine.line) / 2.0, bx.ink_2);
            }
            fp::icon(cv, "chevron-right", chevron, y + (ROW - size::ICON_SM) / 2.0, size::ICON_SM, bx.ink_3);
        }
        cv.set_shift_y(shift);
        cv.set_clip(clip);
        parts::round_window(cv, layout::MARGIN, top, FULL, foot - top);
        // at the foot the key that opens an empty board, in the accent
        let (x, y, w, h) = self.create_key();
        parts::large_key_moving(cv, f, (x, y, w, h), "Create your own icon", "plus", Tone::Accent, self.pressed == Some(Hit::Create), self.travel(Hit::Create));
    }

    fn draw_editor(&self, cv: &mut Canvas, e: &Editor) {
        let (f, bx) = (&self.f, fp::b());
        let app = e.app.and_then(|i| self.apps.get(i));
        let at = self.builder();
        parts::ground(cv);
        // top: the back key, the name, "System" for an application's picture
        parts::back_moving(cv, self.pressed == Some(Hit::Back), self.travel(Hit::Back));
        let heading = fp::t().heading;
        let name_x = parts::BACK.0 + parts::BACK.2 + space::S12;
        let end = if app.is_some() { self.system_key().0 - space::S12 } else { W - layout::MARGIN - space::S12 };
        let name = f.fit(heading, app.map_or("New icon", |a| a.name.as_str()), end - name_x);
        f.label(cv, heading, &name, name_x, parts::BACK.1 + (size::CONTROL_SM - heading.line) / 2.0, fp::g().ink_1);
        if app.is_some() {
            let (sx, sy, sw, sh) = self.system_key();
            parts::key_moving(cv, f, sx, sy, sw, sh, "System", None, Tone::Key, self.pressed == Some(Hit::System), self.travel(Hit::System));
        }
        // the words for the agent
        self.draw_ask(cv, Field::Builder, "Describe it, the agent draws", e.loading());
        // the board: every place the picture can have, an empty one a faint point, a lit one a dot
        fp::tile(cv, fp::bounds(at.left, BOARD_Y, at.side, at.side), bx.key);
        let (left, top, place) = (at.left + BOARD_PAD, BOARD_Y + BOARD_PAD, at.place());
        for (i, m) in e.shown.iter().enumerate() {
            let k = m.value.clamp(0.0, 1.2);
            let alpha = (FAINT + (1.0 - FAINT) * ((k - POINT) / (1.0 - POINT))).clamp(FAINT, 1.0);
            let r = place * DOT * k / 2.0 * fp::SCALE;
            let (cx, cy) = ((left + (i % N) as f32 * place + place / 2.0) * fp::SCALE, (top + (i / N) as f32 * place + place / 2.0) * fp::SCALE);
            disc(cv, cx, cy, r, bx.ink_1, alpha);
        }
        // 4 under the board Undo, Mirror and Clear: a control high, a third each, an icon and a word
        for (i, (hit, word, glyph)) in [(Hit::Undo, "Undo", "undo"), (Hit::Mirror, "Mirror", "mirror"), (Hit::Clear, "Clear", "trash")].into_iter().enumerate() {
            let (x, y, w, h) = at.deck_key(i);
            if !self.enabled(hit) {
                off_key(cv, f, x, y, w, h, word, Some(glyph), false);
            } else {
                let tone = if hit == Hit::Mirror && e.mirror { Tone::Strong } else { Tone::Key };
                parts::key_moving(cv, f, x, y, w, h, word, Some(glyph), tone, self.pressed == Some(hit), self.travel(hit));
            }
        }
        // at the foot "Use for …", where it always is (the keyboard lies over it while typing)
        let label = app.map_or("Use for an application".to_string(), |a| format!("Use for {}", a.name));
        if self.enabled(Hit::Use) {
            parts::large_key_moving(cv, f, (layout::MARGIN, at.use_y, FULL, at.use_h), &label, "check", Tone::Strong, self.pressed == Some(Hit::Use), self.travel(Hit::Use));
        } else {
            off_key(cv, f, layout::MARGIN, at.use_y, FULL, at.use_h, &label, Some("check"), true);
        }
    }

    /// The which sheet: the scrim, the grab line, the applications three to a row, each its
    /// picture over its name.
    fn draw_sheet(&self, cv: &mut Canvas) {
        let (g, bx, f) = (fp::g(), fp::b(), &self.f);
        let (top, travel) = self.sheet_grid();
        let share = (1.0 - self.sheet.value / travel).clamp(0.0, 1.0);
        veil(cv, Rect::new(0, 0, violet::W as i32, violet::H as i32), g.scrim, share);
        let grab = (W / 2.0 - space::S16, top + self.sheet.value - layout::SEAM_TIGHT - space::S4 - space::S4);
        let line = fp::bounds(grab.0, grab.1, space::S32, space::S4);
        let r = look().corner.inner * fp::SCALE;
        cv.round_rect_alpha(line, r, bx.key, share);
        let label = fp::t().label;
        for (i, app) in self.apps.iter().enumerate() {
            let (x, y, w, h) = self.cell(i);
            fp::plate(cv, fp::bounds(x, y, w, h), if self.pressed == Some(Hit::Cell(i)) { bx.key_pressed } else { bx.key });
            fp::application_picture(cv, app.picture(), 0, x + space::S12, y + space::S12, size::ICON_LG, bx.ink_1);
            let name = f.fit(label, &app.name, w - 2.0 * space::S12);
            f.label(cv, label, &name, x + space::S12, y + space::S12 + size::ICON_LG + space::S8, bx.ink_1);
        }
    }
}

/// The instant the application started: the spinner's clock.
fn started() -> &'static Instant {
    static AT: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    AT.get_or_init(Instant::now)
}

/// What the agent draws for the words, where a picture can come back: on the Mac the
/// reference's stand-in. On the handset the words go to the agent's composer and nothing
/// comes back yet (the head of this file says why).
#[cfg(target_os = "macos")]
fn agent_draws(words: &str) -> Option<Grid> {
    Some(conjure(words))
}

#[cfg(not(target_os = "macos"))]
fn agent_draws(words: &str) -> Option<Grid> {
    let _ = fp::ask_agent(&format!("Draw an icon: {words}"));
    None
}

/// A key that cannot be pressed now: in the recess, its print the faintest ink. `large`: the
/// large key's print and picture at any height (the Use key, as `parts::large_key` sets it).
/// Its word and picture stand where the same key's stand when it can be pressed: centred, or
/// with `keys: split` the word at the left and the picture, a little smaller, at the right.
#[allow(clippy::too_many_arguments)]
fn off_key(cv: &mut Canvas, f: &Typography, x: f32, y: f32, w: f32, h: f32, word: &str, glyph: Option<&str>, large: bool) {
    // a key is a part: the boxes' recess and their faintest print
    let (g, look) = (fp::b(), look());
    fp::plate(cv, fp::bounds(x, y, w, h), g.recess);
    let large = large || h >= look.key;
    let style = if large { fp::Style { tracking_em: fp::t().title.tracking_em, ..look.key_text() } } else { fp::t().label };
    let (side, pad) = if large { (size::ICON_LG, space::S24) } else { (size::ICON_SM, space::S20) };
    let text_w = f.width(style, word);
    let top = y + (h - style.line) / 2.0;
    match glyph {
        None => f.label(cv, style, word, x + (w - text_w) / 2.0, top, g.ink_4),
        Some(name) if look.is("keys", "split") && (large || w > 2.0 * h) => {
            let small = side * look.key_icon_scale;
            f.label(cv, style, word, x + pad, top, g.ink_4);
            fp::icon(cv, name, x + w - pad - side + (side - small) / 2.0, y + (h - small) / 2.0, small, g.ink_4);
        }
        Some(name) => {
            let left = x + (w - side - space::S8 - text_w) / 2.0;
            fp::icon(cv, name, left, y + (h - side) / 2.0, side, g.ink_4);
            f.label(cv, style, word, left + side + space::S8, top, g.ink_4);
        }
    }
}

/// The system's spinner (src/components/spinner.js) in a box `side` square round (cx, cy): a
/// whole ring at a fifth of the ink and on it a quarter that turns.
fn spinner(cv: &mut Canvas, cx: f32, cy: f32, side: f32, turn: f32, ink: Color, under: Color) {
    let (r, w) = (side * 9.0 / 24.0 * fp::SCALE, size::STROKE_MARK * fp::SCALE);
    let (cx, cy) = (cx * fp::SCALE, cy * fp::SCALE);
    cv.ring(cx, cy, r, w, violet::mix(under, ink, SPIN_TRACK));
    let steps = 12;
    let point = |i: usize| {
        let a = (turn + SPIN_ARC * i as f32 / steps as f32) * std::f32::consts::TAU;
        (cx + r * a.cos(), cy + r * a.sin())
    };
    for i in 0..steps {
        let (a, b) = (point(i), point(i + 1));
        cv.line(a.0, a.1, b.0, b.1, w, ink);
    }
}

/// The scrim under a sheet (the Store's): a tone laid over what is there, weighed as the
/// reference's browser weighs it.
fn veil(cv: &mut Canvas, area: Rect, tone: Color, share: f32) {
    let a = (((tone >> 24) & 0xff) as f32 * share.clamp(0.0, 1.0)).round() as u32;
    if a == 0 {
        return;
    }
    let part = |v: u32, w: u32| (v * w + 127) / 255;
    let over = [16, 8, 0].map(|shift| part((tone >> shift) & 0xff, a));
    let area = area.intersect(cv.clip());
    for y in area.y0..area.y1 {
        let row = y as usize * violet::W;
        for px in &mut cv.px[row + area.x0 as usize..row + area.x1 as usize] {
            let under = *px;
            let mut out = 0xff00_0000;
            for (i, shift) in [16, 8, 0].into_iter().enumerate() {
                out |= (over[i] + part((under >> shift) & 0xff, 255 - a)).min(255) << shift;
            }
            *px = out;
        }
    }
}

/// A filled circle with a soft rim, at `alpha`.
fn disc(cv: &mut Canvas, cx: f32, cy: f32, r: f32, color: Color, alpha: f32) {
    if r <= 0.0 {
        return;
    }
    let (x0, x1) = ((cx - r - 1.0).floor() as i32, (cx + r + 1.0).ceil() as i32);
    let (y0, y1) = ((cy - r - 1.0).floor() as i32, (cy + r + 1.0).ceil() as i32);
    for y in y0..=y1 {
        for x in x0..=x1 {
            let d = ((x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - cy).powi(2)).sqrt();
            let cover = (r - d + 0.5).clamp(0.0, 1.0);
            if cover > 0.0 {
                cv.blend(x, y, color, cover * alpha);
            }
        }
    }
}

fn main() {
    let mut screen = Screen::open().expect("display");
    let mut cv = screen.canvas();
    let events = violet::events().expect("input");
    let mut app = Icons::new();
    let mut active = true;
    let mut dirty = true;
    // where the live grain of the accent keys stood when the screen was last drawn (round 25)
    let mut grain = parts::grain_step();
    println!("pixels: ready");
    loop {
        dirty |= app.advance();
        dirty |= app.tick();
        // both screens show the agent's accent key: drawn again when the live grain steps on
        if active && parts::grain_step() != grain {
            grain = parts::grain_step();
            dirty = true;
        }
        if active && dirty {
            app.draw(&mut cv);
            screen.show_all(&cv);
            dirty = false;
        }
        let moving = app.moving();
        let timeout = if active && moving { Some(violet::frame::due()) } else { app.wait().filter(|_| active) };
        // while in front, the live grain steps on the clock, eight times a second
        let timeout = match (timeout, parts::grain_wait().filter(|_| active)) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        let next = match timeout {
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
        let mut next = next;
        while let Some(e) = next {
            if e.kind == device::LIFECYCLE && e.value == device::FOCUS_LOST {
                active = false;
                app.keyboard.cancel_emoji_touch();
                app.typing = None;
                // (a key held as the application went behind is at rest when it is seen again)
                app.pressed = None;
                app.presses.clear();
            } else if e.focus_gained() {
                active = true;
                fp::refresh();
                app.read();
                dirty = true;
            } else if matches!(e.kind, device::TOUCH_DOWN | device::TOUCH_MOVE | device::TOUCH_UP) && active {
                app.stamp = e.t_us;
                dirty |= app.touch(e.kind, e.x, e.y);
            } else if let Some(key) = keyboard::from_event(&e).filter(|_| app.typing.is_some()) {
                app.input(key);
                dirty = true;
            }
            next = events.try_recv().ok();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use violet::faceplate::look::{settings_from, wear};

    fn catalog() -> &'static str {
        "settings\tSettings\nstore\tStore\nmusic\tMusic\nnotes\tNotes\nhome\tHome\npixels\tIcons\nhealth\tHealth\nweather\tWeather\n"
    }

    /// The look a test wears is the process's own: tests that wear one take turns.
    fn wearing() -> std::sync::MutexGuard<'static, ()> {
        static LOOK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        LOOK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    #[test]
    fn the_builder_comes_and_goes_on_the_one_glide() {
        let _look = wearing();
        use std::time::Duration;
        wear(settings_from(&[]));
        let mut icons = Icons::new();
        icons.open(None, "");
        let t0 = Instant::now();
        // opening, tau 0.085: 95 % of the way after 255 ms, and never past its place
        let mut slide = icons.slide;
        assert!((slide.advance(t0 + Duration::from_millis(255)) - W * 0.05).abs() < W * 0.02);
        assert!((0..2000).step_by(8).all(|ms| slide.advance(t0 + Duration::from_millis(ms)) >= 0.0));
        // thrown back by a fast finger it leaves faster than the closing glide alone
        icons.slide.set(0.0);
        icons.close_at(0.0);
        let (mut alone, t1) = (icons.slide, Instant::now());
        icons.slide.set(0.0);
        icons.editor = Some(Editor::new(None));
        icons.close_at(12_000.0);
        let mut thrown = icons.slide;
        assert!(thrown.advance(t1 + Duration::from_millis(30)) > alone.advance(t1 + Duration::from_millis(30)));
        assert!(thrown.advance(t1 + Duration::from_secs(2)) <= W);
        // the which sheet rises on the glide and stands at its rest
        icons.show_sheet();
        let mut sheet = icons.sheet;
        assert_eq!(sheet.advance(Instant::now() + Duration::from_secs(2)), 0.0);
    }

    #[test]
    fn the_builder_drawn_past_the_middle_follows_the_finger_and_leaves() {
        let _look = wearing();
        wear(settings_from(&[]));
        let mut icons = Icons::new();
        icons.open(None, "");
        icons.slide.set(0.0);
        let dev = |v: f32| (v * fp::SCALE) as i32;
        let y = dev(400.0);
        icons.touch(device::TOUCH_DOWN, dev(4.0), y);
        for x in [30.0, 120.0, 200.0, 260.0] {
            icons.touch(device::TOUCH_MOVE, dev(x), y);
        }
        // past the middle it is still the finger's: it stands where the finger is, from where
        // the drag was recognised (the slop, 10, is taken out: 260 − 4 − 10)
        assert!((icons.slide.value - 246.0).abs() < 1.0, "{}", icons.slide.value);
        icons.touch(device::TOUCH_UP, dev(260.0), y);
        // let go past the middle, it goes on to the right on the closing glide
        assert_eq!(icons.slide.target, W);
        assert!(icons.slide.moving());
        // drawn a little and let go, it comes back to its place
        let mut icons = Icons::new();
        icons.open(None, "");
        icons.slide.set(0.0);
        icons.touch(device::TOUCH_DOWN, dev(4.0), y);
        icons.touch(device::TOUCH_MOVE, dev(40.0), y);
        std::thread::sleep(std::time::Duration::from_millis(120));
        icons.touch(device::TOUCH_UP, dev(40.0), y);
        assert_eq!(icons.slide.target, 0.0);
    }

    /// The builder on its way in is caught by its left edge where it is; let go without
    /// moving it, it goes on in. A sheet caught on its way and let go on nothing goes on too.
    #[test]
    fn the_builder_and_the_sheet_caught_on_their_way_go_on_when_let_go() {
        let _look = wearing();
        wear(settings_from(&[]));
        let mut icons = Icons::new();
        icons.open(None, "");
        let t0 = Instant::now();
        let at = icons.slide.advance(t0 + std::time::Duration::from_millis(200));
        assert!(at > 1.0 && at < 0.5 * W, "{at}");
        let dev = |v: f32| (v * fp::SCALE) as i32;
        icons.touch(device::TOUCH_DOWN, dev(at + 5.0), dev(400.0));
        assert!(!icons.slide.moving() && icons.slide.value == at, "caught where it is");
        icons.touch(device::TOUCH_UP, dev(at + 5.0), dev(400.0));
        assert!(icons.slide.moving() && icons.slide.target == 0.0, "and it goes on in");
        // one on its way out is not caught by a finger on its edge: it goes on out
        icons.slide.set(0.0);
        icons.close();
        let t1 = Instant::now();
        let at = icons.slide.advance(t1 + std::time::Duration::from_millis(40));
        assert!(at > 1.0 && at < 0.5 * W && icons.editing(), "{at}");
        icons.touch(device::TOUCH_DOWN, dev(at + 5.0), dev(400.0));
        assert!(!icons.pulling && icons.slide.moving() && icons.slide.target == W);
        icons.touch(device::TOUCH_UP, dev(at + 5.0), dev(400.0));
        // the sheet
        let mut icons = Icons::new();
        icons.sheet_shown = true;
        icons.sheet_open = true;
        icons.sheet.set(300.0);
        icons.sheet.to(0.0, true, 0.0, Instant::now());
        let at = icons.sheet.advance(Instant::now() + std::time::Duration::from_millis(60));
        icons.touch(device::TOUCH_DOWN, dev(180.0), dev(790.0));
        assert!(!icons.sheet.moving() && icons.sheet.value == at);
        // (let go off what it pressed: nothing is done)
        icons.pressed = None;
        icons.touch(device::TOUCH_UP, dev(180.0), dev(790.0));
        assert!(icons.sheet.moving() && icons.sheet.target == 0.0);
    }

    #[test]
    fn the_applications_stand_in_homes_order() {
        let ids: Vec<String> = applications_with(catalog(), &[]).into_iter().map(|a| a.id).collect();
        assert_eq!(ids, ["music", "notes", "health", "pixels", "store", "settings", "weather"]);
    }

    #[test]
    fn a_game_is_listed_only_when_it_is_on_home() {
        let catalog = "chess\tChess\narcade\tArcade\nmeld\tMeld\nmusic\tMusic\ncommunity\tCommunity\n";
        let ids: Vec<String> = applications_with(catalog, &[]).into_iter().map(|a| a.id).collect();
        assert_eq!(ids, ["music", "arcade", "community"]);
        let ids: Vec<String> = applications_with(catalog, &["meld".into()]).into_iter().map(|a| a.id).collect();
        assert_eq!(ids, ["music", "arcade", "meld", "community"]);
    }

    #[test]
    fn the_first_screen_is_laid_out_as_the_reference_measures_it() {
        let _look = wearing();
        wear(settings_from(&[]));
        // handoff/screens/icons.json at round 23: the words 8 under the title, at 98; the label
        // "Applications" at 162, the first application at 186, 64 high and 4 apart; the window
        // ends a seam over the key "Create your own icon" (12, 707, 336, 81)
        let mut icons = Icons::new();
        icons.apps = applications_with(catalog(), &[]);
        assert_eq!(front_y(), 98.0);
        assert_eq!(window(0.0), (162.0, 703.0));
        assert_eq!((icons.caption_y(), icons.row_y(0), icons.row_y(1)), (162.0, 186.0, 254.0));
        assert_eq!(icons.create_key(), (12.0, 707.0, 336.0, 81.0));
        let ((fx, fy, fw, fh), (kx, ky, kw, kh)) = icons.ask_frames();
        assert_eq!((fx, fy, fw, fh, kx, ky, kw, kh), (12.0, 98.0, 284.0, 48.0, 300.0, 98.0, 48.0, 48.0));
        assert_eq!(icons.hit(180.0, 200.0), Some(Hit::Row(0)));
        assert_eq!(icons.hit(180.0, 260.0), Some(Hit::Row(1)));
        assert_eq!(icons.hit(180.0, 170.0), None, "the label is no key");
        assert_eq!(icons.hit(320.0, 120.0), Some(Hit::Go));
        assert_eq!(icons.hit(180.0, 747.0), Some(Hit::Create));
        // the list ends 24 under its last row
        assert_eq!(icons.content(), 16.0 + 8.0 + 7.0 * 64.0 + 6.0 * 4.0 + 24.0);
    }

    /// A key goes down on the spring `press` (not 2 px in one frame) and comes back on it:
    /// frames run while it moves, none once it rests.
    #[test]
    fn a_key_goes_down_and_back_on_the_press_spring_and_then_the_screen_rests() {
        let _look = wearing();
        wear(settings_from(&[]));
        let mut icons = Icons::new();
        icons.apps = applications_with(catalog(), &[]);
        let mut cv = Canvas::new(violet::W, violet::H);
        icons.draw(&mut cv);
        icons.advance();
        assert!(!icons.moving(), "nothing moves before the touch");
        let (x, y) = (fp::px(180.0), fp::px(747.0));
        icons.touch(device::TOUCH_DOWN, x, y);
        assert_eq!(icons.pressed, Some(Hit::Create));
        icons.draw(&mut cv);
        assert!(icons.moving() && icons.advance(), "frames while it goes down");
        std::thread::sleep(Duration::from_millis(30));
        let part = icons.travel(Hit::Create);
        assert!(part > 0.0 && part < fp::tokens::press::TRAVEL, "part of the way down: {part}");
        // the finger slides off the key: no tap, and it comes back on its spring
        icons.touch(device::TOUCH_MOVE, fp::px(4.0), y);
        assert_eq!(icons.pressed, None);
        icons.draw(&mut cv);
        assert!(icons.moving(), "frames while it comes back");
        std::thread::sleep(Duration::from_millis(400));
        icons.touch(device::TOUCH_UP, fp::px(4.0), y);
        icons.advance();
        assert!(!icons.moving() && icons.travel(Hit::Create) == 0.0, "at rest it asks for no frames");
        assert!(icons.editor.is_none());
        // held all the way down and tapped: the builder comes in over the list, Create is no
        // longer drawn, and it comes back all the same (not found down when the list returns)
        icons.touch(device::TOUCH_DOWN, x, y);
        icons.draw(&mut cv);
        std::thread::sleep(Duration::from_millis(300));
        assert!(!icons.presses.moving(), "held all the way down");
        icons.touch(device::TOUCH_UP, x, y);
        assert!(icons.editor.is_some(), "the builder");
        icons.draw(&mut cv);
        assert!(icons.presses.moving(), "Create comes back, unseen");
        std::thread::sleep(Duration::from_millis(400));
        assert!(!icons.presses.moving() && icons.travel(Hit::Create) == 0.0);
    }

    /// pixels.js: a dot drawn ticks, Clear commits, Undo ticks; Create (accent) presses as it
    /// goes down, a row of the list does not.
    #[test]
    fn a_dot_drawn_ticks_clear_commits_and_create_presses_on_touch_down() {
        let _look = wearing();
        wear(settings_from(&[]));
        use violet::faceplate::feel;
        let mut icons = Icons::new();
        icons.apps = applications_with(catalog(), &[]);
        feel::record(true);
        icons.touch(device::TOUCH_DOWN, fp::px(180.0), fp::px(747.0));
        assert_eq!(icons.pressed, Some(Hit::Create), "pressed on the frame it goes down");
        assert_eq!(feel::take(), ["press"]);
        icons.touch(device::TOUCH_UP, fp::px(180.0), fp::px(747.0));
        assert!(icons.editor.is_some(), "the builder comes");
        feel::take();
        let at = Builder::at();
        let e = icons.editor.as_mut().unwrap();
        let (x, y) = (at.left + BOARD_PAD + 1.0, BOARD_Y + BOARD_PAD + 1.0);
        assert!(e.begin(&at, x, y));
        assert_eq!(feel::take(), ["tick"]);
        e.follow(&at, x + 3.0 * at.place(), y);
        assert_eq!(feel::take(), ["tick"], "one tick for the dots of one step");
        e.end();
        e.clear();
        assert_eq!(feel::take(), ["commit"]);
        e.undo();
        assert_eq!(feel::take(), ["tick"]);
        assert_eq!(key_feel(Hit::Row(0), false), None);
        assert_eq!(key_feel(Hit::Mirror, false), None);
        assert_eq!(key_feel(Hit::Mirror, true), Some("press"));
        feel::record(false);
    }

    #[test]
    fn the_builder_is_laid_out_as_the_reference_measures_it_and_nothing_moves_for_the_keyboard() {
        let _look = wearing();
        wear(settings_from(&[]));
        // icons-editor and icons-new: board (12, 136, 336), Undo, Mirror, Clear at 476 (a
        // third each, 48 high), Use (12, 707, 336, 81)
        let rest = Builder::at();
        assert_eq!((ASK_Y, BOARD_Y, rest.side, rest.left), (84.0, 136.0, 336.0, 12.0));
        assert_eq!((rest.key_row, rest.use_y, rest.use_h, rest.place()), (476.0, 707.0, 81.0, 20.0));
        let (x, y, w, h) = rest.deck_key(1);
        assert!((x - 125.33).abs() < 0.01 && y == 476.0 && (w - 109.33).abs() < 0.01 && h == 48.0);
        assert_eq!((rest.place_at(20.0, 144.0), rest.place_at(339.9, 463.9), rest.place_at(19.0, 144.0)), (Some(0), Some(255), None));
        // icons-words-typing: the same measures with the keyboard up; the three keys stay in
        // view over it (it begins at 568) and it lies over the Use key
        let mut icons = Icons::new();
        icons.open(None, "");
        icons.slide.set(0.0);
        icons.typing = Some(Field::Builder);
        icons.keyboard.stand();
        assert_eq!(icons.up(), 1.0);
        assert_eq!(icons.builder(), rest);
        assert!(rest.key_row + size::CONTROL_MD <= H - keyboard::HEIGHT, "{}", H - keyboard::HEIGHT);
        assert!(rest.use_y >= H - keyboard::HEIGHT);
        let (sx, sy, sw, sh) = icons.system_key();
        // the key ends at 348; its word sets its width (66.7 in Inter, 67.2 in Space Grotesk)
        assert!((sx - 281.31).abs() < 0.5 && sy == 44.0 && (sw - 66.69).abs() < 0.5 && sh == 32.0, "{sx} {sw}");
    }

    #[test]
    fn the_stand_in_draws_what_the_reference_draws() {
        // conjure("a small boat"): the reference's own picture for these words
        let g = conjure("a small boat");
        let rows: Vec<String> = (0..N).map(|y| (0..N).map(|x| if g.0[y * N + x] { '#' } else { '.' }).collect()).collect();
        let want = [
            "................", "................", "................",
            ".....#....#.....", "...##########...", "...##########...", "..############..", "..############..",
            "...##########...", "....########....", "...##########...", "....########....", ".......##.......",
            "................", "................", "................",
        ];
        assert_eq!(rows, want);
        // words that name a picture the system has: that picture
        assert_eq!(conjure("a sunny day").rows(), art::film("weather").unwrap().1[0]);
    }

    #[test]
    fn the_agents_picture_arrives_ring_by_ring_from_the_middle_as_one_step() {
        let _look = wearing();
        wear(settings_from(&[]));
        let mut e = Editor::new(None);
        let next = Grid([true; N * N]);
        e.ask(next);
        assert!(e.loading() && e.history.len() == 1);
        let sent = e.arriving.as_ref().unwrap().sent;
        e.advance(sent + Duration::from_millis(1099));
        assert!(!e.grid.any(), "it thinks first");
        e.advance(sent + Duration::from_millis(1100));
        assert!(e.grid.0[7 * N + 7] && !e.grid.0[0], "the middle first");
        e.advance(sent + Duration::from_millis(1100 + 3 * 46));
        assert!(e.grid.0[4 * N + 4] && !e.grid.0[3 * N + 3]);
        e.advance(sent + Duration::from_millis(1100 + 7 * 46));
        assert!(e.arriving.is_none() && e.grid == next);
        let at = Builder::at();
        assert!(e.begin(&at, 20.0, 144.0), "and the hand can draw over it at once");
        e.end();
        e.undo();
        e.undo();
        assert!(!e.grid.any(), "the arrival was one step");
    }

    #[test]
    fn one_finger_draws_or_erases_by_the_first_place_and_leaves_no_gaps() {
        let _look = wearing();
        wear(settings_from(&[]));
        let app = App { id: "notes".into(), name: "Notes".into() };
        let at = Builder::at();
        let place = at.place();
        let mut e = Editor::new(Some((0, &app)));
        e.grid = Grid([false; N * N]);
        // a quick stroke across the first row of places: every place it passes is lit
        let row = BOARD_Y + BOARD_PAD + place / 2.0;
        assert!(e.begin(&at, 20.0 + 1.0, row));
        e.follow(&at, 20.0 + 15.5 * place, row);
        e.end();
        assert_eq!(e.grid.rows()[0], 0xffff);
        assert_eq!(e.history.len(), 1);
        // beginning on a lit place erases
        e.begin(&at, 20.0 + 5.5 * place, row);
        e.follow(&at, 20.0 + 7.5 * place, row);
        e.end();
        assert_eq!(e.grid.rows()[0], 0xffff & !(0b111 << 5));
        // with Mirror on the place opposite in the row follows
        e.mirror = true;
        e.begin(&at, 20.0 + 0.5 * place, row + place);
        e.end();
        assert_eq!(e.grid.rows()[1], 1 | 1 << 15);
        // Undo goes back one stroke; Clear puts all out and Undo brings it back
        e.undo();
        assert_eq!(e.grid.rows()[1], 0);
        let before = e.grid;
        e.clear();
        assert!(!e.grid.any());
        e.undo();
        assert_eq!(e.grid, before);
        // Undo keeps sixty steps at most
        for _ in 0..80 {
            e.begin(&at, 339.0, 463.0);
            e.end();
        }
        assert_eq!(e.history.len(), UNDO);
    }

    #[test]
    fn the_builder_starts_from_the_picture_the_application_has_now() {
        let _look = wearing();
        let app = App { id: "notes".into(), name: "Notes".into() };
        wear(settings_from(&[("notesIcon", "nib")]));
        let system = Editor::new(Some((0, &app)));
        assert_eq!(system.grid.rows(), art::film("notes-nib").unwrap().1[0]);
        let mut mine = [0u16; 16];
        mine[3] = 0x0ff0;
        wear(look::with_own_icon(settings_from(&[]), "notes", mine));
        assert_eq!(Editor::new(Some((0, &app))).grid.rows(), mine);
        assert!(!Editor::new(None).grid.any(), "a new picture starts empty");
        wear(settings_from(&[]));
    }
}
