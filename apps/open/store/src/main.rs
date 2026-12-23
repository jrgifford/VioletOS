//! Store as Faceplate draws it (os/apps/store.js; HANDOFF section 0, round 15, and 7): the
//! title and the search field pinned, the list scrolling under them in a window with round
//! corners, one quiet key in every row, and the accent key that adds your own.
//!
//! The catalogue is the image's and the installed package registry's. A request for an
//! application or a Git repository is handed to the owner's paired Agent: that is what a
//! fetch is on the handset. The row shows it as the reference does (the bar fills, the key
//! turns) from the touch until the Agent has the screen, and when the application has
//! arrived the fill lets go toward the key and a check mark draws itself in the key
//! (round 17), which then shows the open mark.
//!
//! Round 25 (HANDOFF section 0, "The Store"): under the search field, pinned with it, the
//! kinds Top · Games · Tools · Media · All; in a kind each bar says who made it; a bar of an
//! application that is not here, touched anywhere but its key, opens its page from the right:
//! its picture large, its name and maker, three figures, a line about it, what it may use,
//! its kind and where it comes from, and at the foot Get and the agent's key.
mod catalogue;
mod github;
mod motion;
mod studio;
/// (8 Dec) Your own applications, as My Violet keeps them (its list and the shared settings).
#[path = "../../myviolet/src/mine.rs"]
#[allow(dead_code)]
mod mine;

use catalogue::{Entry, KINDS};
use motion::KeyState;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};
use violet::{
    device,
    faceplate::{
        self as fp, art, interactions,
        parts::{self, Row, Tone, FULL, H, W},
        spring::{self as springs, Glide, Motion},
        tokens::{self, gesture, layout, size, space, spring},
        Hold, Typography,
    },
    keyboard::{self, Key, Keyboard},
    Canvas, Color, Fonts, Rect, Screen,
};

const SHEET_KEY: &str = "__sheet__";

/// The catalogue as the handset has it now: what is here, what the image's manifests say,
/// and the cached/live `topic:violetos` GitHub apps.
/// Put `pkg_id` on the list of your own applications (`fp.mineApps`, comma separated).
fn mark_mine(pkg_id: &str) {
    let now = violet::sys("get fp.mineApps");
    let now = now.trim();
    let mut names: Vec<&str> = if now.starts_with("error") { Vec::new() } else { now.split(',').filter(|n| !n.is_empty() && *n != "-").collect() };
    if pkg_id.is_empty() || pkg_id.contains([',', ' ']) || names.contains(&pkg_id) {
        return;
    }
    names.push(pkg_id);
    violet::sys(&format!("set fp.mineApps {}", names.join(",")));
}

fn catalog(remote: &[github::RemoteRepo]) -> Vec<Entry> {
    let read = |path: &str| fs::read_to_string(path).unwrap_or_default();
    let installed = violet::sys("installed");
    let mut all = catalogue::build_with_state(&read("/apps/.home"), &read("/apps/.manifests"), &installed, remote);
    all.extend(yours(&mine::State::read()));
    all
}

/// (8 Dec) Your applications as entries of the kind Mine (store.js, os/mine.js): by the name
/// they go by now; "here" when they are on Home (their key says Open, else Add).
fn yours(state: &mine::State) -> Vec<Entry> {
    mine::MINE
        .iter()
        .enumerate()
        .map(|(i, a)| Entry {
            id: a.id.into(),
            key: a.id.into(),
            title: state.name(i).into(),
            picture: a.icon.into(),
            installed: state.on_home(i),
            kind: Some(catalogue::Kind::Mine),
            maker: Some("you".into()),
            line: Some(a.line.into()),
            uses: Vec::new(),
            from: None,
            fetched: 0,
            made: Some((a.made, state.open(i))),
            built_in: false,
            installed_bytes: None,
            removable: false,
        })
        .collect()
}

/// One of yours opens as its page in My Violet (the Store hands the id over in /tmp).
fn mine_page(id: &str) -> bool {
    fs::write(mine::ASKED, id).is_ok() && fp::request_open("myviolet").is_ok()
}

/// An application's picture in a box `side` square at (x, y): the system's, or for an
/// application of the catalogue the system has no picture of, the 16 by 16 dots extra.js
/// draws for it, held the way the system holds an owner's own picture (nine dots at 32 and
/// under, read at every 16/9th place; cut in pixels in the pixel theme).
fn picture(cv: &mut Canvas, name: &str, frame: usize, x: f32, y: f32, side: f32, color: Color) {
    let look = fp::look();
    // (8 Dec) in a marker set every application of the catalogue has its own rough drawing
    if fp::marks::on(look.settings.get("iconTheme")) && fp::marks::film(name).is_some() {
        fp::picture(cv, name, frame, x, y, side, (Hold::Grid, Hold::Grid), color, None);
        return;
    }
    let resolved = if look.own_icon(name).is_some()
        || catalogue::rule_picture(name).is_some()
        || art::film(name).is_some()
        || (side <= size::ICON_LG && art::small(name).is_some())
    {
        name
    } else {
        match name {
            "ladybird" => "browser",
            "bitchat" => "messages",
            "locomo" => "music",
            "obskura" | "kino" | "afterglow" => "camera",
            "wifispeed" => "globe",
            "sketch" => "pixels",
            "violet-repos" | "app-store" => "store",
            _ => "open",
        }
    };
    let Some(rows) = catalogue::rule_picture(resolved).filter(|_| look.own_icon(resolved).is_none()) else {
        fp::picture(cv, resolved, frame, x, y, side, (Hold::Grid, Hold::Grid), color, None);
        return;
    };
    let settings = &look.settings;
    let pixel = settings.is("iconTheme", "pixel");
    let join = match settings.get("join") {
        "chosen" => art::join_chosen(name),
        other => other,
    };
    let how = fp::Dots { shape: if pixel { "pixel" } else { settings.get("dots") }, join: if pixel { "" } else { join }, hold: (Hold::Grid, Hold::Grid), live: None, alpha: 1.0 };
    let (grid, cols): (Vec<u32>, usize) = if side <= size::ICON_LG { (fp::own_small(&rows).to_vec(), 9) } else { (rows.iter().map(|&r| u32::from(r)).collect(), 16) };
    if pixel && settings.is("pixelGrid", "fine") {
        fp::matrix(cv, &fp::fine_grid(&grid, cols), 2 * cols - 1, x, y, side, color, how);
    } else {
        fp::matrix(cv, &grid, cols, x, y, side, color, how);
    }
}

/// What a touch on `target` scrolls: the list (and in Studio the head, which scrolls with it).
fn scrolls(target: Target) -> bool {
    matches!(target, Target::List | Target::Row(_) | Target::RowKey(_) | Target::Build)
        || (studio_on() && matches!(target, Target::Search | Target::Kind(_) | Target::Yours | Target::SeeAll | Target::Switch(_) | Target::Back))
}

fn page_scrolls(target: Target) -> bool {
    matches!(target, Target::PageBody | Target::PageUpdate | Target::PageRemove | Target::PageVersions | Target::PageVersion(_))
}

fn format_size(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        let mb10 = (bytes * 10 + (1024 * 1024) / 2) / (1024 * 1024);
        format!("{}.{} MB", mb10 / 10, mb10 % 10)
    } else {
        format!("{} KB", bytes.div_ceil(1024).max(1))
    }
}

/// (8 Dec) What a row's capsule says in Studio, and whether it is the black one: Get, nothing
/// while it is fetched (the spinner turns in it), Open on grey for a moment after it has come,
/// then Open in black.
fn studio_word(state: KeyState) -> (&'static str, bool) {
    match state {
        KeyState::Get => ("Get", false),
        KeyState::Busy => ("", false),
        KeyState::Done => ("Open", false),
        KeyState::Open => ("Open", true),
    }
}

/// What the owner typed as a GitHub address, as "owner/repository"; None if it is not one.
fn repository(address: &str) -> Option<String> {
    github::normalize_repo(address)
}

/// A long address as the reference's browser sets it in a caption: where the whole does not
/// fit, it breaks after the last hyphen (or else slash) that leaves a first line that fits.
/// (`parts::wrap` breaks only at spaces; a line ended by `\n` stands alone in `parts::list`.)
fn break_address(text: &str, fits: impl Fn(&str) -> bool) -> String {
    let mut out = String::new();
    let mut rest = text;
    while !fits(rest) {
        let after = |mark: char| rest.char_indices().filter(move |(_, c)| *c == mark).map(|(i, _)| i + 1).filter(|&i| i < rest.len() && fits(&rest[..i])).last();
        let Some(at) = after('-').or_else(|| after('/')) else { break };
        out.push_str(&rest[..at]);
        out.push('\n');
        rest = &rest[at..];
    }
    out.push_str(rest);
    out
}

/// The tool that draws the reference's scenes on the Mac (tools/faceplate_scenes_store.py)
/// stops the Store's clocks at one moment, so that a fetch half way or the playing build
/// film can be compared with the reference's picture of it. The handset has no such switch.
#[cfg(target_os = "macos")]
fn held_ms() -> Option<f32> {
    static HELD: std::sync::OnceLock<Option<f32>> = std::sync::OnceLock::new();
    *HELD.get_or_init(|| std::env::var("STORE_SCENE_MS").ok().and_then(|v| v.parse().ok()))
}

#[cfg(not(target_os = "macos"))]
fn held_ms() -> Option<f32> {
    None
}

/// Milliseconds since something began.
fn since(start: Instant) -> f32 {
    held_ms().unwrap_or_else(|| start.elapsed().as_secs_f32() * 1000.0)
}

// ---------------------------------------------------------------- measures (store.js, screen.js)

/// The design's sign for a figure that is missing (store.js: `e.size || '–'`).
const MISSING: &str = "\u{2013}";

/// The square the picture and the key each stand in, and what lies between picture, name and key.
const SQUARE: f32 = space::S40;
const BETWEEN: f32 = space::S12;
/// Under the last row: the list's own foot and the display zone's.
const LIST_FOOT: f32 = space::S24 + layout::STACK_LG;
/// The sheet's grab line.
const GRAB: (f32, f32) = (space::S32, space::S4);
/// How far below its rest the sheet starts and ends, beyond its own height (sheet.js).
const SHEET_BEYOND: f32 = space::S8;

fn row_h() -> f32 {
    if studio_on() { studio::ROW_H } else { fp::look().control_lg }
}

/// (8 Dec) Studio is the design in use: the Store is drawn as owner-store measures it.
fn studio_on() -> bool {
    fp::studio::on()
}

fn screen() -> &'static tokens::Profile {
    &tokens::device::HANDSET
}

/// Where the search field stands, where the kinds stand under it, and where the window of the
/// list begins (Round 23, the pattern's head: the title, 8, the field; round 25: 8, the kinds
/// pinned with it, 16).
fn head() -> (f32, f32, f32) {
    let field = parts::head_follows(false);
    let kinds = field + size::CONTROL_MD + layout::STACK_SM;
    (field, kinds, parts::head_foot(false, kinds + size::CONTROL_MD - field))
}

/// How long the notice that a game has arrived stands (store.js `os.notify`, 1800 ms).
const NOTICE: Duration = Duration::from_millis(1800);

/// The column of a bar's place in Top, and the gap after it.
const PLACE: f32 = space::S16;

// ---------------------------------------------------------------- the page of one application

/// Where the parts of a page stand, from the top of what scrolls on it (store.js `inspect`):
/// its window begins under the bar of the back key; the picture 8 into it.
fn page_top() -> f32 {
    // 16 under the bar of 48 that holds the back key (store-page measures 100); a page's title
    // stands higher since round 25 (`parts::title_top(true)`), this window does not
    parts::title_top(false) + size::CONTROL_MD
}

/// The picture of an application on its page (`fp-dots size="xl"`).
const HERO: f32 = space::S96;

/// A box of one figure: its name in fine print over the figure, 12 round them.
fn fact_h() -> f32 {
    layout::PAD + fp::t().fine.line + space::S4 + fp::t().title.line + layout::PAD
}

/// The page of one application, coming in from the right (`pane` in os/pane.js) or there.
struct Page {
    id: String,
    /// How far right of its place the page stands: it moves on the one glide of round 27.
    at: Glide,
    /// It was sent away: it goes on to the right and is gone.
    leaving: bool,
    scroll: f32,
    list: fp::scroll::Scroller,
    /// How far what scrolls reaches, as last drawn.
    content: f32,
    /// Two-tap safeguard on removing an installed app from Store.
    confirm_remove: bool,
    receipt: Option<github::versions::Receipt>,
    protected_update: bool,
    versions: Option<Result<Vec<github::versions::Version>, String>>,
    versions_loading: bool,
    confirm_version: Option<usize>,
    /// Scroll-independent vertical hit bands `(target, doc_y0, doc_y1)` for Page rows.
    action_bands: std::cell::RefCell<Vec<(Target, f32, f32)>>,
}

impl Page {
    /// A page that comes in from `from` (the right edge, or where one on its way out stood).
    fn new(id: &str, from: f32) -> Self {
        let mut at = Glide::at(from);
        at.to(0.0, true, 0.0, Instant::now());
        Self {
            id: id.into(),
            at,
            leaving: false,
            scroll: 0.0,
            list: fp::scroll::Scroller::new(1.0, 0.0),
            content: 0.0,
            confirm_remove: false,
            receipt: None,
            protected_update: false,
            versions: None,
            versions_loading: false,
            confirm_version: None,
            action_bands: std::cell::RefCell::new(Vec::new()),
        }
    }

    /// Back to its place (opening) or away to the right (closing), on the one glide (0.35 s
    /// opening, 0.32 closing); let go by a finger it sets off at the finger's speed whichever
    /// way that goes (spring::Glide::release: moving away it carries on, turns and comes back)
    /// and never passes its place.
    fn send(&mut self, to: f32, velocity: f32) {
        self.at.release(to, to <= 0.0, velocity, Instant::now());
    }
}

/// A key a module high as the reference's `fp-button size="key"` draws it: the word in the
/// large key's print, the icon at 32, before the word or after it. `parts::key` sets a
/// smaller icon and cannot put it after the word, and the Store's key keeps its print when
/// it is only a control high; so it is drawn here. `travel`: how far it has gone down
/// (`Store::travel`, on the spring `press`); the pressed tone is at once.
#[allow(clippy::too_many_arguments)]
fn block_key(cv: &mut Canvas, f: &Typography, x: f32, y: f32, w: f32, h: f32, word: &str, glyph: Option<&str>, glyph_last: bool, tone: Tone, pressed: bool, travel: f32) {
    let look = fp::look();
    let ink = parts::key_tones(tone, pressed).1;
    // the system's plate: the accent key lit from its corner and grained (round 25, `accentKey`)
    parts::key_plate(cv, fp::bounds(x + travel, y + travel, w - 2.0 * travel, h - 2.0 * travel), tone, pressed);
    // what the key is (split or not) is decided at rest; pressed, its word and icon are drawn
    // `k` the size round the key's middle (parts::key; the owner, 3 December)
    let split = look.is("keys", "split") && w > 2.0 * h;
    let k = (h - 2.0 * travel) / h;
    let (x, y, w, h) = (x + w * (1.0 - k) / 2.0, y + h * (1.0 - k) / 2.0, w * k, h * k);
    let base = look.key_text();
    let style = fp::Style { size: base.size * k, line: base.line * k, ..base };
    let (side, gap, pad) = (size::ICON_LG * k, space::S8 * k, space::S24 * k);
    let mid = y + (h - side) / 2.0;
    let top = y + (h - style.line) / 2.0;
    let Some(name) = glyph else {
        f.label_mid(cv, style, word, x, x + w, top, ink);
        return;
    };
    if word.is_empty() {
        fp::icon(cv, name, x + (w - side) / 2.0, mid, side, ink);
        return;
    }
    let text_w = f.width(style, word);
    if split {
        let small = side * look.key_icon_scale;
        f.label(cv, style, word, x + pad, top, ink);
        fp::icon(cv, name, x + w - pad - side + (side - small) / 2.0, y + (h - small) / 2.0, small, ink);
        return;
    }
    let left = x + (w - side - gap - text_w) / 2.0;
    if glyph_last {
        f.label(cv, style, word, left, top, ink);
        fp::icon(cv, name, left + text_w + gap, mid, side, ink);
    } else {
        fp::icon(cv, name, left, mid, side, ink);
        f.label(cv, style, word, left + side + gap, top, ink);
    }
}

/// The system's spinner (src/components/spinner.js) in a box `side` square round (cx, cy):
/// a whole ring at a fifth of the ink and on it a quarter that turns. `under` is the flat
/// tone it stands on.
fn spinner(cv: &mut Canvas, cx: f32, cy: f32, side: f32, turn: f32, ink: Color, under: Color) {
    // the ring of the reference's drawing: radius 9 on a field of 24; its stroke does not scale
    let (r, w) = (side * 9.0 / 24.0 * fp::SCALE, size::STROKE_MARK * fp::SCALE);
    let (cx, cy) = (cx * fp::SCALE, cy * fp::SCALE);
    cv.ring(cx, cy, r, w, violet::mix(under, ink, motion::SPIN_TRACK));
    // the arc as short pieces with round ends, clockwise from three o'clock
    let steps = 12;
    let point = |i: usize| {
        let a = (turn + motion::SPIN_ARC * i as f32 / steps as f32) * std::f32::consts::TAU;
        (cx + r * a.cos(), cy + r * a.sin())
    };
    for i in 0..steps {
        let (a, b) = (point(i), point(i + 1));
        cv.line(a.0, a.1, b.0, b.1, w, ink);
    }
}

/// The scrim under a sheet: a tone laid over what is there, weighed as the reference's
/// browser weighs it (both terms in whole 255ths, each rounded), so that what shows through
/// has the reference's exact tones. The canvas's own blend is a step off in places.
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

// ---------------------------------------------------------------- the application

#[derive(Clone, Copy, PartialEq, Debug)]
enum Field {
    Search,
    Address,
}

/// What a key is felt as on touch-down (fp-button's press): Add an app and Hand to the agent
/// (accent), Ask the agent (strong) and the bin beside it (accent), the page's Back (square),
/// Get (strong) and its agent's key (square). A row's own key is not a strong key: its fetch
/// is felt instead.
fn key_feel(target: Target) -> Option<&'static str> {
    matches!(target, Target::Add | Target::SheetKey | Target::SheetCancel | Target::Ask | Target::Dismiss | Target::PageBack | Target::PageGet | Target::PageAsk).then_some("press")
}

/// What a finger came down on.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Target {
    Nothing,
    Search,
    Clear,
    /// The window of the list, between or beside what can be touched.
    List,
    /// A row, away from its key.
    Row(usize),
    /// The key of a row, with the room round it.
    RowKey(usize),
    /// The row that offers to have it built: the whole row is the key.
    Build,
    Add,
    SheetField,
    SheetKey,
    /// (9 Dec, Studio's card) Cancel under Add app, and the clear disc in the field.
    SheetCancel,
    SheetClear,
    /// The sheet, between its parts: it can be dragged down.
    Sheet,
    Scrim,
    Ask,
    Dismiss,
    /// One of the kinds under the search field.
    Kind(usize),
    /// (9 Dec, Studio's first page, mix) the tile Yours, Most fetched's "See all", one of the
    /// switch of four, and the line that leads back from a list opened from the page.
    Yours,
    SeeAll,
    Switch(usize),
    Back,
    /// On a page: its back key, Get, the agent's key, the strip at its left edge that draws
    /// it back, and the rest of it.
    PageBack,
    PageGet,
    PageAsk,
    PageUpdate,
    PageRemove,
    PageVersions,
    PageVersion(usize),
    PageGrip,
    PageBody,
}

struct Down {
    target: Target,
    x: f32,
    y: f32,
    /// Where the sheet stood, or the page (caught where it was, if it was on its way).
    sheet: f32,
    dragged: bool,
    /// The slop taken out once the drag was recognised, along the way it is drawn.
    ox: f32,
    /// The sheet or the page was caught on its way: where it was going, and whether that was
    /// opening, so a touch that lets go without moving it lets it go on.
    resume: Option<(f32, bool)>,
    /// The finger's samples by the touch's own times (gesture.js Tracker).
    trail: springs::Tracker,
}

impl Down {
    /// The finger's speed when it lifts, across and down, in px a second.
    fn speed(&self) -> (f32, f32) {
        self.trail.velocity()
    }
}

struct Store {
    suggestion: Option<Entry>,
    /// Since when the page of the application not built yet is shown (its picture draws itself
    /// once from then; the agent's ring turns on this clock).
    suggested: Option<Instant>,
    /// (Studio) Since when the card of Add an app is up: the time of the ring in its key.
    card_at: Option<Instant>,
    entries: Vec<Entry>,
    query: String,
    address: String,
    typing: Option<Field>,
    keyboard: Keyboard,
    /// The finger that is down came down on the keyboard.
    on_keys: bool,
    scroll: f32,
    /// The list's physics (thrown, past its ends and back): `scroll` follows it.
    list: fp::scroll::Scroller,
    /// The touch being handled was sampled at this time (`Event::t_us`).
    stamp: u64,
    message: String,
    down: Option<Down>,
    pressed: Option<Target>,
    /// What the finger in the list came down on, held back until it stays still or lifts
    /// (9 Dec, the iOS audit: rows flashed grey at the start of every scroll; fp::scroll::Held).
    held: fp::scroll::Held<Target>,
    /// How far each key that was touched has gone down: on the spring `press`, down under the
    /// finger and back after it (fp-button, gesture.js `pressable`), not in one frame.
    presses: parts::Presses,
    /// The height of the key that adds an application, on its way between a module and a control.
    /// The keyboard was asked up (it rises and falls by itself; the key rides on it).
    kb_on: bool,
    /// The sheet: asked for, still to be seen, and how far below its rest it stands.
    sheet_open: bool,
    sheet_shown: bool,
    sheet: Glide,
    /// Fetches in progress and when each began.
    fetching: HashMap<String, Instant>,
    /// Active direct GitHub downloads/installs by entry key (or `SHEET_KEY`).
    downloading: HashMap<String, github::InstallStage>,
    /// Active Store-triggered removals by entry key.
    removing: HashSet<String>,
    /// Entries whose GitHub repo had no matching `.elf` release asset (offer Agent fallback).
    no_release: HashSet<String>,
    /// Remote `topic:violetos` catalog entries (cached + refreshed from GitHub).
    remote: Vec<github::RemoteRepo>,
    refreshing: bool,
    last_refresh: Option<Instant>,
    worker_tx: Sender<github::WorkerMsg>,
    worker_rx: Receiver<github::WorkerMsg>,
    sheet_busy: bool,
    sheet_no_release: Option<String>,
    /// What the Agent was asked for and has not arrived yet.
    asked: HashSet<String>,
    /// What has just arrived, and when.
    landed: HashMap<String, Instant>,
    /// Since when the build picture plays.
    building: Option<Instant>,
    /// Only what moves by itself moves (see `clock_rows`), and the build film's frame drawn.
    clocking: bool,
    film_drawn: std::cell::Cell<usize>,
    /// Nothing but what moves by itself moved in the frame before either: the frame in which
    /// something else comes to rest (a sheet gone, the thumb or the keyboard landed) is drawn
    /// whole, so nothing of it is left on the screen.
    calm: bool,
    /// The words the build bar's film started for.
    built_for: String,
    /// The kind chosen under the search field (`KINDS`), and where its thumb stands.
    kind: usize,
    thumb: Motion,
    /// (9 Dec) Studio's first page (mix): the list opened from it (Most fetched's See all: Top;
    /// the tile Yours: Mine), None on the page itself; and which of its switch of four is chosen.
    drill: Option<usize>,
    kind2: usize,
    /// The page of one application, if one is open or on its way.
    page: Option<Page>,
    /// Where the page is drawn while it moves over the list.
    shot: Option<Canvas>,
    /// A game that has arrived is in the Arcade, and a notice says so: its name, and its way
    /// in and out (it drops in on the glide and goes back up, as every notice does).
    /// a notice from the top: its first words (strong), the rest, and its movement
    notice: Option<(String, String, parts::Dropping)>,
}

impl Store {
    fn new() -> Self {
        let (worker_tx, worker_rx) = mpsc::channel();
        let remote = github::load_cache();
        let entries = catalog(&remote);
        Self {
            suggestion: None,
            suggested: None,
            card_at: None,
            entries,
            query: String::new(),
            address: String::new(),
            typing: None,
            keyboard: Keyboard::with_action("search"),
            on_keys: false,
            scroll: 0.0,
            list: fp::scroll::Scroller::new(1.0, 0.0),
            stamp: 0,
            message: String::new(),
            down: None,
            pressed: None,
            held: fp::scroll::Held::default(),
            presses: parts::Presses::default(),
            kb_on: false,
            sheet_open: false,
            sheet_shown: false,
            sheet: Glide::at(0.0),
            fetching: HashMap::new(),
            downloading: HashMap::new(),
            removing: HashSet::new(),
            no_release: HashSet::new(),
            remote,
            refreshing: false,
            last_refresh: None,
            worker_tx,
            worker_rx,
            sheet_busy: false,
            sheet_no_release: None,
            asked: HashSet::new(),
            landed: HashMap::new(),
            building: None,
            clocking: false,
            film_drawn: std::cell::Cell::new(usize::MAX),
            calm: false,
            built_for: String::new(),
            kind: catalogue::TOP,
            thumb: Motion::at(catalogue::TOP as f32),
            drill: None,
            kind2: 0,
            page: None,
            shot: None,
            notice: None,
        }
    }

    fn start_refresh(&mut self) {
        if self.refreshing {
            return;
        }
        self.refreshing = true;
        self.last_refresh = Some(Instant::now());
        github::spawn_catalog_fetch(self.worker_tx.clone());
    }

    fn rebuild_catalog(&mut self) {
        self.entries = catalog(&self.remote);
        self.arrivals();
        if self.page.as_ref().is_some_and(|p| !self.entries.iter().any(|e| e.key == p.id)) {
            self.page = None;
        }
        self.mark_build();
    }

    fn poll_worker(&mut self) -> bool {
        let mut changed = false;
        while let Ok(msg) = self.worker_rx.try_recv() {
            changed = true;
            match msg {
                github::WorkerMsg::Catalog(Ok(repos)) => {
                    self.refreshing = false;
                    github::save_cache(&repos);
                    self.remote = repos;
                    self.rebuild_catalog();
                }
                github::WorkerMsg::Catalog(Err(_)) => {
                    self.refreshing = false;
                }
                github::WorkerMsg::Versions { key, result } => {
                    if let Some(page) = self.page.as_mut().filter(|p| p.id == key && p.versions_loading) {
                        page.versions_loading = false;
                        page.versions = Some(result);
                        page.confirm_version = None;
                    }
                }
                github::WorkerMsg::InstallProgress { key, stage } => {
                    self.downloading.insert(key, stage);
                }
                github::WorkerMsg::InstallDone(outcome) => match outcome {
                    github::InstallOutcome::Ok { key, pkg_id, receipt_saved } => {
                        // (9 Dec, night) one of your own applications: Home's hold menu then offers its
                        // Open source (hold.rs `rows_for` reads `fp.mineApps`)
                        if self.entries.iter().any(|e| e.key == key && e.mine()) {
                            mark_mine(&pkg_id);
                        }
                        self.fetching.remove(&key);
                        self.downloading.remove(&key);
                        self.removing.remove(&key);
                        self.no_release.remove(&key);
                        if let Some(page) = self.page.as_mut().filter(|p| p.id == key) {
                            page.receipt = if receipt_saved { github::versions::load_receipt(&pkg_id) } else { None };
                            page.protected_update = github::versions::protected_update(&pkg_id);
                            page.confirm_version = None;
                        }
                        self.asked.insert(pkg_id);
                        if key != SHEET_KEY {
                            self.asked.insert(key.clone());
                        } else {
                            self.sheet_busy = false;
                            self.sheet_no_release = None;
                            self.address.clear();
                            if self.sheet_open {
                                self.hide_sheet(0.0);
                            }
                        }
                        self.message.clear();
                        self.rebuild_catalog();
                        if !receipt_saved { self.tell("Installed; source receipt unavailable"); }
                    }
                    github::InstallOutcome::Uninstalled { key, pkg_id } => {
                        self.fetching.remove(&key);
                        self.downloading.remove(&key);
                        self.removing.remove(&key);
                        self.asked.remove(&key);
                        self.asked.remove(&pkg_id);
                        self.landed.remove(&key);
                        self.message.clear();
                        if self.page.as_ref().is_some_and(|p| p.id == key) {
                            self.close_page(0.0);
                        }
                        self.rebuild_catalog();
                    }
                    github::InstallOutcome::NoRelease { key, repo, reason } => {
                        self.fetching.remove(&key);
                        self.downloading.remove(&key);
                        self.removing.remove(&key);
                        self.message = reason;
                        if key == SHEET_KEY {
                            self.sheet_busy = false;
                            self.sheet_no_release = Some(repo);
                        } else {
                            self.no_release.insert(key.clone());
                            if self.page.as_ref().is_none_or(|p| p.id != key) {
                                self.inspect(&key);
                            }
                        }
                    }
                    github::InstallOutcome::Error { key, message } => {
                        self.fetching.remove(&key);
                        self.downloading.remove(&key);
                        self.removing.remove(&key);
                        if key == SHEET_KEY {
                            self.sheet_busy = false;
                        }
                        if let Some(page) = self.page.as_mut().filter(|page| page.id == key) {
                            if let Some(entry) = self.entries.iter().find(|entry| entry.key == key) {
                                page.receipt = github::versions::load_receipt(&entry.id);
                                page.protected_update = github::versions::protected_update(&entry.id);
                            }
                        }
                        self.message = message;
                    }
                },
            }
        }
        changed
    }

    /// The Store has the screen again, or the applications on the handset changed.
    fn enter(&mut self) {
        self.rebuild_catalog();
        let path = "/tmp/.faceplate-suggestion";
        if let Ok(id) = fs::read_to_string(path) {
            let _ = fs::remove_file(path);
            // (8 Dec: Home's tiles Browser, Camera and Messages open their page here even where a
            // first version of one is installed, as the owner asked "just to test it")
            self.suggestion = self
                .entries
                .iter()
                .find(|entry| entry.key == id || (!entry.installed && entry.id == id))
                .cloned();
        }
        if self.suggestion.is_some() {
            self.typing = None;
            self.page = None;
            self.suggested = Some(Instant::now());
        }
        self.mark_build();
    }

    /// What was asked for and is on the handset now has arrived: its fetch is over, and the
    /// fill lets go, the check mark draws itself and the picture takes its ink from this moment.
    /// (Asking, fetching and landing go by the catalogue's name, `key`: an application may
    /// arrive under a name of its own.)
    fn arrivals(&mut self) {
        let here: Vec<(String, String)> = self
            .entries
            .iter()
            .filter(|e| e.installed && (self.asked.contains(&e.key) || self.asked.contains(&e.id)))
            .map(|e| (e.key.clone(), e.id.clone()))
            .collect();
        // an application installed (store.js: as its bar is full)
        if !here.is_empty() {
            fp::feel::haptic("success");
        }
        for (key, id) in here {
            self.asked.remove(&key);
            self.asked.remove(&id);
            self.fetching.remove(&key);
            self.downloading.remove(&key);
            // a game goes to the Arcade (round 25); the Arcade holds it from here
            if let Some(game) = self.entries.iter().find(|e| e.key == key && e.game()) {
                let was = self.notice.take().map(|(_, _, n)| n);
                self.notice = Some((game.title.clone(), "is in the Arcade".into(), parts::Dropping::new(NOTICE, was, Instant::now())));
            }
            self.landed.insert(key, Instant::now());
        }
    }

    /// Another application has the screen: a bar that was filling is back at rest (unless a
    /// direct GitHub download/install is running in the background). What was asked for is
    /// remembered, so its arrival is shown when the Store is seen again.
    fn leave(&mut self) {
        self.suggestion = None;
        self.suggested = None;
        self.fetching.retain(|k, _| self.downloading.contains_key(k) || self.removing.contains(k));
        self.down = None;
        self.pressed = None;
        self.held.cancel();
        // (a key held as the Store went behind, Ask the agent among them, is at rest when the
        // Store is seen again)
        self.presses.clear();
        self.on_keys = false;
        self.keyboard.cancel_emoji_touch();
    }

    /// What the list shows: the search's finds, or the chosen kind; on Studio's first page the
    /// three most fetched and then every application of the kind its switch has chosen.
    fn results(&self) -> Vec<&Entry> {
        if self.mix_page() {
            return self.mix_rows().0;
        }
        let (list, ranked) = catalogue::shown(&self.entries, &self.query, self.kind);
        // (Studio's Top ranks by how often each was fetched, as the design's does)
        if ranked && studio_on() { catalogue::by_fetched(list) } else { list }
    }

    /// The bars carry their place (Top, not searching).
    fn ranked(&self) -> bool {
        !self.mix_page() && catalogue::shown(&self.entries, &self.query, self.kind).1
    }

    // ---------------------------------------------------------------- Studio's first page (mix)

    /// (9 Dec, store.js `alt('mix')`) In Studio the first page is mix: its head has the figure
    /// while no list is opened from it (searching too).
    fn mix(&self) -> bool {
        studio_on() && self.drill.is_none()
    }

    /// The first page's own parts are shown: it is the first page and nothing is searched for.
    fn mix_page(&self) -> bool {
        self.mix() && self.query.trim().is_empty()
    }

    /// The rows of the first page: the switch's kind's most fetched (three) and then every
    /// application of that kind, the most fetched first (faceplate 8332971: the switch at the top
    /// chooses both); and how many of them are the most fetched.
    fn mix_rows(&self) -> (Vec<&Entry>, usize) {
        let shown = self.mix_kind();
        let n = shown.len().min(studio::MOST);
        (shown.iter().take(n).copied().chain(shown.iter().copied()).collect(), n)
    }

    /// Every application of the switch's kind, the most fetched first (All: the Store's own).
    fn mix_kind(&self) -> Vec<&Entry> {
        let kind = match self.kind2 {
            1 => Some(catalogue::Kind::Games),
            2 => Some(catalogue::Kind::Tools),
            3 => Some(catalogue::Kind::Media),
            _ => None,
        };
        catalogue::by_fetched(self.entries.iter().filter(|e| !e.mine() && kind.is_none_or(|k| e.kind == Some(k))).collect())
    }

    fn mix_layout(&self) -> studio::Mix {
        studio::mix(self.mix_rows().1)
    }

    /// Where the search field stands in Studio: under the figure on the first page.
    fn field_top(&self) -> f32 {
        studio::FIELD_TOP // (9 Dec: mix has no figure any more)
    }

    /// Where the rows of a list begin in Studio (a search, or a list opened from the first page,
    /// under its line back).
    fn list_top(&self) -> f32 {
        // (9 Dec, night, the owner: "the results should have the same top padding as the All, Games,
        // Tools, Media switch") a search's results stand where the switch stands, 12 under the field
        let under = if self.query.trim().is_empty() { studio::BELOW_FIELD } else { studio::SWITCH_UNDER_FIELD };
        let top = self.field_top() + fp::studio::FIELD_H + under;
        if self.drill.is_some() && self.query.trim().is_empty() { top + studio::BACK_H } else { top }
    }

    /// Open a list from the first page (Top or Mine), or go back to it (None).
    fn drill_to(&mut self, to: Option<usize>) {
        fp::feel::haptic("tick");
        self.drill = to;
        self.kind = to.unwrap_or(catalogue::TOP);
        self.scroll = 0.0;
        self.list.set(0.0);
        self.mark_build();
    }

    /// The entry whose page is open.
    fn page_entry(&self) -> Option<&Entry> {
        let id = &self.page.as_ref()?.id;
        self.entries.iter().find(|e| &e.key == id)
    }

    /// The page takes the touches: it is open or coming, not on its way out.
    fn on_page(&self) -> bool {
        self.page.as_ref().is_some_and(|p| !p.leaving)
    }

    /// Nothing matches what is typed: the row that offers to have it built is shown.
    fn offers_build(&self) -> bool {
        !self.query.trim().is_empty() && self.results().is_empty()
    }

    /// The build bar's film starts when the bar appears and again when the words change (the
    /// reference draws the bar anew on every input).
    fn mark_build(&mut self) {
        let q = self.query.trim().to_lowercase();
        self.building = match (self.offers_build(), self.building) {
            (false, _) => None,
            (true, Some(at)) if self.built_for == q => Some(at),
            _ => Some(Instant::now()),
        };
        self.built_for = q;
    }

    fn state(&self, entry: &Entry) -> KeyState {
        KeyState::of(entry.installed, self.fetching.contains_key(&entry.key), self.landed.get(&entry.key).map(|at| since(*at)))
    }

    // ---------------------------------------------------------------- where things stand

    /// The foot of the screen's own parts: over the bottom safe area, or over the keyboard.
    fn foot(&self) -> f32 {
        let floor = if self.typing.is_some() { keyboard::TOP as f32 / fp::SCALE } else { H };
        floor - screen().safe_bottom
    }

    /// How far the keyboard is up, 0 to 1.
    fn up(&self) -> f32 {
        if self.typing.is_some() || self.keyboard.moving() { self.keyboard.up() } else { 0.0 }
    }

    /// The top and the height of the key that adds an application. It follows the keyboard
    /// like every key at the foot of a screen (the design's "key and keyboard, corrected", 2
    /// December): its height is a function of the keyboard's place, worked out in the same
    /// frame, and it ends 8 above the keyboard. No movement of its own.
    fn add_key(&self) -> (f32, f32) {
        let up = self.up();
        if studio_on() {
            // Studio's dark key: 63 high, 12 over the edge; over the keyboard 8, a control high
            return studio::add_key(up);
        }
        let h = keyboard::key_height(Self::key_h(), up);
        (H - keyboard::HEIGHT * up - keyboard::foot(up) - h, h)
    }

    /// Where the window of the list begins and ends.
    fn window(&self) -> (f32, f32) {
        if studio_on() {
            // in Studio the head scrolls with the list: the whole page, down to 5 over the key
            return (0.0, self.add_key().0 - studio::FADE_GAP);
        }
        (head().2, self.add_key().0 - layout::SEAM)
    }

    /// How far the page has been scrolled, on whole device pixels, as it is drawn.
    fn lift(&self) -> f32 {
        fp::snap(self.scroll)
    }


    /// The deck of a page: its top, Get's width, and where the agent's square key begins
    /// (`.st-get`: Get across what is left of the square, a seam apart).
    fn page_deck(&self) -> (f32, f32, f32) {
        let h = Self::key_h();
        let get_w = FULL - layout::SEAM - h;
        (self.foot() - h, get_w, layout::MARGIN + get_w + layout::SEAM)
    }

    /// The window of what scrolls on a page: under the bar of its back key, over its deck.
    fn page_window(&self) -> (f32, f32) {
        (page_top(), self.page_deck().0 - layout::SEAM)
    }

    fn page_most_scroll(&self) -> f32 {
        let (top, foot) = self.page_window();
        self.page.as_ref().map_or(0.0, |p| (p.content + layout::STACK_LG - (foot - top)).max(0.0))
    }

    fn page_hit(&self, x: f32, y: f32) -> Target {
        if parts::back_hit(x, y) {
            return Target::PageBack;
        }
        let (deck, get_w, ask_x) = self.page_deck();
        if (deck..deck + Self::key_h()).contains(&y) {
            if (layout::MARGIN..layout::MARGIN + get_w).contains(&x) {
                return Target::PageGet;
            }
            if (ask_x..layout::MARGIN + FULL).contains(&x) {
                return Target::PageAsk;
            }
        }
        // the strip at the left edge draws the page back (os/pane.js, the grip; a tenth of the
        // width, iOS's, since 9 Dec: fp::back::edge)
        if x < fp::back::edge() {
            return Target::PageGrip;
        }
        let (top, foot) = self.page_window();
        if (top..foot).contains(&y) && (layout::MARGIN..layout::MARGIN + FULL).contains(&x) {
            if let Some(page) = self.page.as_ref() {
                let doc_y = y + page.scroll;
                for &(target, y0, y1) in page.action_bands.borrow().iter() {
                    if (y0..y1).contains(&doc_y) {
                        return target;
                    }
                }
            }
        }
        Target::PageBody
    }

    fn rows(&self) -> usize {
        if self.offers_build() { 1 } else { self.results().len() }
    }

    fn most_scroll(&self) -> f32 {
        let (top, foot) = self.window();
        let n = self.rows() as f32;
        if studio_on() {
            // under the last row (on the first page at least under the switch, when its kind has
            // none) 24 of the page
            let rows = self.rows();
            let last = if rows > 0 { self.row_top(rows - 1) + self.lift() + studio::ROW_H } else { self.list_top() };
            let switch = if self.mix_page() { self.mix_layout().switch + studio::SWITCH_H } else { 0.0 };
            let end = last.max(switch) + studio::MIX_FOOT;
            let _ = n;
            return (end - foot).max(0.0);
        }
        let content = n * row_h() + (n - 1.0).max(0.0) * layout::SEAM + LIST_FOOT;
        (content - (foot - top)).max(0.0)
    }

    fn row_top(&self, i: usize) -> f32 {
        if studio_on() {
            let pitch = studio::ROW_H + studio::GAP;
            if self.mix_page() {
                let (m, most) = (self.mix_layout(), self.mix_rows().1);
                let at = if i < most { m.most + i as f32 * pitch } else { m.list + (i - most) as f32 * pitch };
                return at - self.lift();
            }
            return self.list_top() + i as f32 * pitch - self.lift();
        }
        // (at the list's offset on whole device pixels, as it is drawn)
        self.window().0 + i as f32 * (row_h() + layout::SEAM) - fp::snap(self.scroll)
    }

    fn key_h() -> f32 {
        fp::look().key
    }

    /// How high the sheet's parts stand together, and how far it travels to be gone.
    fn sheet_travel(&self) -> f32 {
        if studio_on() {
            // (Studio) the card, 12 over the foot, and 8 beyond
            return studio::CARD_H + studio::CARD_GAP + SHEET_BEYOND;
        }
        let note = if self.message.is_empty() { 0.0 } else { space::S4 + fp::t().caption.line };
        let stack = GRAB.1 + space::S4 + layout::SEAM_TIGHT + size::CONTROL_LG + note + layout::SEAM_TIGHT + Self::key_h();
        stack + screen().safe_bottom.max(layout::MARGIN) + SHEET_BEYOND
    }

    /// The tops of the sheet's grab line, its field and its key, as it stands now.
    fn sheet_parts(&self) -> (f32, f32, f32) {
        let note = if self.message.is_empty() { 0.0 } else { space::S4 + fp::t().caption.line };
        let key = self.foot() + self.sheet.value - Self::key_h();
        let field = key - layout::SEAM_TIGHT - note - size::CONTROL_LG;
        (field - layout::SEAM_TIGHT - space::S4 - GRAB.1, field, key)
    }

    /// (Studio) The top of the card of Add an app as it stands now: 12 over the keyboard's top
    /// edge while the keyboard is up or on its way (it rides on it), 12 over the screen's foot
    /// when it is down; lower by the way it has still to come.
    fn card_top(&self) -> f32 {
        let floor = if self.typing.is_some() || self.keyboard.moving() { self.keyboard.top().min(H) } else { H };
        studio::card_top(floor) + self.sheet.value
    }

    /// The two keys of an application that is not built yet: asking the agent across three
    /// columns, and removing the suggestion in the fourth.
    fn suggestion_keys(&self) -> (f32, f32, f32, f32) {
        let u = tokens::module(screen().width, layout::COLS_COMPACT);
        let wide = 3.0 * u + 2.0 * layout::SEAM;
        (self.foot() - Self::key_h(), layout::MARGIN, wide, layout::MARGIN + wide + layout::SEAM)
    }

    fn hit(&self, x: f32, y: f32) -> Target {
        let across = (layout::MARGIN..layout::MARGIN + FULL).contains(&x);
        if self.suggestion.is_some() && studio_on() {
            // Build with Violet, and under it Take it off Home: 8 in, across
            let (tops, _, _) = studio::ask_layout(2);
            if !(8.0..352.0).contains(&x) {
                return Target::Nothing;
            }
            return match tops.iter().position(|&t| (t..t + studio::KEY_H).contains(&y)) {
                Some(0) => Target::Ask,
                Some(_) => Target::Dismiss,
                None => Target::Nothing,
            };
        }
        if self.suggestion.is_some() {
            let (top, ask_x, ask_w, drop_x) = self.suggestion_keys();
            if !(top..top + Self::key_h()).contains(&y) {
                return Target::Nothing;
            }
            return if (ask_x..ask_x + ask_w).contains(&x) {
                Target::Ask
            } else if (drop_x..layout::MARGIN + FULL).contains(&x) {
                Target::Dismiss
            } else {
                Target::Nothing
            };
        }
        if self.sheet_open && studio_on() {
            // (Studio) the card: its field (and the clear disc in it), Add app, Cancel; round it the scrim
            let top = self.card_top();
            if !(studio::X..studio::X + studio::W).contains(&x) || y < top - 20.0 || y >= top + studio::CARD_H {
                return Target::Scrim;
            }
            let on = |(kx, ky, kw, kh): (f32, f32, f32, f32)| (kx..kx + kw).contains(&x) && (ky..ky + kh).contains(&y);
            return if !self.address.is_empty() && studio::card_clear_hit(top, x, y) {
                Target::SheetClear
            } else if on(studio::card_field(top)) {
                Target::SheetField
            } else if on(studio::card_key(top, 0)) {
                Target::SheetKey
            } else if on(studio::card_key(top, 1)) {
                Target::SheetCancel
            } else {
                Target::Sheet
            };
        }
        if self.sheet_open {
            let (grab, field, key) = self.sheet_parts();
            return if !across || y < grab - space::S8 || y >= key + Self::key_h() {
                Target::Scrim
            } else if (field..field + size::CONTROL_LG).contains(&y) {
                Target::SheetField
            } else if y >= key {
                Target::SheetKey
            } else {
                Target::Sheet
            };
        }
        if self.on_page() {
            return self.page_hit(x, y);
        }
        if studio_on() {
            return self.studio_hit(x, y);
        }
        let (field, kinds, _) = head();
        let (top, foot) = self.window();
        let (add_top, add_h) = self.add_key();
        if !across {
            return Target::Nothing;
        }
        if (field..field + size::CONTROL_MD).contains(&y) {
            return if !self.query.is_empty() && parts::search_clear_hit(x, layout::MARGIN, FULL) { Target::Clear } else { Target::Search };
        }
        if (kinds..kinds + size::CONTROL_MD).contains(&y) {
            return Target::Kind(parts::segment_at(x, layout::MARGIN, FULL, KINDS.len()));
        }
        if y >= add_top && y < add_top + add_h {
            return Target::Add;
        }
        if y < top || y >= foot {
            return Target::Nothing;
        }
        let pitch = row_h() + layout::SEAM;
        let within = y - top + self.scroll;
        let i = (within / pitch) as usize;
        if within - i as f32 * pitch >= row_h() || i >= self.rows() {
            return Target::List;
        }
        if self.offers_build() {
            return Target::Build;
        }
        // the key's target reaches 12 beyond it: the whole end of the row
        if x >= layout::MARGIN + FULL - SQUARE - 2.0 * BETWEEN { Target::RowKey(i) } else { Target::Row(i) }
    }

    /// What a touch at (x, y) is on in Studio, where the head scrolls with the list.
    fn studio_hit(&self, x: f32, y: f32) -> Target {
        let (_, foot) = self.window();
        let (add_top, add_h) = self.add_key();
        if !(studio::X..studio::X + studio::W).contains(&x) {
            return Target::Nothing;
        }
        if (add_top..add_top + add_h).contains(&y) {
            return Target::Add;
        }
        if y >= foot {
            return Target::Nothing;
        }
        let lift = self.lift();
        let field = self.field_top() - lift;
        if (field..field + fp::studio::FIELD_H).contains(&y) {
            return if !self.query.is_empty() && x >= studio::X + studio::W - 48.0 { Target::Clear } else { Target::Search };
        }
        if self.mix_page() {
            let m = self.mix_layout();
            if (m.yours - lift..m.yours - lift + studio::YOURS_H).contains(&y) {
                return Target::Yours;
            }
            if studio::see_all_hit(x, y, m.most_name - lift) {
                return Target::SeeAll;
            }
            if (m.switch - lift..m.switch - lift + studio::SWITCH_H).contains(&y) {
                return Target::Switch(studio::switch_at(x));
            }
        } else if self.drill.is_some() && self.query.trim().is_empty() {
            let back = self.list_top() - studio::BACK_H - lift;
            if (back - 12.0..back + studio::LINE + 8.0).contains(&y) && x < studio::X + studio::W / 2.0 {
                return Target::Back;
            }
        }
        let Some(i) = (0..self.rows()).find(|&i| {
            let top = self.row_top(i);
            (top..top + studio::ROW_H).contains(&y)
        }) else {
            return Target::List;
        };
        if self.offers_build() {
            return Target::Build;
        }
        // the capsule's target reaches 12 beyond it: the whole end of the row
        let word = self.results().get(i).map_or("Open", |e| if e.mine() { if e.installed { "Open" } else { "Add" } } else { studio_word(self.state(e)).0 });
        if x >= studio::X + studio::W - studio::PILL_END - studio::pill_reach(word) - BETWEEN { Target::RowKey(i) } else { Target::Row(i) }
    }

    // ---------------------------------------------------------------- what a touch does

    fn ask(&mut self, request: &str) -> bool {
        match fp::ask_agent(request) {
            Ok(()) => true,
            Err(_) => {
                self.tell("Couldn’t open the agent");
                false
            }
        }
    }

    fn open(&mut self, id: &str) {
        let _ = violet::sys(&format!("set home.restore {id}"));
        if fp::request_open(id).is_err() {
            self.tell("Couldn’t open this application")
        }
    }

    fn ask_agent_for(&mut self, entry: &Entry) {
        let prompt = match entry.from.as_deref().and_then(github::normalize_repo) {
            Some(repo) => format!("Build and install the VioletOS app at github.com/{repo}"),
            None => format!("Find or build the {} application for this phone", entry.title),
        };
        if self.ask(&prompt) {
            self.asked.insert(entry.key.clone());
        } else {
            self.fetching.remove(&entry.key);
        }
    }

    fn known_branch(&self, repo: &str) -> Option<String> {
        self.remote
            .iter()
            .find(|r| r.full_name.eq_ignore_ascii_case(repo))
            .map(|r| r.default_branch.clone())
    }

    /// Fetch an application that is not on the handset: attempt direct GitHub Release ELF
    /// (or Python `main.py`) download + `install-app` when it has a GitHub repo, otherwise
    /// hand off to the Agent.
    fn fetch(&mut self, entry: &Entry) {
        if entry.installed || self.fetching.contains_key(&entry.key) {
            return;
        }
        fp::feel::haptic("press");
        if self.no_release.contains(&entry.key) {
            self.fetching.insert(entry.key.clone(), Instant::now());
            self.ask_agent_for(entry);
            return;
        }
        if let Some(repo) = entry.from.as_deref().and_then(github::normalize_repo) {
            let branch = self.known_branch(&repo);
            self.fetching.insert(entry.key.clone(), Instant::now());
            self.downloading.insert(entry.key.clone(), github::InstallStage::Checking);
            github::spawn_install(
                self.worker_tx.clone(),
                entry.key.clone(),
                repo,
                Some(entry.id.clone()),
                Some(entry.title.clone()),
                branch,
            );
            return;
        }
        self.fetching.insert(entry.key.clone(), Instant::now());
        self.ask_agent_for(entry);
    }

    /// Update an already installed non-built-in app from its GitHub repository without removing its `/data`.
    fn update_installed(&mut self, entry: &Entry) {
        if !entry.installed || !entry.removable || self.fetching.contains_key(&entry.key) {
            return;
        }
        let Some(repo) = self.page_repo(entry) else { return };
        if self.page.as_ref().is_some_and(|p| p.protected_update) {
            self.tell("This release supports fresh installs only");
            return;
        }
        fp::feel::haptic("press");
        self.fetching.insert(entry.key.clone(), Instant::now());
        self.downloading.insert(entry.key.clone(), github::InstallStage::Checking);
        let branch = self.known_branch(&repo);
        github::spawn_update(
            self.worker_tx.clone(),
            entry.key.clone(),
            repo,
            Some(entry.id.clone()),
            Some(entry.title.clone()),
            branch,
        );
    }

    /// Remove a Store/Agent-installed app from `APPSTORE`.
    fn remove_installed(&mut self, entry: &Entry) {
        if !entry.installed || !entry.removable || self.fetching.contains_key(&entry.key) {
            return;
        }
        fp::feel::haptic("commit");
        self.fetching.insert(entry.key.clone(), Instant::now());
        self.removing.insert(entry.key.clone());
        github::spawn_uninstall(self.worker_tx.clone(), entry.key.clone(), entry.id.clone());
    }

    /// Open the page of one application: it comes in from the right on the glide (round 27).
    fn inspect(&mut self, id: &str) {
        if self.page.as_ref().is_some_and(|p| !p.leaving) {
            return;
        }
        self.typing = None;
        let from = self.page.as_ref().map_or(W, |p| p.at.value);
        let mut page = Page::new(id, from);
        if let Some(entry) = self.entries.iter().find(|e| e.key == id && e.installed && e.removable) {
            page.receipt = github::versions::load_receipt(&entry.id);
            page.protected_update = github::versions::protected_update(&entry.id);
        }
        self.page = Some(page);
    }

    fn page_repo(&self, entry: &Entry) -> Option<String> {
        entry.from.as_deref().and_then(github::normalize_repo).or_else(|| {
            self.page.as_ref().filter(|p| p.id == entry.key)
                .and_then(|p| p.receipt.as_ref()).map(|receipt| receipt.repo.clone())
        })
    }

    fn browse_versions(&mut self, entry: &Entry) {
        if entry.built_in || self.fetching.contains_key(&entry.key) { return; }
        let Some(repo) = self.page_repo(entry) else { return; };
        let Some(page) = self.page.as_mut() else { return; };
        if page.versions_loading { return; }
        page.confirm_version = None;
        if matches!(page.versions, Some(Ok(_))) {
            page.versions = None;
            return;
        }
        page.versions_loading = true;
        page.versions = None;
        github::spawn_versions(self.worker_tx.clone(), entry.key.clone(), repo, entry.id.clone());
    }

    fn select_version(&mut self, entry: &Entry, at: usize) {
        if entry.built_in || self.fetching.contains_key(&entry.key) { return; }
        let Some(repo) = self.page_repo(entry) else { return; };
        let Some(page) = self.page.as_mut() else { return; };
        if entry.installed && (!entry.removable || page.protected_update) {
            return;
        }
        let Some(version) = page.versions.as_ref().and_then(|r| r.as_ref().ok()).and_then(|v| v.get(at)).cloned() else { return; };
        if repo != version.repo { return; }
        if page.confirm_version != Some(at) {
            page.confirm_version = Some(at);
            fp::feel::haptic("tick");
            return;
        }
        page.confirm_version = None;
        self.fetching.insert(entry.key.clone(), Instant::now());
        self.downloading.insert(entry.key.clone(), github::InstallStage::Checking);
        github::spawn_version_install(
            self.worker_tx.clone(), entry.key.clone(), entry.id.clone(),
            entry.title.clone(), entry.installed, version,
        );
    }

    /// Send the page away to the right, with the speed of the finger that drew it back if one did.
    fn close_page(&mut self, velocity: f32) {
        if let Some(page) = self.page.as_mut() {
            page.leaving = true;
            page.send(W, velocity);
        }
    }

    fn show_sheet(&mut self) {
        self.address.clear();
        self.message.clear();
        self.sheet_busy = false;
        self.sheet_no_release = None;
        self.sheet_open = true;
        self.sheet_shown = true;
        if studio_on() {
            self.card_at = Some(Instant::now());
            // (Studio) the card comes with the keyboard, its field typed in at once (store.js
            // `addSheet` focuses it), and rides on the keyboard
            self.typing = Some(Field::Address);
            self.keyboard = Keyboard::with_action("done");
        }
        // round 27: the sheet rises on the one glide (tau 0.085 s), never past its place
        self.sheet.set(self.sheet_travel());
        self.sheet.to(0.0, true, 0.0, Instant::now());
    }

    fn hide_sheet(&mut self, velocity: f32) {
        self.sheet_open = false;
        self.sheet_no_release = None;
        if self.typing == Some(Field::Address) {
            self.typing = None;
        }
        // closing (0.32 s); let go, it leaves at the finger's speed, whichever way it went
        self.sheet.release(self.sheet_travel(), false, velocity, Instant::now());
    }

    /// Try direct GitHub Release install for `owner/repo`, or hand off to the Agent when no
    /// release binary exists.
    fn hand_over(&mut self) {
        if self.sheet_busy {
            return;
        }
        if let Some(repo) = self.sheet_no_release.take() {
            if self.ask(&format!("Build and install the VioletOS app at github.com/{repo}")) {
                self.address.clear();
                self.hide_sheet(0.0);
            }
            return;
        }
        let Some(repo) = repository(&self.address) else {
            self.message = "Enter a GitHub owner and repository".into();
            return;
        };
        let branch = self.known_branch(&repo);
        self.message.clear();
        self.typing = None;
        self.sheet_busy = true;
        self.downloading.insert(SHEET_KEY.into(), github::InstallStage::Checking);
        github::spawn_install(self.worker_tx.clone(), SHEET_KEY.into(), repo, None, None, branch);
    }

    fn input(&mut self, key: Key) {
        let Some(field) = self.typing else { return };
        if self.keyboard.emoji_search_input(key) { return; }
        if key == Key::Go {
            // "search" and "done" both put the keyboard away; the sheet's own key hands over
            self.typing = None;
            return;
        }
        let text = match field {
            Field::Search => &mut self.query,
            Field::Address => &mut self.address,
        };
        if self.keyboard.press(key, text, 256) {
            if field == Field::Search {
                self.scroll = 0.0;
                self.list.set(0.0);
                self.mark_build();
            } else {
                self.sheet_no_release = None;
                self.message.clear();
            }
        }
    }

    fn tap(&mut self, target: Target) {
        self.message.clear();
        if !matches!(target, Target::PageVersion(_)) {
            if let Some(page) = &mut self.page { page.confirm_version = None; }
        }
        // a touch anywhere else on the screen takes the caret out of the search field
        if self.typing == Some(Field::Search) && !matches!(target, Target::Search | Target::Clear) {
            self.typing = None;
        }
        if target != Target::PageRemove {
            if let Some(page) = self.page.as_mut() {
                page.confirm_remove = false;
            }
        }
        match target {
            Target::Search | Target::Clear => {
                if target == Target::Clear {
                    self.query.clear();
                    self.scroll = 0.0;
            self.list.set(0.0);
                    self.mark_build();
                }
                if self.typing != Some(Field::Search) {
                    self.typing = Some(Field::Search);
                    self.keyboard = Keyboard::with_action("search");
                }
            }
            Target::Add => self.show_sheet(),
            Target::Build => {
                // handing words to the agent (the system's offer bar)
                fp::feel::haptic("press");
                let request = format!("Build {}", self.query.trim());
                self.ask(&request);
            }
            Target::Row(i) | Target::RowKey(i) => {
                let Some(entry) = self.results().get(i).map(|e| (*e).clone()) else { return };
                if entry.mine() {
                    // (8 Dec) yours: its key puts it on Home (Add) or opens it; the row opens its page
                    if matches!(target, Target::RowKey(_)) && !entry.installed {
                        if let Some(at) = mine::index(&entry.id) {
                            mine::State::read().set_home(at, true);
                            fp::feel::haptic("commit");
                            self.entries = catalog(&self.remote);
                        }
                    } else if !mine_page(&entry.id) {
                        self.tell("Couldn’t open My Violet");
                    }
                    return;
                }
                let state = self.state(&entry);
                if matches!(target, Target::RowKey(_)) {
                    if entry.installed {
                        self.open(&entry.id);
                    } else {
                        self.fetch(&entry);
                    }
                } else if entry.installed && state == KeyState::Open && !entry.removable {
                    self.open(&entry.id);
                } else {
                    // anywhere but its key: its page, from the right
                    self.inspect(&entry.key);
                }
            }
            Target::Kind(i) => {
                if i != self.kind {
                    // a choice in the segmented control
                    fp::feel::haptic("tick");
                    self.kind = i;
                    let velocity = self.thumb.velocity;
                    self.thumb.to(i as f32, velocity);
                    self.scroll = 0.0;
                    self.list.set(0.0);
                    self.mark_build();
                }
            }
            Target::Yours => self.drill_to(Some(catalogue::MINE)),
            // (Trending's See all: the switch's kind, or Top under All)
            Target::SeeAll => self.drill_to(Some(if self.kind2 == 0 { catalogue::TOP } else { self.kind2 + 1 })),
            Target::Back => self.drill_to(None),
            Target::Switch(k) => {
                if k != self.kind2 {
                    // a choice in the switch (index's `.sx-seg`)
                    fp::feel::haptic("tick");
                    self.kind2 = k;
                }
            }
            Target::PageBack => self.close_page(0.0),
            Target::PageGet => {
                let Some(entry) = self.page_entry().cloned() else { return };
                if entry.installed {
                    // (a game opens over the Arcade there; the Arcade is its own application)
                    self.open(&entry.id);
                } else {
                    self.fetch(&entry);
                }
            }
            Target::PageAsk => {
                if let Some(entry) = self.page_entry().cloned() {
                    self.ask(&format!("Tell me about {}", entry.title));
                }
            }
            Target::PageUpdate => {
                if let Some(entry) = self.page_entry().cloned() {
                    self.update_installed(&entry);
                }
            }
            Target::PageVersions => {
                if let Some(entry) = self.page_entry().cloned() { self.browse_versions(&entry); }
            }
            Target::PageVersion(at) => {
                if let Some(entry) = self.page_entry().cloned() { self.select_version(&entry, at); }
            }
            Target::PageRemove => {
                let Some(entry) = self.page_entry().cloned() else { return };
                if !entry.installed || !entry.removable || self.fetching.contains_key(&entry.key) {
                    return;
                }
                let armed = self.page.as_ref().is_some_and(|p| p.confirm_remove);
                if armed {
                    if let Some(page) = self.page.as_mut() {
                        page.confirm_remove = false;
                    }
                    self.remove_installed(&entry);
                } else if let Some(page) = self.page.as_mut() {
                    fp::feel::haptic("tick");
                    page.confirm_remove = true;
                }
            }
            Target::PageGrip | Target::PageBody => {}
            Target::SheetField => {
                if !self.sheet_busy && self.typing != Some(Field::Address) {
                    self.typing = Some(Field::Address);
                    self.keyboard = Keyboard::with_action("done");
                }
            }
            Target::SheetKey => {
                // (Studio) Add app waits until the address can be right
                if !studio_on() || self.sheet_busy || self.sheet_no_release.is_some() || studio::card_ready(&self.address) {
                    self.hand_over();
                }
            }
            Target::SheetCancel => self.hide_sheet(0.0),
            Target::SheetClear => {
                fp::feel::haptic("tick");
                self.address.clear();
                self.message.clear();
                self.sheet_no_release = None;
                if !self.sheet_busy && self.typing != Some(Field::Address) {
                    self.typing = Some(Field::Address);
                    self.keyboard = Keyboard::with_action("done");
                }
            }
            Target::Scrim => self.hide_sheet(0.0),
            Target::Ask => {
                if let Some(entry) = self.suggestion.clone() {
                    let a = if entry.title.starts_with(['A', 'E', 'I', 'O', 'U']) { "an" } else { "a" };
                    self.ask(&format!("Build {a} {} application", entry.title.to_lowercase()));
                }
            }
            Target::Dismiss => {
                if let Some(entry) = &self.suggestion {
                    // (by the catalogue's name, which Home's tile carries: `suggest-browser`)
                    if fs::write("/tmp/.faceplate-suggestion.dismiss", &entry.key).is_ok() {
                        violet::home();
                    }
                }
            }
            Target::Nothing | Target::List | Target::Sheet => {}
        }
    }

    /// True when the screen needs drawing.
    fn touch(&mut self, kind: u16, px: i32, py: i32) -> bool {
        use device::{TOUCH_DOWN, TOUCH_MOVE, TOUCH_UP};
        // a touch that begins on the keyboard is the keyboard's until it lifts
        if self.typing.is_some() && (self.on_keys || (kind == TOUCH_DOWN && py >= keyboard::TOP)) {
            self.on_keys = kind != TOUCH_UP;
            let context = match self.typing {
                Some(Field::Address) => self.address.clone(),
                _ => self.query.clone(),
            };
            for key in self.keyboard.touch(kind, px, py, &context) {
                self.input(key);
            }
            return true;
        }
        let (x, y) = (px as f32 / fp::SCALE, py as f32 / fp::SCALE);
        let now = Instant::now();
        match kind {
            TOUCH_DOWN => {
                // a quick tap still showing its press is acted on before this touch is taken
                let overtaken = self.held.due(now, true);
                if let Some(target) = overtaken {
                    self.tap(target);
                }
                let target = self.hit(x, y);
                // (in Studio a row is pressed too: its tile a step deeper)
                self.pressed = (matches!(target, Target::RowKey(_) | Target::Build | Target::Add | Target::SheetKey | Target::SheetCancel | Target::Ask | Target::Dismiss | Target::PageBack | Target::PageGet | Target::PageAsk | Target::PageUpdate | Target::PageRemove | Target::PageVersions | Target::PageVersion(_))
                    || (studio_on() && matches!(target, Target::Row(_) | Target::Yours)))
                .then_some(target);
                // only a key that does something answers a touch
                let busy = match target {
                    Target::RowKey(i) => self.results().get(i).is_some_and(|e| self.state(e) == KeyState::Busy),
                    Target::PageGet | Target::PageUpdate | Target::PageRemove | Target::PageVersions | Target::PageVersion(_) => {
                        self.page_entry().is_some_and(|e| self.fetching.contains_key(&e.key) || self.state(e) == KeyState::Busy)
                    }
                    _ => false,
                };
                if busy {
                    self.pressed = None;
                }
                // what is in the list waits until the finger stays still or lifts, as it may be
                // the start of a scroll; a key outside it is pressed at once
                self.pressed = self.held.down(self.pressed, scrolls(target) || page_scrolls(target), now);
                // the strong, accent and square keys are felt as they go down (fp-button)
                if let Some(feel) = self.pressed.and_then(key_feel) {
                    fp::feel::haptic(feel);
                }
                // a list still moving is caught where it is: that touch presses nothing
                let t_us = fp::scroll::stamp(self.stamp, now);
                let (top, foot) = self.window();
                let mut caught = false;
                if scrolls(target) {
                    self.list.resize(foot - top, self.most_scroll());
                    if !self.list.moving() {
                        self.list.set(self.scroll);
                    }
                    caught = self.list.down(y, t_us, now);
                    if caught {
                        self.scroll = self.list.offset();
                        self.held.cancel();
                        self.pressed = None;
                    }
                }
                let (page_top, page_foot) = self.page_window();
                let page_most = self.page_most_scroll();
                let mut from = self.sheet.value;
                let mut resume = None;
                if matches!(target, Target::Sheet | Target::SheetField | Target::SheetKey | Target::SheetCancel | Target::SheetClear) && self.sheet.moving() {
                    // a sheet on its way is caught where it is, so what the finger carries is
                    // what is on the screen
                    resume = Some((self.sheet.target, self.sheet.target <= 0.0));
                    self.sheet.set(from);
                }
                if let Some(page) = self.page.as_mut().filter(|_| page_scrolls(target) || target == Target::PageGrip) {
                    if target == Target::PageGrip && page.at.moving() {
                        // so is a page on its way, by its grip
                        resume = Some((page.at.target, page.at.target <= 0.0));
                        page.at.set(page.at.value);
                    }
                    from = page.at.value;
                    if page_scrolls(target) {
                        // what scrolls on a page is caught as the list is
                        page.list.resize(page_foot - page_top, page_most);
                        if !page.list.moving() {
                            page.list.set(page.scroll);
                        }
                        if page.list.down(y, t_us, now) {
                            page.scroll = page.list.offset();
                            caught = true;
                        }
                    }
                }
                let target = match (caught, target) {
                    (true, t) if page_scrolls(t) => Target::PageBody,
                    (true, _) => Target::List,
                    (false, t) => t,
                };
                let mut trail = springs::Tracker::default();
                trail.start(t_us, x, y);
                self.down = Some(Down { target, x, y, sheet: from, dragged: caught, ox: 0.0, resume, trail });
                self.pressed.is_some() || caught || overtaken.is_some()
            }
            TOUCH_MOVE => {
                let travel = self.sheet_travel();
                let t_us = fp::scroll::stamp(self.stamp, now);
                let Some(down) = self.down.as_mut() else { return false };
                down.trail.add(t_us, x, y);
                // the strip at a page's left edge is drawn across; everything else up and down
                let moved = if down.target == Target::PageGrip { x - down.x } else { y - down.y };
                if !down.dragged && moved.abs() > gesture::SLOP {
                    down.dragged = true;
                    // the slop is taken out: what the finger carries does not jump as it starts
                    down.ox = moved.signum() * gesture::SLOP;
                }
                let away = (x - down.x).hypot(y - down.y) > tokens::press::CANCEL_DISTANCE;
                let mut redraw = false;
                if down.dragged || away {
                    // (a press still held back is forgotten: a scroll presses nothing)
                    self.held.cancel();
                    if self.pressed.take().is_some() {
                        redraw = true;
                    }
                }
                if !down.dragged {
                    // only what scrolls under the finger keeps its samples (not the page's grip)
                    let scrolls = scrolls(down.target);
                    match (down.target, self.page.as_mut()) {
                        (t, Some(page)) if page_scrolls(t) => page.list.sample(y, t_us),
                        (_, _) if scrolls => self.list.sample(y, t_us),
                        _ => {}
                    }
                    return redraw;
                }
                let scrolls = scrolls(down.target);
                match down.target {
                    _ if scrolls => {
                        // the list follows the finger one to one, and gives past its ends
                        self.list.moved(y, t_us);
                        self.scroll = self.list.offset();
                        true
                    }
                    Target::Sheet | Target::SheetField | Target::SheetKey | Target::SheetCancel | Target::SheetClear => {
                        // so does the sheet, downward; upward it resists
                        let to = down.sheet + y - down.y - down.ox;
                        self.sheet.set(if to < 0.0 { springs::rubberband(to, travel) } else { to });
                        true
                    }
                    Target::PageGrip => {
                        // the page follows the finger to the right; to the left of its place it resists
                        let to = down.sheet + x - down.x - down.ox;
                        if let Some(page) = self.page.as_mut() {
                            page.at.set(if to < 0.0 { springs::rubberband(to, W) } else { to });
                        }
                        true
                    }
                    t if page_scrolls(t) => {
                        if let Some(page) = self.page.as_mut() {
                            page.list.moved(y, t_us);
                            page.scroll = page.list.offset();
                        }
                        true
                    }
                    _ => redraw,
                }
            }
            TOUCH_UP => {
                let Some(mut down) = self.down.take() else { return false };
                down.trail.add(fp::scroll::stamp(self.stamp, now), x, y);
                self.pressed = None;
                // a tap lifted within the slop, its press still held back: shown now, for a
                // flash, and acted on once it has been seen (`tick`)
                let tapped = !down.dragged && (x - down.x).hypot(y - down.y) <= gesture::SLOP;
                let flash = match tapped.then(|| self.held.lift(now)) {
                    Some(fp::scroll::Lift::Flash(target)) => Some(target),
                    _ => {
                        self.held.cancel();
                        None
                    }
                };
                if !down.dragged {
                    // caught on its way and let go without moving it: it goes on where it was going
                    match (down.resume, down.target) {
                        (Some((to, opening)), Target::PageGrip) => {
                            if let Some(page) = self.page.as_mut() {
                                page.at.to(to, opening, 0.0, now);
                            }
                        }
                        (Some((to, opening)), _) => self.sheet.to(to, opening, 0.0, now),
                        _ => {}
                    }
                }
                if scrolls(down.target) {
                    // let go: the list goes on, or comes back from past an end
                    self.list.up(fp::scroll::stamp(self.stamp, now), now);
                }
                if let (t, Some(page)) = (down.target, self.page.as_mut()) {
                    if page_scrolls(t) {
                        page.list.up(fp::scroll::stamp(self.stamp, now), now);
                    }
                }
                if !down.dragged {
                    if let Some(target) = flash {
                        self.pressed = Some(target);
                        if let Some(feel) = key_feel(target) {
                            fp::feel::haptic(feel);
                        }
                    } else if tapped {
                        self.tap(down.target);
                    }
                    return true;
                }
                if down.target == Target::PageGrip {
                    // let go: the page leaves on iOS's rule (9 Dec, faceplate interactions.swipeBack,
                    // fp::back: where it is + 0.35 s of its speed and acceleration past half the width)
                    let velocity = down.speed().0;
                    let (gone, thrown) = self.page.as_ref().map_or((false, velocity), |p| fp::back::release(&down.trail, p.at.value / W, W));
                    if gone {
                        // let go far enough: the page goes (pane.js)
                        fp::feel::haptic("tick");
                        self.close_page(thrown);
                    } else if let Some(page) = self.page.as_mut() {
                        page.send(0.0, velocity);
                    }
                }
                if matches!(down.target, Target::Sheet | Target::SheetField | Target::SheetKey | Target::SheetCancel | Target::SheetClear) {
                    // let go: it leaves if where its momentum points is past half its way
                    let velocity = down.speed().1;
                    let travel = self.sheet_travel();
                    if self.sheet.value + springs::project(velocity, gesture::DECELERATION_FAST) > travel * gesture::DISMISS_FRACTION {
                        // flicked away (sheet.js)
                        if velocity.abs() > gesture::FLICK_VELOCITY {
                            fp::feel::haptic("commit");
                        }
                        self.hide_sheet(velocity);
                    } else {
                        // back up at the finger's speed: let go still moving down, it goes on
                        // down with the hand, turns and comes back (spring::Glide::release)
                        self.sheet.release(0.0, true, velocity, Instant::now());
                    }
                }
                true
            }
            _ => false,
        }
    }

    // ---------------------------------------------------------------- time

    /// Move what is on its way. True while anything still moves.
    fn advance(&mut self) -> bool {
        // the instant of the frame to be drawn, on the panel's grid (diag-perf M1)
        let now = violet::frame::time();
        let on = self.typing.is_some();
        if on != self.kb_on {
            if on { self.keyboard.show() } else { self.keyboard.hide() }
            self.kb_on = on;
        }
        self.keyboard.advance(now);
        self.sheet.advance(now);
        if self.sheet_shown && !self.sheet_open && !self.sheet.moving() {
            self.sheet_shown = false;
            self.sheet.set(0.0);
        }
        let landing = self.landed.len();
        self.landed.retain(|_, at| held_ms().is_some() || since(*at) < motion::landing_ms());
        // (an arrival that has landed shows its key's last picture: drawn whole once)
        let landed = self.landed.len() != landing;
        let (top, foot) = self.window();
        self.list.resize(foot - top, self.most_scroll());
        let thrown = self.list.moving();
        if thrown {
            self.list.step(now);
            self.scroll = self.list.offset();
        } else if !self.down.as_ref().is_some_and(|d| d.dragged) {
            self.scroll = self.scroll.clamp(0.0, self.most_scroll());
        }
        // the thumb of the kinds glides to the one chosen
        self.thumb.advance(now, &spring::SNAP, 0.002);
        // the page: on its way in or out, and what scrolls on it
        let (page_top, page_foot) = self.page_window();
        let page_most = self.page_most_scroll();
        let dragging = self.down.as_ref().is_some_and(|d| d.dragged);
        let mut paging = false;
        if let Some(page) = self.page.as_mut() {
            page.at.advance(now);
            page.list.resize(page_foot - page_top, page_most);
            if page.list.moving() {
                page.list.step(now);
                page.scroll = page.list.offset();
            } else if !dragging {
                page.scroll = page.scroll.clamp(0.0, page_most);
            }
            paging = page.at.moving() || page.list.moving();
        }
        if self.page.as_ref().is_some_and(|p| p.leaving && !p.at.moving()) {
            self.page = None;
        }
        // the notice moves only on its way in and out: standing, it asks for no frames
        if let Some((_, _, notice)) = self.notice.as_mut() {
            notice.step(now, held_ms().is_some());
        }
        let gone = self.notice.as_ref().is_some_and(|(_, _, n)| n.gone());
        if gone {
            self.notice = None;
        }
        // (and the frame it has gone in, drawn without it)
        let noticing = gone || self.notice.as_ref().is_some_and(|(_, _, n)| n.moving());
        let clocks = held_ms().is_none() && (!self.fetching.is_empty() || !self.landed.is_empty() || self.building.is_some());
        // (a key on its way down or back, drawn where its spring has it)
        let pressing = self.presses.moving();
        let others = pressing || thrown || paging || noticing || landed || self.thumb.moving() || self.keyboard.moving() || self.sheet.moving();
        // what moves by itself alone: fetches, arrivals, the build film (M5: they drew the
        // whole screen at every frame of the panel); not in the frame something else came to
        // rest in (its last step is drawn whole)
        // (Studio's page of what is not built: the agent's ring turns in its key, the picture
        // draws itself once; only their boxes are drawn again)
        let asking = self.asking();
        self.clocking = !others && self.calm && ((clocks && self.suggestion.is_none()) || asking);
        self.calm = !others;
        others || (clocks && self.suggestion.is_none()) || asking
    }

    /// The page of an application not built yet is shown in Studio and its ring turns; or the
    /// card of Add an app is up with its key ready, the ring in it turning.
    fn asking(&self) -> bool {
        let card = self.sheet_shown && !self.sheet_busy && (self.sheet_no_release.is_some() || studio::card_ready(&self.address));
        (self.suggestion.is_some() || card) && studio_on() && !fp::look().settings.is("reduce", "on")
    }

    /// The ring's time on the page of what is not built (still with reduced motion).
    fn ring_time(&self) -> f64 {
        if fp::look().settings.is("reduce", "on") {
            return 0.0;
        }
        self.suggested.map_or(0.0, |at| at.elapsed().as_secs_f64())
    }

    /// The rows that move by themselves when nothing else does (M5): those of the applications
    /// being fetched or just come (their bar fills, their spinner turns, their check draws
    /// itself), at the screen's width; and the build film's rows when a search found nothing,
    /// only when it has stepped (12 a second). None when something else is on the screen over
    /// the list (a page, the sheet, a notice, the keyboard).
    fn clock_rows(&self) -> Option<Rect> {
        if !self.clocking || self.page.is_some() || self.sheet_shown || self.notice.is_some() || self.typing.is_some() || self.keyboard.moving() {
            return None;
        }
        if self.asking() {
            let (tops, _, middle) = studio::ask_layout(2);
            // (the key the ring turns in, and the picture while it draws itself)
            let mut r = fp::studio::rect(8.0, tops[0], 344.0, studio::KEY_H);
            // (a picture that turns for ever, the globe, plays for as long as it is shown)
            if self.suggested.is_some_and(|at| at.elapsed() < Duration::from_secs(4)) || self.suggestion.as_ref().and_then(|e| fp::marks::film(&e.picture)).is_some_and(|f| f.3) {
                r = r.union(fp::studio::rect(132.0, middle - 48.0, 96.0, 96.0));
            }
            return Some(r);
        }
        let rows = |y0: f32, y1: f32| Rect::new(0, fp::px(y0), violet::W as i32, fp::px(y1));
        let (top, foot) = self.window();
        let mut r = Rect::new(0, 0, 0, 0);
        if self.offers_build() {
            if let Some(at) = self.building.filter(|_| self.film_step() != self.film_drawn.get()) {
                let _ = at;
                let film = parts::offer_film(layout::MARGIN, self.row_top(0));
                r = r.union(Rect::new(0, film.y0, violet::W as i32, film.y1));
            }
        } else {
            for (i, entry) in self.results().iter().enumerate() {
                if self.fetching.contains_key(&entry.key) || self.landed.contains_key(&entry.key) {
                    let y = self.row_top(i);
                    r = r.union(rows(y, y + row_h()));
                }
            }
        }
        Some(r.intersect(rows(top, foot)))
    }

    /// Which frame the build film shows now (12 a second).
    fn film_step(&self) -> usize {
        parts::offer_frame(self.building.map_or(0.0, since) as f64)
    }

    /// How long until the build film steps, when it is all that moves (12 times a second, not
    /// at every frame of the panel: perf-8).
    fn film_wait(&self) -> Option<Duration> {
        if !self.clocking || !self.fetching.is_empty() || !self.landed.is_empty() {
            return None;
        }
        let ms = f64::from(self.building.map(since)?);
        let step = 1000.0 / 12.0;
        Some(Duration::from_secs_f64((((ms / step).floor() + 1.0) * step - ms) / 1000.0 + 0.0002))
    }

    /// How far a key stands down now, held or not (on the spring `press`).
    /// (9 Dec, item 38) How much of its pressed tone a key shows now (`Presses::tone`).
    fn tone(&self, key: Target) -> f32 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (key, "tone").hash(&mut h);
        self.presses.tone(h.finish(), self.pressed == Some(key))
    }

    fn travel(&self, key: Target) -> f32 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        key.hash(&mut h);
        self.presses.travel(h.finish(), self.pressed == Some(key))
    }

    /// The keyboard's own time: delete repeats while it is held, the letter above the finger goes.
    fn tick(&mut self) -> bool {
        // a finger still in the list for long enough shows its press; a quick tap whose press
        // has been seen for its flash is acted on (fp::scroll::Held)
        let now = Instant::now();
        let mut held = false;
        if let Some(target) = self.held.step(now) {
            self.pressed = Some(target);
            if let Some(feel) = key_feel(target) {
                fp::feel::haptic(feel);
            }
            held = true;
        }
        if let Some(target) = self.held.due(now, false) {
            self.pressed = None;
            self.tap(target);
            held = true;
        }
        if self.typing.is_none() {
            return held;
        }
        let (keys, redraw) = self.keyboard.tick();
        let typed = !keys.is_empty();
        for key in keys {
            self.input(key);
        }
        typed || redraw || held
    }

    fn wait(&self) -> Option<Duration> {
        let now = Instant::now();
        let keys = self.keyboard.next_tick().filter(|_| self.typing.is_some()).map(|at| at.saturating_duration_since(now));
        // a notice that stands wakes the screen when it is time for it to go
        let notice = self.notice.as_ref().and_then(|(_, _, n)| n.due(now)).filter(|_| held_ms().is_none());
        let worker = (self.refreshing || !self.downloading.is_empty()
            || self.page.as_ref().is_some_and(|page| page.versions_loading))
            .then_some(Duration::from_millis(60));
        // a press held back in the list, or a quick tap waiting for its flash to be over
        let held = self.held.wait(now);
        [keys, notice, worker, held].into_iter().flatten().min()
    }

    // ---------------------------------------------------------------- drawing

    /// The key of a row: one quiet square in every state; only the picture in it changes.
    /// `drawn` is how much of that picture is drawn, from its left (the check mark draws itself).
    #[allow(clippy::too_many_arguments)]
    fn row_key(&self, cv: &mut Canvas, x: f32, y: f32, state: KeyState, drawn: f32, pressed: bool, spun: f32) {
        let bx = fp::b();
        let fill = if pressed { fp::parts::sunk() } else { bx.key_well };
        fp::plate(cv, fp::bounds(x, y, SQUARE, SQUARE), fill);
        let glyph = size::ICON_SM;
        let (gx, gy) = (x + (SQUARE - glyph) / 2.0, y + (SQUARE - glyph) / 2.0);
        match state.glyph() {
            Some(name) => {
                let clip = cv.clip();
                cv.set_clip(clip.intersect(fp::bounds(gx, gy, glyph * drawn.clamp(0.0, 1.0), glyph)));
                fp::icon(cv, name, gx, gy, glyph, bx.ink_1);
                cv.set_clip(clip);
            }
            None => spinner(cv, x + SQUARE / 2.0, y + SQUARE / 2.0, glyph, motion::spin(spun), bx.ink_1, fill),
        }
    }

    fn draw_rows(&self, cv: &mut Canvas, f: &Typography) {
        let bx = fp::b();
        let (top, foot) = self.window();
        let x = layout::MARGIN;
        let h = row_h();
        let (heading, fine) = (fp::t().heading, fp::t().fine);
        // in Top a bar has its place at the left, in a column of its own (`data-rank`)
        let ranked = self.ranked();
        let place = if ranked { PLACE + BETWEEN } else { 0.0 };
        let picture_x = x + BETWEEN + place;
        let name_x = picture_x + SQUARE + BETWEEN;
        let key_x = x + FULL - BETWEEN - SQUARE;
        let name_w = key_x - BETWEEN - name_x;
        let inset = (SQUARE - size::ICON_LG) / 2.0;
        let outer = cv.clip();
        let window = outer.intersect(fp::bounds(x, top, FULL, foot - top));
        cv.set_clip(window);
        // the list's words move with it by whole device pixels (diag-look)
        let shift = cv.shift_by(-fp::px(fp::snap(self.scroll)));
        if self.offers_build() {
            // a search that found nothing offers to build it (os.offer, the system's bar)
            let frame = self.film_step();
            self.film_drawn.set(frame);
            parts::offer(cv, f, x, self.row_top(0), FULL, "Build", self.query.trim(), frame, false, self.pressed == Some(Target::Build));
        }
        let found = if self.offers_build() { Vec::new() } else { self.results() };
        for (i, entry) in found.iter().enumerate() {
            let y = self.row_top(i);
            if y >= foot || y + h <= top {
                continue;
            }
            let row = fp::bounds(x, y, FULL, h);
            fp::plate(cv, row, bx.key);
            let state = self.state(entry);
            let landing = self.landed.get(&entry.key).map(|at| since(*at));
            // what filled the bar: growing while it is fetched, cut away toward the key when it has come
            let filled = match (self.fetching.get(&entry.key), landing.and_then(motion::wipe)) {
                (Some(began), _) => Some((0.0, motion::fill(since(*began)), 1.0)),
                (None, Some((cut, tone))) => Some((cut, 1.0, tone)),
                _ => None,
            };
            if let Some((from, to, tone)) = filled {
                cv.set_clip(window.intersect(fp::bounds(x + FULL * from, y, FULL * (to - from), h)));
                fp::plate(cv, row, violet::mix(bx.key, bx.level_soft, tone));
                cv.set_clip(window);
            }
            // what is here is told by its picture: full ink, or faint
            let ink = match (entry.installed, landing) {
                (true, Some(ms)) => violet::mix(bx.ink_3, bx.ink_1, motion::tint(ms)),
                (true, None) => bx.ink_1,
                _ => bx.ink_3,
            };
            // an application that has just come plays its picture once (at this size only a
            // picture that has a film of nine dots moves)
            let frame = match (landing, art::small_film(&entry.picture)) {
                (Some(ms), Some((fps, frames))) => motion::film_once(fps, frames.len(), ms as f64),
                _ => 0,
            };
            if ranked {
                let data = fp::t().data;
                f.label_mid(cv, data, &(i + 1).to_string(), x + BETWEEN, x + BETWEEN + PLACE, y + (h - data.line) / 2.0, bx.ink_3);
            }
            picture(cv, &entry.picture, frame, picture_x + inset, y + (h - size::ICON_LG) / 2.0, size::ICON_LG, ink);
            // its name, and under it in fine print who made it (in Top the design's count of
            // fetches stands there; the handset has none, so the name stands alone)
            match catalogue::under_name(entry, ranked) {
                Some(line) => {
                    let name_y = y + (h - heading.line - fine.line) / 2.0;
                    parts::clip(cv, f, heading, &entry.title, name_x, name_y, name_w, bx.ink_1);
                    parts::clip(cv, f, fine, &line, name_x, name_y + heading.line, name_w, bx.ink_2);
                }
                None => parts::clip(cv, f, heading, &entry.title, name_x, y + (h - heading.line) / 2.0, name_w, bx.ink_1),
            }
            let drawn = match (state, landing) {
                (KeyState::Done, Some(ms)) => motion::check(ms),
                _ => 1.0,
            };
            let spun = self.fetching.get(&entry.key).map_or(0.0, |began| since(*began));
            self.row_key(cv, key_x, y + (h - SQUARE) / 2.0, state, drawn, self.pressed == Some(Target::RowKey(i)), spun);
        }
        cv.set_shift_y(shift);
        cv.set_clip(outer);
        parts::round_window(cv, x, top, FULL, foot - top);
    }

    /// (8 Dec) The Store in Studio (owner-store): the page scrolls whole, on under the key at its foot.
    fn draw_studio(&self, cv: &mut Canvas, f: &Typography) {
        fp::studio::page(cv);
        let (_, foot) = self.window();
        let lift = self.lift();
        let outer = cv.clip();
        // (9 Dec, evening, the scroll edge: faceplate 3b48da0) what scrolls runs on under the key at
        // the foot to the screen's bottom edge (never under the keyboard); the key floats over it
        let low = if self.up() > 0.0 { foot } else { H };
        let window = outer.intersect(fp::bounds(0.0, 0.0, W, low));
        cv.set_clip(window);
        // (its words move with it by whole device pixels)
        let shift = cv.shift_by(-fp::px(lift));
        f.label_mid(cv, studio::name_style(), "Store", 0.0, W, studio::NAME_TOP - lift, studio::INK);
        if self.mix() {
            // (9 Dec, mix) the number of applications the Store lists as the page's figure
            // (9 Dec, the owner: "Store mix: I don't want the 20 apps text at the top, just remove that
            // section") no figure: the name alone, as every first page
        }
        let field = self.field_top() - lift;
        studio::search(cv, f, field, "Search applications", &self.query);
        if self.typing == Some(Field::Search) {
            studio::caret(cv, f, field, &self.query);
        }
        if !self.query.is_empty() {
            studio::clear_disc(cv, field);
        }
        if self.mix_page() {
            let m = self.mix_layout();
            let mine: Vec<String> = self.entries.iter().filter(|e| e.mine()).map(|e| e.picture.clone()).collect();
            studio::group(cv, f, "Yours", &mine.len().to_string(), false, m.yours_name - lift);
            studio::yours(cv, f, m.yours - lift, &mine, self.pressed == Some(Target::Yours), |cv, name, x, y| picture(cv, name, 0, x, y, studio::PIC, studio::INK));
            studio::group(cv, f, "Trending", "See all", true, m.most_name - lift);
            studio::switch(cv, f, m.switch - lift, self.kind2);
            studio::group(cv, f, studio::list_name(self.kind2), &self.mix_kind().len().to_string(), false, m.list_name - lift);
        } else if self.drill.is_some() && self.query.trim().is_empty() {
            let name = match self.kind {
                catalogue::MINE => "Yours",
                catalogue::TOP => "Trending",
                k => catalogue::KINDS[k.min(catalogue::KINDS.len() - 1)],
            };
            studio::back(cv, f, self.list_top() - studio::BACK_H - lift, name);
        }
        if self.offers_build() {
            // a search that found nothing offers to build it (os.offer, the system's bar)
            let frame = self.film_step();
            self.film_drawn.set(frame);
            // (9 Dec, night, the owner: "that should be the Build with Violet thing, that's always there
            // when you search something and there are no results") Studio's black key with the agent's
            // ring, as search's Ask Violet: the words it builds from in it
            let _ = frame;
            let style = fp::Style { mono: false, size: 15.0, line: 20.0, weight: 400, tracking_em: 0.0, uppercase: false };
            let words = fp::parts::one_line_text(f, style, &format!("Build with Violet: {}", self.query.trim()), studio::W - 48.0 - 38.0);
            let t = 0.0;
            fp::studio::key(cv, f, studio::X, self.row_top(0), studio::W, 63.0, &words, true, self.pressed == Some(Target::Build), 28.0, |cv, x, top, side, ink| {
                fp::ring::draw(cv, x + side / 2.0, top + side / 2.0, side, fp::ring::Mode::Hand, t, ink);
            });
        } else {
            self.draw_studio_rows(cv, f, low);
        }
        cv.set_shift_y(shift);
        cv.set_clip(outer);
        // the ground under the status band once the page is scrolled, and over the last of what
        // runs under the key, each only while something is under it
        let (head, low) = fp::studio::edges(lift, self.most_scroll());
        fp::studio::head_edge(cv, 0.0, fp::studio::HEAD_EDGE, head);
        fp::studio::foot_edge(cv, self.add_key().0, low);
        if !self.sheet_open {
            let (top, h) = self.add_key();
            studio::plus_key(cv, f, studio::X, top, studio::W, h, "Add an app", self.tone(Target::Add));
        }
    }

    fn draw_studio_rows(&self, cv: &mut Canvas, f: &Typography, foot: f32) {
        let (x, w, h) = (studio::X, studio::W, studio::ROW_H);
        let ranked = self.ranked();
        // (9 Dec) the first page's rows (`.sx-row`): every picture in ink, what it is in the
        // soft ink with the plain tracking, its kind and how often it was fetched
        let mix = self.mix_page();
        // in Top: its place, then its picture's column; otherwise the picture 20 in
        // (9 Dec, the owner: "Most fetched should be Trending, with numbers in front: 1 2 3") on the
        // first page the trending rows carry their place too
        let most_n = if mix { self.mix_rows().1 } else { 0 };
        let column_of = |i: usize| x + if ranked || i < most_n { studio::RANK_X + 22.0 + BETWEEN } else { 20.0 };
        let style = studio::row_style();
        for (i, entry) in self.results().iter().enumerate() {
            let y = self.row_top(i);
            if y >= foot || y + h <= 0.0 {
                continue;
            }
            let pressed = self.pressed == Some(Target::Row(i));
            fp::studio::tile(cv, x, y, w, h, if pressed { fp::studio::PRESSED } else { fp::studio::TILE });
            let landing = self.landed.get(&entry.key).map(|at| since(*at));
            // what filled the row: growing while it is fetched, cut away toward the key when it has come
            let filled = match (self.fetching.get(&entry.key), landing.and_then(motion::wipe)) {
                (Some(began), _) => Some((0.0, motion::fill(since(*began)), 1.0)),
                (None, Some((cut, tone))) => Some((cut, 1.0, tone)),
                _ => None,
            };
            if let Some((from, to, tone)) = filled {
                let clip = cv.clip();
                cv.set_clip(clip.intersect(fp::bounds(x + w * from, y, w * (to - from), h)));
                fp::studio::tile(cv, x, y, w, h, violet::mix(fp::studio::TILE, studio::FILL, tone));
                cv.set_clip(clip);
            }
            let (column, name_x) = (column_of(i), column_of(i) + studio::PIC_COL + BETWEEN);
            if ranked || i < most_n {
                let rank = studio::rank_style();
                f.label(cv, rank, &(i + 1).to_string(), x + studio::RANK_X, y + (h - rank.line) / 2.0 + 0.5, fp::studio::INK);
            }
            // what is here is told by its picture: in ink, or in the tile's grey
            let ink = match (entry.installed, landing) {
                _ if mix => studio::INK,
                (true, Some(ms)) => violet::mix(fp::studio::TILE_INK, fp::studio::INK, motion::tint(ms)),
                (true, None) => fp::studio::INK,
                _ => fp::studio::TILE_INK,
            };
            picture(cv, &entry.picture, 0, column + (studio::PIC_COL - studio::PIC) / 2.0, y + (h - studio::PIC) / 2.0, studio::PIC, ink);
            let state = self.state(entry);
            // (yours: Add puts it on Home, Open in black when it is there)
            let (word, dark) = if entry.mine() { if entry.installed { ("Open", true) } else { ("Add", false) } } else { studio_word(state) };
            let pill_y = y + (h - studio::PILL_H) / 2.0;
            let left = studio::pill(cv, f, x + w - studio::PILL_END, pill_y, word, dark, self.pressed == Some(Target::RowKey(i)));
            if state == KeyState::Busy {
                let spun = self.fetching.get(&entry.key).map_or(0.0, |began| since(*began));
                let cx = (left + x + w - studio::PILL_END) / 2.0;
                spinner(cv, cx, pill_y + studio::PILL_H / 2.0, size::ICON_SM, motion::spin(spun), fp::studio::INK, 0xFFE2E2E2);
            }
            // its name, and under it what it is: in Top its kind and how often it was fetched,
            // in a kind or a search who made it
            let second = if let Some((made, open)) = entry.made {
                Some(format!("Made {made} \u{b7} {}", if open { "open source" } else { "private" }))
            } else if mix && entry.fetched > 0 {
                // (one the catalogue has no count for, an application of the system's own, says
                // who made it, as in a kind)
                Some(format!("{} \u{b7} {} fetched", entry.kind.map_or("App", |k| k.name()), catalogue::count(entry.fetched)))
            } else if ranked && entry.fetched > 0 {
                Some(match entry.kind {
                    Some(kind) => format!("{} · {} fetched", kind.name(), catalogue::count(entry.fetched)),
                    None => format!("{} fetched", catalogue::count(entry.fetched)),
                })
            } else {
                entry.maker.as_ref().map(|m| format!("by {m}"))
            };
            let room = left - BETWEEN - name_x;
            let (style, soft) = if mix { (fp::studio::text_style(), fp::studio::SOFT) } else { (style, fp::studio::INK) };
            match second {
                Some(line) => {
                    let top = y + ((h - 40.0) / 2.0).floor();
                    parts::clip(cv, f, style, &entry.title, name_x, top, room, studio::INK);
                    parts::clip(cv, f, style, &line, name_x, top + 20.0, room, soft);
                }
                None => parts::clip(cv, f, style, &entry.title, name_x, y + (h - 20.0) / 2.0, room, studio::INK),
            }
        }
    }

    fn draw_suggestion(&self, cv: &mut Canvas, f: &Typography, entry: &Entry) {
        if studio_on() {
            // (owner-not-built) its name as a sentence, its picture large, what to say, the keys
            let pressed = match self.pressed {
                Some(Target::Ask) => Some(0),
                Some(Target::Dismiss) => Some(1),
                _ => None,
            };
            let frame = fp::film_frame_with(&entry.picture, self.suggested.map_or(-1.0, |at| since(at) as f64), false, 0.0);
            studio::ask_page(cv, f, &format!("{} is not built yet.", entry.title), &entry.picture, frame, "Say what it should do; Violet builds it.", Some("Take it off Home"), pressed, self.ring_time());
            fp::home_indicator(cv);
            return;
        }
        let g = fp::g();
        let (keys, ask_x, ask_w, drop_x) = self.suggestion_keys();
        // the display zone rests on the deck: the picture, the name over what it is, a line of help
        let body = fp::t().body;
        let lines = parts::wrap(f, body, "Ask the agent to build it: say what it should do.", screen().width - 2.0 * layout::INSET);
        let mut y = keys - layout::SEAM - layout::STACK_LG - lines.len() as f32 * body.line;
        for (i, line) in lines.iter().enumerate() {
            f.label(cv, body, line, layout::INSET, y + i as f32 * body.line, g.ink_2);
        }
        let name = fp::t().readout_sm;
        y -= layout::STACK_LG + 2.0 * name.line;
        f.label(cv, name, &entry.title, layout::INSET, y, g.ink_1);
        f.label(cv, name, "not built yet", layout::INSET, y + name.line, g.ink_3);
        y -= layout::STACK_LG + space::S96;
        picture(cv, &entry.picture, 0, layout::INSET, y, HERO, g.ink_1);
        let h = Self::key_h();
        block_key(cv, f, ask_x, keys, ask_w, h, "Ask the agent", Some("mic"), false, Tone::Strong, self.pressed == Some(Target::Ask), self.travel(Target::Ask));
        block_key(cv, f, drop_x, keys, layout::MARGIN + FULL - drop_x, h, "", Some("trash"), false, Tone::Accent, self.pressed == Some(Target::Dismiss), self.travel(Target::Dismiss));
        fp::home_indicator(cv);
    }

    fn draw_sheet(&self, cv: &mut Canvas, f: &Typography) {
        if studio_on() {
            // (Studio) the card of every question (faceplate 8332971)
            let travel = self.sheet_travel();
            let (word, ring) = if self.sheet_busy {
                match self.downloading.get(SHEET_KEY) {
                    Some(github::InstallStage::Downloading) => ("Downloading\u{2026}", false),
                    Some(github::InstallStage::Installing) => ("Installing\u{2026}", false),
                    _ => ("Checking\u{2026}", false),
                }
            } else if self.sheet_no_release.is_some() {
                ("Build with Violet", true)
            } else {
                ("Add app", true)
            };
            let card = studio::Card {
                address: &self.address,
                caret: self.typing == Some(Field::Address),
                message: &self.message,
                word,
                ready: self.sheet_busy || self.sheet_no_release.is_some() || studio::card_ready(&self.address),
                ring,
                pressed: match self.pressed {
                    Some(Target::SheetKey) => Some(0),
                    Some(Target::SheetCancel) => Some(1),
                    _ => None,
                },
                ring_t: if fp::look().settings.is("reduce", "on") { 0.0 } else { self.card_at.map_or(0.0, |at| at.elapsed().as_secs_f64()) },
                shown: (1.0 - self.sheet.value / travel).clamp(0.0, 1.0),
            };
            studio::card(cv, f, self.card_top(), &card);
            return;
        }
        let (g, bx) = (fp::g(), fp::b());
        let travel = self.sheet_travel();
        // the scrim clears as the sheet goes down: with its place, not on a timer
        let shown = (1.0 - self.sheet.value / travel).clamp(0.0, 1.0);
        let floor = if self.typing.is_some() { keyboard::TOP as f32 / fp::SCALE } else { H };
        veil(cv, fp::bounds(0.0, 0.0, screen().width, floor), g.scrim, shown);
        let clip = cv.clip();
        cv.set_clip(clip.intersect(fp::bounds(0.0, 0.0, screen().width, floor)));
        let (grab, field, key) = self.sheet_parts();
        let x = layout::MARGIN;
        cv.round_rect_alpha(fp::bounds((screen().width - GRAB.0) / 2.0, grab, GRAB.0, GRAB.1), fp::look().corner.inner * fp::SCALE, bx.key, shown);
        // one field, as the system's input is built: its name at the top, what is typed at the foot
        fp::tile(cv, fp::bounds(x, field, FULL, size::CONTROL_LG), bx.key);
        f.label(cv, fp::t().caption, "GitHub", x + layout::PAD, field + layout::PAD, bx.ink_2);
        let body = fp::t().body;
        let line = field + size::CONTROL_LG - layout::PAD - body.line;
        let inner = FULL - 2.0 * layout::PAD;
        let caret = self.typing == Some(Field::Address);
        let written = f.width(body, &self.address);
        // a long address moves left so that its end and the caret stay in the field
        let shift = (written + size::STROKE_MARK - inner).max(0.0);
        let text_clip = cv.clip();
        cv.set_clip(text_clip.intersect(fp::bounds(x + layout::PAD, field, inner, size::CONTROL_LG)));
        if self.address.is_empty() {
            f.label(cv, body, "github.com/you/app", x + layout::PAD, line, bx.ink_4);
        } else {
            f.label(cv, body, &self.address, x + layout::PAD - shift, line, bx.ink_1);
        }
        if caret {
            cv.fill(fp::bounds(x + layout::PAD + written - shift, line - 1.0, size::STROKE_MARK / 2.0 + 0.5, body.line + 2.0), bx.accent);
        }
        cv.set_clip(text_clip);
        if !self.message.is_empty() {
            // the field's own note, as the system's input says what is wrong
            f.label(cv, fp::t().caption, &self.message, x + layout::PAD, field + size::CONTROL_LG + space::S4, g.fault);
        }
        let (sheet_word, sheet_glyph) = if self.sheet_busy {
            match self.downloading.get(SHEET_KEY) {
                Some(github::InstallStage::Downloading) => ("Downloading…", None),
                Some(github::InstallStage::Installing) => ("Installing…", None),
                _ => ("Checking…", None),
            }
        } else if self.sheet_no_release.is_some() {
            ("Ask the agent", Some("mic"))
        } else {
            ("Add app", Some("download"))
        };
        block_key(cv, f, x, key, FULL, Self::key_h(), sheet_word, sheet_glyph, false, Tone::Accent, self.pressed == Some(Target::SheetKey), self.travel(Target::SheetKey));
        cv.set_clip(clip);
    }

    /// The page of one application (store.js `inspect`): the back key; its picture large over
    /// its name and who made it; three boxes of figures; a box with a line about it; what it
    /// may use, its kind and where it comes from; at the foot Get and the agent's key.
    /// Returns how far what scrolls reaches, from the top of its window.
    fn draw_page(&self, cv: &mut Canvas, f: &Typography, entry: &Entry, scroll: f32) -> f32 {
        let (g, bx, t) = (fp::g(), fp::b(), fp::t());
        parts::ground(cv);
        let (top, foot) = self.page_window();
        let outer = cv.clip();
        cv.set_clip(outer.intersect(fp::bounds(0.0, top, W, foot - top)));
        let x = layout::MARGIN;
        // the page at its offset on whole device pixels, its words moved with it (diag-look)
        let scroll = fp::snap(scroll);
        let shift = cv.shift_by(-fp::px(scroll));
        let mut y = top + space::S8 - scroll;
        picture(cv, &entry.picture, 0, layout::INSET, y, HERO, g.ink_1);
        y += HERO + layout::STACK_MD;
        // the name over who made it (`fp-heading` primary and secondary)
        let name = t.readout_sm;
        parts::clip(cv, f, name, &entry.title, layout::INSET, y, FULL - 2.0 * layout::PAD, g.ink_1);
        y += name.line;
        if let Some(maker) = &entry.maker {
            parts::clip(cv, f, name, &format!("by {maker}"), layout::INSET, y, FULL - 2.0 * layout::PAD, g.ink_3);
            y += name.line;
        }
        y += layout::STACK_MD;
        // fetched, size, version: size is real for Store/Agent-installed apps (`installed` list);
        // fetched and version remain the design's missing-value dash without trusted live installed metadata.
        let fact_w = (FULL - 2.0 * layout::SEAM) / 3.0;
        let size_val = entry.installed_bytes.map(format_size);
        for (i, label) in ["fetched", "size", "version"].iter().enumerate() {
            let fx = x + i as f32 * (fact_w + layout::SEAM);
            fp::plate(cv, fp::bounds(fx, y, fact_w, fact_h()), bx.key);
            f.label(cv, t.fine, label, fx + layout::PAD, y + layout::PAD, bx.ink_2);
            let val = if i == 1 { size_val.as_deref().unwrap_or(MISSING) } else { MISSING };
            f.label(cv, t.title, val, fx + layout::PAD, y + layout::PAD + t.fine.line + space::S4, bx.ink_1);
        }
        y += fact_h() + layout::STACK_MD;
        // a line about it
        if let Some(line) = &entry.line {
            let lines = parts::wrap(f, t.body, line, FULL - 2.0 * layout::PAD_LG);
            let h = 2.0 * layout::PAD_LG + lines.len() as f32 * t.body.line;
            fp::plate(cv, fp::bounds(x, y, FULL, h), bx.key);
            for (n, text) in lines.iter().enumerate() {
                f.label(cv, t.body, text, x + layout::PAD_LG, y + layout::PAD_LG + n as f32 * t.body.line, bx.ink_1);
            }
            y += h + layout::STACK_MD;
        }
        // what of the phone it may use, its kind, where it comes from
        let mut rows: Vec<Row> = entry.uses.iter().map(|cap| catalogue::use_row(cap)).map(|(icon, label)| Row::new(label).icon(icon)).collect();
        if let Some(kind) = entry.kind {
            rows.push(Row::new("Kind").value(kind.name()));
        }
        if let Some(from) = &entry.from {
            // what a row with its icon leaves for its words (fp-row: 16, the icon, 12, the words, 16)
            let room = FULL - 2.0 * layout::PAD_LG - size::ICON_MD - space::S12;
            rows.push(Row::new("From").caption(break_address(from, |part| f.width(t.caption, part) <= room)).icon("link"));
        }
        let label = if entry.uses.is_empty() { "It uses nothing of the phone" } else { "It may use" };
        y = parts::group_label(cv, f, label, x, y, FULL);
        if !rows.is_empty() {
            y = *parts::list(cv, f, x, y, FULL, &rows, None).last().unwrap_or(&y);
        }
        let page = self.page.as_ref();
        let receipt = page.and_then(|p| p.receipt.as_ref());
        if let Some(receipt) = receipt {
            let wrap = |text: &str| {
                text.as_bytes().chunks(20).map(|part| std::str::from_utf8(part).unwrap_or("")).collect::<Vec<_>>().join("\n")
            };
            let mut provenance = vec![
                Row::new("Release").caption(format!("{} · {}", receipt.repo, receipt.version)),
                Row::new("Source commit").caption(receipt.commit.as_deref().map(wrap).unwrap_or_else(|| "Unavailable".into())),
                Row::new(if receipt.verified { "Verified SHA-256" } else { "Downloaded SHA-256" }).caption(wrap(&receipt.digest)),
                Row::new("Artifact size").value(format_size(receipt.bytes)),
            ];
            if receipt.fresh_only {
                provenance.push(Row::new("Fresh installs only").caption("Updating could lose access to app data"));
            }
            y += layout::STACK_MD;
            y = parts::group_label(cv, f, "Last Store install", x, y, FULL);
            y = *parts::list(cv, f, x, y, FULL, &provenance, None).last().unwrap_or(&y);
        }
        if receipt.is_none() && page.is_some_and(|p| p.protected_update) {
            y += layout::STACK_MD;
            let rows = [Row::new("Fresh installs only").caption("Updating could lose access to app data")];
            y = *parts::list(cv, f, x, y, FULL, &rows, None).last().unwrap_or(&y);
        }
        let mut action_targets = Vec::new();
        let mut action_rows = Vec::new();
        if entry.installed && entry.removable {
            let busy = self.fetching.contains_key(&entry.key);
            let removing = self.removing.contains(&entry.key);
            let armed = self.page.as_ref().is_some_and(|p| p.confirm_remove);
            if self.page_repo(entry).is_some() && !page.is_some_and(|p| p.protected_update) {
                let word = if busy && !removing { "Updating…" } else { "Update" };
                action_targets.push(Target::PageUpdate);
                action_rows.push(Row::new(word).icon("refresh"));
            }
            let remove_word = if removing {
                "Removing…"
            } else if armed {
                "Tap again to remove"
            } else {
                "Remove application"
            };
            action_targets.push(Target::PageRemove);
            let mut r = Row::new(remove_word).icon("trash");
            if armed && !removing {
                r = r.caption("Removes this application and its data");
            }
            action_rows.push(r);
        }
        if !entry.built_in && self.page_repo(entry).is_some() {
            let word = if page.is_some_and(|p| p.versions_loading) { "Checking versions…" }
                else if page.is_some_and(|p| matches!(p.versions, Some(Ok(_)))) { "Hide versions" }
                else { "Browse versions" };
            action_targets.push(Target::PageVersions);
            action_rows.push(Row::new(word).icon("download"));
            if let Some(page) = page {
                match &page.versions {
                    Some(Ok(versions)) if versions.is_empty() => {
                        action_targets.push(Target::PageBody);
                        action_rows.push(Row::new("No pinned releases yet").caption("A release needs a published SHA-256"));
                    }
                    Some(Ok(versions)) => {
                        for (at, version) in versions.iter().enumerate() {
                            let locked = entry.installed && page.protected_update;
                            let action = if locked { "Fresh installs only" }
                                else if page.confirm_version == Some(at) {
                                    if entry.installed { "Tap again to replace app" } else { "Tap again to install" }
                                } else { "Install version" };
                            let caption = format!("{} · {} · {}", action, &version.commit[..12], format_size(version.asset.size));
                            action_targets.push(if locked { Target::PageBody } else { Target::PageVersion(at) });
                            action_rows.push(Row::new(format!("Release {}", version.tag)).caption(caption));
                        }
                    }
                    Some(Err(message)) => {
                        action_targets.push(Target::PageBody);
                        action_rows.push(Row::new("Couldn’t browse versions").caption(message));
                    }
                    None => {}
                }
            }
        }
        let mut bands = Vec::new();
        if !action_rows.is_empty() {
            y += layout::STACK_MD;
            let pressed = action_targets.iter().position(|target| self.pressed == Some(*target));
            let tops = parts::list(cv, f, x, y, FULL, &action_rows, pressed);
            for (idx, target) in action_targets.iter().copied().enumerate() {
                if let (Some(&t_y), Some(&b_y)) = (tops.get(idx), tops.get(idx + 1)) {
                    bands.push((target, t_y + scroll, b_y + scroll));
                }
            }
            y = *tops.last().unwrap_or(&y);
        }
        if let Some(page) = self.page.as_ref() {
            *page.action_bands.borrow_mut() = bands;
        }
        let reach = y + scroll - top;
        cv.set_shift_y(shift);
        cv.set_clip(outer);
        parts::round_window(cv, x, top, FULL, foot - top);
        parts::back_moving(cv, self.pressed == Some(Target::PageBack), self.travel(Target::PageBack));
        // the deck: Get (strong; the spinner while it is fetched, then Open) and the agent's key
        let (deck, get_w, ask_x) = self.page_deck();
        let h = Self::key_h();
        let state = self.state(entry);
        if state == KeyState::Busy {
            block_key(cv, f, x, deck, get_w, h, "", None, false, Tone::Strong, false, self.travel(Target::PageGet));
            let spun = self.fetching.get(&entry.key).map_or(0.0, |began| since(*began));
            spinner(cv, x + get_w / 2.0, deck + h / 2.0, size::ICON_MD, motion::spin(spun), bx.on_strong, bx.strong);
        } else {
            let (word, glyph) = if entry.installed {
                ("Open", "arrow-up-right")
            } else if self.no_release.contains(&entry.key) {
                ("Ask the agent", "mic")
            } else {
                ("Get", "download")
            };
            block_key(cv, f, x, deck, get_w, h, word, Some(glyph), false, Tone::Strong, self.pressed == Some(Target::PageGet), self.travel(Target::PageGet));
        }
        block_key(cv, f, ask_x, deck, h, h, "", Some("mic"), false, Tone::Accent, self.pressed == Some(Target::PageAsk), self.travel(Target::PageAsk));
        if !self.message.is_empty() {
            self.draw_message(cv, f, foot);
        }
        fp::home_indicator(cv);
        reach
    }

    /// (9 Dec, night, the owner: "redesign the Couldn't open My Violet pop-up") in Studio what could not
    /// be done comes down from the top as the system's notice and leaves again (the Arcade's notice,
    /// parts::notice); the classic look keeps its line at the foot.
    fn tell(&mut self, words: &str) {
        if fp::studio::on() {
            let was = self.notice.take().map(|(_, _, n)| n);
            self.notice = Some((words.to_string(), String::new(), parts::Dropping::new(NOTICE, was, Instant::now())));
        } else {
            self.message = words.into();
        }
    }

    /// Something could not be done: said on the strong surface, its foot at `foot`.
    fn draw_message(&self, cv: &mut Canvas, f: &Typography, foot: f32) {
        let (h, label) = (size::CONTROL_MD, fp::t().label);
        let y = foot - h;
        fp::plate(cv, fp::bounds(layout::MARGIN, y, FULL, h), fp::b().strong);
        f.label(cv, label, &f.fit(label, &self.message, FULL - 2.0 * layout::PAD_LG), layout::MARGIN + layout::PAD_LG, y + (h - label.line) / 2.0, fp::b().on_strong);
    }

    /// The screen: the Store, and over it the page of an application as far as it has come
    /// in from the right; what lies under gives way by 0.3 of the page's travel (`push`).
    fn draw(&mut self, cv: &mut Canvas, f: &Typography, old: &Fonts) {
        if self.pressed.is_none() {
            // a key let go on a screen that has gone (a page's Back, Get, the sheet's key)
            // comes back there too, so it is not still down when that screen is seen again
            self.presses.let_go();
        }
        self.draw_screen(cv, f, old);
        if let Some((name, rest, n)) = &self.notice {
            parts::notice(cv, f, name, rest, None, false, n.top());
        }
    }

    fn draw_screen(&mut self, cv: &mut Canvas, f: &Typography, old: &Fonts) {
        let Some((at, scroll)) = self.page.as_ref().map(|p| (p.at.value, p.scroll)) else {
            self.draw_store(cv, f, old);
            return;
        };
        let Some(entry) = self.page_entry().cloned() else {
            self.draw_store(cv, f, old);
            return;
        };
        let off = (fp::px(at).max(0) as usize).min(cv.w);
        if off == 0 {
            let reach = self.draw_page(cv, f, &entry, scroll);
            if let Some(page) = self.page.as_mut() {
                page.content = reach;
            }
            return;
        }
        self.draw_store(cv, f, old);
        let mut shot = self.shot.take().unwrap_or_else(|| Canvas::new(violet::W, violet::H));
        let reach = self.draw_page(&mut shot, f, &entry, scroll);
        if let Some(page) = self.page.as_mut() {
            page.content = reach;
        }
        let shift = ((cv.w - off) as f32 * interactions::push::UNDER).round() as usize;
        let shade = fp::back::Shade::new(off, cv.w);
        for row in 0..cv.h.min(shot.h) {
            let (to, from) = (row * cv.w, row * shot.w);
            if shift > 0 {
                cv.px.copy_within(to + shift..to + shift + off, to);
            }
            // (9 Dec) dimmed, with the page's shadow, as iOS (fp::back::Shade): the store is
            // drawn anew each frame, so it is shaded once
            shade.row(&mut cv.px[to..to + off]);
            cv.px[to + off..to + cv.w].copy_from_slice(&shot.px[from..from + cv.w - off]);
        }
        self.shot = Some(shot);
    }

    fn draw_store(&self, cv: &mut Canvas, f: &Typography, old: &Fonts) {
        parts::ground(cv);
        if let Some(entry) = &self.suggestion {
            self.draw_suggestion(cv, f, entry);
            return;
        }
        if studio_on() {
            self.draw_studio(cv, f);
            if !self.message.is_empty() && !self.sheet_shown {
                self.draw_message(cv, f, self.window().1);
            }
            if self.typing.is_none() {
                fp::home_indicator(cv)
            }
            if self.sheet_shown {
                self.draw_sheet(cv, f);
            }
            if self.typing.is_some() || self.keyboard.moving() {
                self.keyboard.draw(cv, old)
            }
            return;
        }
        parts::title(cv, f, "Store", false);
        let (field, kinds, _) = head();
        parts::search(cv, f, layout::MARGIN, field, FULL, "Search applications", &self.query, self.typing == Some(Field::Search));
        // the kinds: the trough and its thumb are the system's; their words are set here in the
        // inks of the boxes the trough belongs to. (parts::segmented prints the words not chosen in
        // the ground's second ink, which vanishes on the trough where ground and boxes are far
        // apart, as in colours-inverse-store; the reference prints them in the boxes' second ink.)
        parts::segmented(cv, f, layout::MARGIN, kinds, FULL, &[""; KINDS.len()], self.thumb.value, self.kind, false);
        let (bx, label) = (fp::b(), fp::t().label);
        let cell = (FULL - 2.0 * space::S4) / KINDS.len() as f32;
        for (i, word) in KINDS.iter().enumerate() {
            let left = layout::MARGIN + space::S4 + i as f32 * cell;
            f.label_mid(cv, label, word, left, left + cell, kinds + (size::CONTROL_MD - label.line) / 2.0, if i == self.kind { bx.ink_1 } else { bx.ink_2 });
        }
        self.draw_rows(cv, f);
        // while the sheet is up the large key under it is out of sight; it is back the moment
        // the sheet starts to leave
        if !self.sheet_open {
            let (top, h) = self.add_key();
            block_key(cv, f, layout::MARGIN, top, FULL, h, "Add an app", Some("plus"), false, Tone::Accent, self.pressed == Some(Target::Add), self.travel(Target::Add));
        }
        if !self.message.is_empty() && !self.sheet_shown {
            // something could not be done: said on the strong surface, over the foot of the list
            self.draw_message(cv, f, self.window().1);
        }
        if self.typing.is_none() {
            fp::home_indicator(cv)
        }
        if self.sheet_shown {
            self.draw_sheet(cv, f);
        }
        if self.typing.is_some() || self.keyboard.moving() {
            self.keyboard.draw(cv, old)
        }
    }
}

fn main() {
    let mut scr = Screen::open().expect("display");
    let mut cv = scr.canvas();
    let events = violet::events().expect("input");
    let f = Typography::load();
    let old = Fonts::load();
    let mut app = Store::new();
    app.enter();
    app.start_refresh();
    let mut active = true;
    let mut dirty = true;
    // where the live grain of the accent keys stood when the screen was last drawn (round 25)
    let mut grain = parts::grain_step();
    // nothing but what moves by itself asked for this frame (a timeout while it moved)
    let mut clocks_only = false;
    println!("store: ready");
    loop {
        if app.poll_worker() {
            dirty = true;
            clocks_only = false;
        }
        let moving = app.advance();
        if app.tick() {
            dirty = true;
            clocks_only = false;
        }
        // every screen of the Store shows an accent key: drawn again when the live grain steps on
        if active && parts::grain_step() != grain {
            grain = parts::grain_step();
            dirty = true;
            clocks_only = false;
        }
        if active && dirty {
            match app.clock_rows().filter(|_| clocks_only) {
                // only rows that move by themselves: those rows are drawn and shown
                Some(rows) if !rows.is_empty() => {
                    let clip = cv.clip();
                    cv.set_clip(rows);
                    app.draw(&mut cv, &f, &old);
                    cv.set_clip(clip);
                    if app.film_wait().is_some() {
                        // (the build film's frame at its own 12 a second: not a movement for the meter)
                        violet::frame::paced();
                    }
                    scr.show(&cv, rows);
                }
                // (the film has not stepped: nothing to show)
                Some(_) => {}
                None => {
                    app.draw(&mut cv, &f, &old);
                    scr.show_all(&cv);
                }
            }
            dirty = false;
        }
        clocks_only = true;
        // a key is turned on its spring as it is drawn (let go, or the finger slid off it while
        // it stood all the way down): it moves from this frame on, so the next frame is asked
        // for now, not when the grain next steps
        let moving = moving || app.presses.moving();
        // one frame at a time while something moves (the build film alone: when it steps);
        // else until the keyboard needs its time
        let timeout = if active && moving { Some(app.film_wait().unwrap_or_else(violet::frame::due)) } else { app.wait().filter(|_| active) };
        // while in front, the live grain steps on the clock, eight times a second
        let timeout = match (timeout, parts::grain_wait().filter(|_| active)) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        let mut next = match timeout {
            Some(wait) => match events.recv_timeout(wait) {
                Ok(e) => Some(e),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    dirty |= moving;
                    None
                }
                Err(_) => return,
            },
            None => match events.recv() {
                Ok(e) => Some(e),
                Err(_) => return,
            },
        };
        // handle everything that queued up, then draw once
        while let Some(e) = next {
            if e.kind == device::LIFECYCLE && e.value == device::FOCUS_LOST {
                app.leave();
                active = false;
            } else if e.focus_gained() {
                active = true;
                fp::refresh();
                app.enter();
                if app.last_refresh.is_none_or(|at| at.elapsed() > Duration::from_secs(60)) {
                    app.start_refresh();
                }
                dirty = true;
            } else if e.kind == device::LIFECYCLE && e.value == device::APPS_CHANGED {
                // (behind another application it waits: the catalogue is read again when the
                // Store is seen, so an arrival is shown then)
                if active {
                    app.enter();
                    dirty = true;
                }
            } else if matches!(e.kind, device::TOUCH_DOWN | device::TOUCH_MOVE | device::TOUCH_UP) {
                if active {
                    app.stamp = e.t_us;
                    dirty |= app.touch(e.kind, e.x, e.y);
                }
            } else if let Some(key) = keyboard::from_event(&e) {
                if active && app.typing.is_some() {
                    app.input(key);
                    dirty = true;
                }
            }
            next = events.try_recv().ok();
            // (an event may change anything: the next frame is drawn whole)
            clocks_only = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use violet::faceplate::look::{settings_from, wear};

    /// The design's catalogue with nothing of it on the handset, as the reference shows it.
    fn store() -> Store {
        wear(settings_from(&[]));
        Store { entries: catalogue::build("", ""), ..Store::new() }
    }

    /// (9 Dec, the iOS audit: rows flashed grey at the start of every scroll) In the list a
    /// press waits as UIScrollView's does (a row's key here; in Studio the row too): a touch
    /// that moves past the slop within 150 ms never draws it; a still touch shows it at 150 ms
    /// and is acted on as it lifts; a quick tap shows it as it lifts and is handed back to be
    /// acted on once the flash is over (`tick`). The key at the foot is pressed at once. (The
    /// default look, as every test here wears it; nothing is fetched.)
    #[test]
    fn a_press_in_the_list_waits_for_the_finger_to_stay_still() {
        let at = |v: f32| fp::px(v);
        let (x, y) = (316.0, 250.0);
        // a scroll: past the slop at 60 ms, nothing pressed before or after 150 ms
        let mut s = store();
        assert_eq!(s.hit(x, y), Target::RowKey(0));
        s.touch(device::TOUCH_DOWN, at(x), at(y));
        assert_eq!(s.pressed, None, "nothing on the touch-down");
        std::thread::sleep(Duration::from_millis(60));
        s.touch(device::TOUCH_MOVE, at(x), at(y - 16.0));
        std::thread::sleep(Duration::from_millis(120));
        s.tick();
        assert_eq!(s.pressed, None, "a scroll presses nothing");
        assert!(!s.held.pending());
        // still: shown at 150 ms (a frame, and the loop wakes for it); let go, it is acted on then
        let mut s = store();
        s.touch(device::TOUCH_DOWN, at(x), at(y));
        std::thread::sleep(Duration::from_millis(100));
        assert!(!s.tick() && s.pressed.is_none(), "not yet at 100 ms");
        assert!(s.wait().is_some_and(|w| w <= Duration::from_millis(50)), "the loop wakes for it");
        std::thread::sleep(Duration::from_millis(60));
        assert!(s.tick(), "a frame for the press");
        assert_eq!(s.pressed, Some(Target::RowKey(0)));
        assert_eq!(s.held.lift(Instant::now()), fp::scroll::Lift::Now(Target::RowKey(0)), "a lift now acts at once");
        // a quick tap: shown as it lifts, acted on once the flash is over
        let mut s = store();
        s.touch(device::TOUCH_DOWN, at(x), at(y));
        s.touch(device::TOUCH_UP, at(x), at(y));
        assert_eq!(s.pressed, Some(Target::RowKey(0)), "shown as it lifts");
        assert!(s.fetching.is_empty(), "not acted on before its press is seen");
        assert_eq!(s.held.due(Instant::now(), false), None);
        assert!(s.wait().is_some_and(|w| w <= fp::scroll::FLASH));
        std::thread::sleep(fp::scroll::FLASH + Duration::from_millis(5));
        assert_eq!(s.held.due(Instant::now(), false), Some(Target::RowKey(0)), "then handed back to be acted on");
        // the key at the foot is not in the list: pressed at once
        let mut s = store();
        let (ky, kh) = s.add_key();
        s.touch(device::TOUCH_DOWN, at(180.0), at(ky + kh / 2.0));
        assert_eq!(s.pressed, Some(Target::Add));
    }

    fn index(s: &Store, id: &str) -> usize {
        s.entries.iter().position(|e| e.id == id).unwrap()
    }

    /// M5: while an application is fetched (its bar fills, its spinner turns) and nothing else
    /// moves, only its row is drawn and shown, at the screen's width; with something else
    /// moving (a scroll), the whole screen.
    #[test]
    fn a_fetch_alone_draws_only_its_row() {
        let (f, old) = (Typography::load(), Fonts::load());
        let mut s = store();
        let first = s.results()[0].key.clone();
        s.fetching.insert(first, Instant::now());
        assert!(s.advance(), "the bar fills: frames");
        // (the first frame is whole)
        assert!(s.clock_rows().is_none());
        let mut shown = Canvas::new(violet::W, violet::H);
        s.draw(&mut shown, &f, &old);
        std::thread::sleep(Duration::from_millis(30));
        assert!(s.advance());
        let rows = s.clock_rows().expect("only the row moves");
        let y = s.row_top(0);
        assert_eq!(rows, Rect::new(0, fp::px(y), violet::W as i32, fp::px(y + row_h())));
        assert!(s.film_wait().is_none(), "a fill and a spinner want every frame");
        // those rows drawn again over the screen as it was: the screen drawn whole
        shown.set_clip(rows);
        s.draw(&mut shown, &f, &old);
        shown.set_clip(shown.bounds());
        let mut whole = Canvas::new(violet::W, violet::H);
        s.draw(&mut whole, &f, &old);
        // (the two are drawn a moment apart: in the rows the fill and the spinner, which run on
        // the clock, may stand a little further on; outside them nothing may differ)
        let outside = (0..shown.px.len()).filter(|&i| shown.px[i] != whole.px[i]).map(|i| (i / violet::W) as i32).find(|&y| y < rows.y0 || y >= rows.y1);
        assert_eq!(outside, None, "nothing outside the rows changed: the rows drawn alone are the screen");
        // the list thrown: the whole screen, and the whole screen once more as it comes to rest
        let (top, foot) = s.window();
        s.list.resize(foot - top, 500.0);
        s.list.down(400.0, 1_000, Instant::now());
        s.list.moved(300.0, 17_000);
        s.list.moved(200.0, 34_000);
        s.list.up(40_000, Instant::now());
        s.advance();
        assert!(s.list.moving() && s.clock_rows().is_none());
        while s.list.moving() {
            std::thread::sleep(Duration::from_millis(16));
            s.advance();
        }
        assert!(s.clock_rows().is_none(), "the frame it came to rest in is whole");
        s.advance();
        assert!(s.clock_rows().is_none(), "and the frame after it");
        s.advance();
        assert!(s.clock_rows().is_some(), "then the fetch's rows alone again");
    }

    /// The fetch ends while another goes on: the key that has landed is drawn whole once with
    /// its last picture (Open), not left with the check it drew.
    #[test]
    fn an_arrival_that_has_landed_is_drawn_whole_once() {
        let mut s = store();
        let keys: Vec<String> = s.results().iter().take(2).map(|e| e.key.clone()).collect();
        s.fetching.insert(keys[0].clone(), Instant::now());
        s.landed.insert(keys[1].clone(), Instant::now());
        s.advance();
        s.advance();
        assert!(s.clock_rows().is_some());
        // the arrival's time is up
        s.landed.insert(keys[1].clone(), Instant::now() - Duration::from_millis(motion::landing_ms() as u64 + 10));
        s.advance();
        assert!(s.clock_rows().is_none(), "drawn whole the frame it landed in");
        s.advance();
        s.advance();
        assert!(s.clock_rows().is_some(), "then the fetch's row alone again");
    }

    /// perf-8: a search that found nothing shows the build bar; its film steps 12 times a
    /// second, the Store waits for the step, and then only the film's rows are drawn.
    #[test]
    fn the_build_film_alone_asks_for_a_frame_when_it_steps() {
        let mut s = store();
        s.query = "a tide clock".into();
        s.mark_build();
        assert!(s.offers_build() && s.building.is_some());
        assert!(s.advance());
        // (the first frame is whole, then the film alone)
        assert!(s.film_wait().is_none());
        assert!(s.advance());
        let wait = s.film_wait().expect("the film's step");
        assert!(wait <= Duration::from_micros(83_600), "{wait:?}");
        // drawn now: the rows show only once the film steps
        s.film_drawn.set(s.film_step());
        assert_eq!(s.clock_rows().map(|r| r.is_empty()), Some(true));
        std::thread::sleep(wait);
        let rows = s.clock_rows().expect("the film's rows");
        assert_eq!(rows.height(), fp::px(size::ICON_LG));
        assert_eq!((rows.x0, rows.x1), (0, violet::W as i32));
    }

    #[test]
    fn a_github_address_is_an_owner_and_a_repository() {
        assert_eq!(repository("github.com/you/app"), Some("you/app".into()));
        assert_eq!(repository("https://github.com/you/app/"), Some("you/app".into()));
        assert_eq!(repository("you/app"), Some("you/app".into()));
        assert_eq!(repository("you"), None);
        assert_eq!(repository("you/../app"), None);
        assert_eq!(repository("you/app name"), None);
    }

    #[test]
    fn a_long_address_breaks_after_a_hyphen_as_the_reference_sets_it() {
        // handoff/screens/store-page.json: "github.com/wonderdawg/violetos-" over "moonlander"
        let fits = |n: usize| move |s: &str| s.chars().count() <= n;
        let from = "github.com/wonderdawg/violetos-moonlander";
        assert_eq!(break_address(from, fits(40)), "github.com/wonderdawg/violetos-\nmoonlander");
        assert_eq!(break_address(from, fits(41)), from, "what fits stays on one line");
        // with no hyphen that fits it breaks after a slash, and a word too long for any line is left whole
        assert_eq!(break_address(from, fits(25)), "github.com/wonderdawg/\nvioletos-moonlander");
        assert_eq!(break_address(from, fits(12)), "github.com/\nwonderdawg/\nvioletos-\nmoonlander");
        assert_eq!(break_address("abcdefgh", fits(4)), "abcdefgh");
    }

    #[test]
    fn an_application_that_arrives_under_its_own_name_lands_and_its_page_stays() {
        let mut s = store();
        // Browser is asked for from its page; it arrives as `ladybird`
        let b = index(&s, "browser");
        s.tap(Target::Row(b));
        s.fetching.insert("browser".into(), Instant::now());
        s.asked.insert("browser".into());
        s.entries = catalogue::build("ladybird\tLadybird\n", "");
        s.arrivals();
        assert!(s.landed.contains_key("browser") && s.asked.is_empty() && s.fetching.is_empty());
        let page = s.page_entry().expect("its page is still there");
        assert_eq!((page.id.as_str(), page.installed), ("ladybird", true), "Get is Open now, and opens it by its own name");
        assert_eq!(s.state(&page.clone()), KeyState::Done);
    }

    #[test]
    fn the_parts_stand_where_the_reference_measures_them() {
        let s = store();
        // handoff/screens/store.json (round 25): the field 98, the kinds 154, the first bar 218,
        // the key 707 × 81
        assert_eq!(head(), (98.0, 154.0, 218.0));
        assert_eq!(s.add_key(), (707.0, 81.0));
        assert_eq!(s.window(), (218.0, 703.0));
        assert_eq!(s.row_top(1), 286.0);
        assert!(s.most_scroll() > 0.0, "fourteen bars do not fit");
        // the key's square and its target at the end of the bar
        assert_eq!(s.hit(316.0, 250.0), Target::RowKey(0));
        assert_eq!(s.hit(290.0, 220.0), Target::RowKey(0));
        assert_eq!(s.hit(200.0, 250.0), Target::Row(0));
        assert_eq!(s.hit(200.0, 284.0), Target::List, "the seam between two bars");
        assert_eq!(s.hit(200.0, 122.0), Target::Search);
        assert_eq!(s.hit(200.0, 750.0), Target::Add);
        // the kinds: six cells across the trough (8 Dec: Mine second)
        assert_eq!(s.hit(40.0, 178.0), Target::Kind(0));
        assert_eq!(s.hit(114.0, 178.0), Target::Kind(1));
        assert_eq!(s.hit(330.0, 178.0), Target::Kind(5));
    }

    #[test]
    fn a_kind_narrows_the_list_and_a_search_looks_through_everything() {
        let mut s = store();
        assert!(s.ranked());
        assert_eq!(s.results().len(), 15);
        s.tap(Target::Kind(2));
        assert_eq!((s.kind, s.ranked()), (2, false));
        assert_eq!(s.results()[0].title, "Moon Lander");
        assert_eq!(s.results().len(), 7);
        assert_eq!(s.thumb.value, 0.0, "the thumb glides there");
        s.query = "ca".into();
        assert_eq!(s.results().iter().map(|e| e.title.as_str()).collect::<Vec<_>>(), ["Camera", "Calendar"]);
        s.tap(Target::Clear);
        assert_eq!(s.results().len(), 7, "the kind is kept under a search");
        // (8 Dec) Mine: your own, and never in Top or All
        s.entries.extend(yours(&mine::State::default_for_tests()));
        s.tap(Target::Kind(1));
        assert_eq!(s.results().iter().map(|e| e.title.as_str()).collect::<Vec<_>>(), ["Rounds", "Tide Table", "Plant Diary", "Dice for Two", "Night Sky"]);
        s.tap(Target::Kind(0));
        assert!(s.results().iter().all(|e| !e.mine()));
    }

    /// A key goes down on the spring `press` (not 2 px in one frame) and comes back on it:
    /// frames run while it moves, none once it rests.
    #[test]
    fn a_key_goes_down_and_back_on_the_press_spring_and_then_the_store_rests() {
        let mut s = store();
        let (f, old) = (Typography::load(), Fonts::load());
        let mut cv = Canvas::new(violet::W, violet::H);
        s.draw(&mut cv, &f, &old);
        assert!(!s.advance(), "nothing moves before the touch");
        let (y, h) = s.add_key();
        let (x, y) = (fp::px(180.0), fp::px(y + h / 2.0));
        s.touch(device::TOUCH_DOWN, x, y);
        s.draw(&mut cv, &f, &old);
        assert!(s.advance(), "frames while it goes down");
        std::thread::sleep(Duration::from_millis(30));
        let part = s.travel(Target::Add);
        assert!(part > 0.0 && part < tokens::press::TRAVEL, "part of the way down: {part}");
        // the finger slides off: no tap, and the key comes back on its spring
        s.touch(device::TOUCH_MOVE, x, y - fp::px(80.0));
        assert_eq!(s.pressed, None);
        s.draw(&mut cv, &f, &old);
        assert!(s.advance(), "frames while it comes back");
        std::thread::sleep(Duration::from_millis(400));
        s.touch(device::TOUCH_UP, x, y - fp::px(80.0));
        assert!(!s.advance() && s.travel(Target::Add) == 0.0, "at rest it asks for no frames");
        // held all the way down, then the finger slides off: the loop looks at what moves
        // before it draws, and the key is turned only as it is drawn, so the loop asks again
        // after drawing (`main`), not when the grain next steps
        s.touch(device::TOUCH_DOWN, x, y);
        s.draw(&mut cv, &f, &old);
        std::thread::sleep(Duration::from_millis(300));
        assert!(!s.advance(), "held down, at rest");
        s.touch(device::TOUCH_MOVE, x, y - fp::px(80.0));
        assert!(!s.advance(), "not turned before it is drawn");
        s.draw(&mut cv, &f, &old);
        assert!(s.presses.moving(), "turned as it is drawn: the loop asks for the next frame");
        s.touch(device::TOUCH_UP, x, y - fp::px(80.0));
        // the Store goes behind with a finger on a key: at rest when it is seen again
        s.touch(device::TOUCH_DOWN, x, y);
        s.draw(&mut cv, &f, &old);
        std::thread::sleep(Duration::from_millis(300));
        s.leave();
        assert!(!s.presses.moving() && s.travel(Target::Add) == 0.0);
    }

    /// store.js: Add an app (accent) is felt as it goes down; a kind chosen ticks, once.
    #[test]
    fn add_presses_on_touch_down_and_a_new_kind_ticks() {
        use violet::faceplate::feel;
        let mut s = store();
        feel::record(true);
        let (y, h) = s.add_key();
        s.touch(device::TOUCH_DOWN, fp::px(180.0), fp::px(y + h / 2.0));
        assert_eq!(s.pressed, Some(Target::Add), "pressed on the frame it goes down");
        assert_eq!(feel::take(), ["press"]);
        s.touch(device::TOUCH_UP, fp::px(180.0), fp::px(y + h / 2.0));
        assert_eq!(feel::take(), Vec::<&str>::new(), "a sheet coming up is felt by its key alone");
        s.hide_sheet(0.0);
        s.tap(Target::Kind(1));
        s.tap(Target::Kind(1));
        assert_eq!(feel::take(), ["tick"]);
        assert_eq!(key_feel(Target::RowKey(0)), None);
        feel::record(false);
    }

    #[test]
    fn the_key_that_adds_follows_the_keyboard_in_the_same_frame_and_nothing_else() {
        // (9 Dec) Studio's dark key "Add an app" (owner-store-add): 63 high, 12 over the edge; with
        // the keyboard up a control high, 8 over the keyboard's top edge (the 9 Dec keyboard)
        assert_eq!(studio::add_key(0.0), (725.0, 63.0));
        let kb = keyboard::TOP as f32 / fp::SCALE;
        let (top, h) = studio::add_key(1.0);
        assert_eq!(h, size::CONTROL_MD);
        assert!((top + h + 8.0 - kb).abs() < 0.5, "8 over the keyboard: {top} + {h} against {kb}");
        // halfway, the same movement: height and place in the same frame
        let (mid, mh) = studio::add_key(0.5);
        assert!(mid > top && mid < 725.0 && mh > h && mh < 63.0);
        // the default look's key: a module, and over the keyboard a control high, 8 above it
        let mut s = store();
        assert_eq!(s.add_key(), (707.0, 81.0));
        // text in the field no longer lowers it (the design, 2 December: the Store has no rule of its own)
        s.query = "ca".into();
        assert_eq!(s.add_key(), (707.0, 81.0));
        s.typing = Some(Field::Search);
        s.keyboard.stand();
        let (top, h) = s.add_key();
        assert_eq!(h, size::CONTROL_MD);
        assert!((top + h + 8.0 - kb).abs() < 0.5, "8 over the keyboard: {top} + {h} against {kb}");
    }


    #[test]
    fn a_touch_elsewhere_takes_the_caret_out_of_the_field() {
        let mut s = store();
        s.tap(Target::Search);
        assert_eq!(s.typing, Some(Field::Search));
        s.tap(Target::Search);
        assert_eq!(s.typing, Some(Field::Search), "a touch on the field keeps it");
        s.tap(Target::List);
        assert_eq!(s.typing, None);
        // the sheet opens without the keyboard; its field brings it, with "done"
        s.tap(Target::Add);
        assert!(s.sheet_open && s.typing.is_none());
        s.tap(Target::SheetField);
        assert_eq!(s.typing, Some(Field::Address));
        s.input(Key::Typed('x'));
        s.input(Key::Go);
        assert_eq!((s.typing, s.address.as_str()), (None, "x"));
        // touching outside the sheet sends it away, and with it the keyboard
        s.tap(Target::SheetField);
        s.tap(Target::Scrim);
        assert!(!s.sheet_open && s.typing.is_none());
    }

    #[test]
    fn nothing_found_makes_the_whole_row_the_key() {
        let mut s = store();
        s.query = "tides".into();
        assert!(s.offers_build());
        assert_eq!(s.rows(), 1);
        assert_eq!(s.hit(40.0, 250.0), Target::Build);
        assert_eq!(s.hit(320.0, 250.0), Target::Build);
        assert_eq!(s.hit(40.0, 300.0), Target::List);
    }

    #[test]
    fn the_sheet_and_the_page_glide_and_never_pass_their_place() {
        use std::time::Duration;
        use violet::faceplate::spring::{GLIDE_CLOSE, GLIDE_OPEN};
        // one movement, a spring without a bounce: from rest under a tenth of the way at the
        // first frame (16 ms), nine tenths or more after one response, at rest within two
        let mut s = store();
        let before = Instant::now();
        s.show_sheet();
        let (travel, t0) = (s.sheet_travel(), Instant::now());
        let mut sheet = s.sheet;
        assert!(sheet.advance(before + Duration::from_millis(16)) > travel * 0.9);
        assert!(sheet.advance(t0 + Duration::from_secs_f32(GLIDE_OPEN)) <= travel * 0.1);
        let (mut least, mut last) = (f32::MAX, travel);
        for ms in (0..(2000.0 * GLIDE_OPEN) as u64).step_by(8) {
            let v = sheet.advance(t0 + Duration::from_millis(ms));
            // (at its very start a rounding may put it a hundred thousandth of a point back)
            assert!(v <= last + 1e-3, "{v} after {last}");
            least = least.min(v);
            last = v;
        }
        assert!(least >= 0.0 && !sheet.moving(), "the sheet passed its place: {least}");
        // flicked down it leaves at the finger's speed: further after 100 ms than when let go still
        s.sheet.set(0.0);
        s.hide_sheet(0.0);
        let (mut still, t1) = (s.sheet, Instant::now());
        s.show_sheet();
        s.sheet.set(0.0);
        s.hide_sheet(9000.0);
        let mut flicked = s.sheet;
        let at = |g: &mut Glide, t: Instant| g.advance(t + Duration::from_millis(100));
        assert!(at(&mut flicked, t1) > at(&mut still, t1));
        let mut most: f32 = 0.0;
        for ms in (0..1000).step_by(8) {
            most = most.max(flicked.advance(t1 + Duration::from_millis(ms)));
        }
        assert!(most <= travel && flicked.value == travel && !flicked.moving(), "{most}");
        // a page comes in from the right on the opening glide and goes on the closing one
        let before = Instant::now();
        let mut page = Page::new("weather", W);
        let t2 = Instant::now();
        assert!(page.at.advance(before + Duration::from_millis(16)) > W * 0.9);
        assert!(page.at.advance(t2 + Duration::from_secs_f32(GLIDE_OPEN)) <= W * 0.1);
        page.at.set(0.0);
        let before = Instant::now();
        page.send(W, 0.0);
        let t3 = Instant::now();
        assert!(page.at.advance(before + Duration::from_millis(16)) < W * 0.1);
        assert!(page.at.advance(t3 + Duration::from_secs_f32(GLIDE_CLOSE)) >= W * 0.9);
        assert!(page.at.advance(t3 + Duration::from_secs_f32(2.0 * GLIDE_CLOSE)) == W && !page.at.moving());
    }

    #[test]
    fn the_sheet_stands_on_the_foot_and_rides_on_the_keyboard() {
        // (9 Dec, faceplate 8332971, owner-store-add) Studio's card of Add an app: its foot 12 over
        // the keyboard's top edge, and 12 over the screen's foot while the keyboard is down
        let kb = keyboard::TOP as f32 / fp::SCALE;
        let top = studio::card_top(kb);
        assert_eq!(top + studio::CARD_H + studio::CARD_GAP, kb);
        assert_eq!(studio::card_top(H) + studio::CARD_H, H - 12.0);
        // its field 134 under its top, Add app and Cancel 4 apart, 8 in from its sides and foot
        assert_eq!(studio::card_field(top).1 - top, 134.0);
        let (cancel, add) = (studio::card_key(top, 1), studio::card_key(top, 0));
        assert_eq!((cancel.1 - add.1, cancel.0, cancel.1 + cancel.3 + 8.0), (67.0, studio::X + 8.0, top + studio::CARD_H));
        // the default look keeps its sheet: grab, field and key over the keyboard, then on the foot
        let mut s = store();
        s.sheet_open = true;
        s.typing = Some(Field::Address);
        let (grab, field, key) = s.sheet_parts();
        assert_eq!((field - grab, key - field), (10.0, 66.0));
        assert_eq!(key, kb - screen().safe_bottom - Store::key_h());
        assert_eq!(s.hit(180.0, field + 30.0), Target::SheetField);
        assert_eq!(s.hit(180.0, key + 25.0), Target::SheetKey);
        assert_eq!(s.hit(180.0, 200.0), Target::Scrim);
        s.typing = None;
        assert_eq!(s.sheet_parts().2, 707.0);
        // 4 + 4 + 2 + 64 + 2 + 81 high, 12 from the foot, 8 beyond
        assert_eq!(s.sheet_travel(), 177.0);
    }


    #[test]
    fn a_fetch_is_remembered_until_the_application_is_here() {
        let mut s = store();
        let b = index(&s, "browser");
        s.fetching.insert("browser".into(), Instant::now());
        s.asked.insert("browser".into());
        assert_eq!(s.state(&s.entries[b].clone()), KeyState::Busy);
        // the agent takes the screen: the bar is at rest again, the asking is kept
        s.leave();
        assert_eq!(s.state(&s.entries[b].clone()), KeyState::Get);
        assert!(s.asked.contains("browser"));
        // nothing has come yet: nothing lands
        s.arrivals();
        assert!(s.landed.is_empty());
        // the application is on the handset when the Store is seen again: it lands, once
        s.entries[b].installed = true;
        s.arrivals();
        assert!(s.landed.contains_key("browser") && s.asked.is_empty());
        assert_eq!(s.state(&s.entries[b].clone()), KeyState::Done, "for a moment the key shows the check mark");
        s.landed.clear();
        s.arrivals();
        assert!(s.landed.is_empty(), "an application that was here before does not land again");
    }

    #[test]
    fn a_game_that_arrives_is_in_the_arcade_and_a_notice_says_so() {
        let mut s = store();
        for id in ["moonlander", "weather"] {
            s.asked.insert(id.into());
            let i = index(&s, id);
            s.entries[i].installed = true;
        }
        s.arrivals();
        assert_eq!(s.notice.as_ref().map(|(name, _, _)| name.as_str()), Some("Moon Lander"));
        // it drops in from above on the glide, and standing it asks for no frames
        let n = s.notice.as_ref().unwrap().2;
        assert!(n.moving() && n.top() < parts::NOTICE_TOP);
        // nothing is said of Weather: on the handset Home shows only what is built for it
        s.notice = None;
        s.asked.insert("weather".into());
        s.arrivals();
        assert!(s.notice.is_none());
    }

    #[test]
    fn a_bar_away_from_its_key_opens_the_page_of_what_is_not_here() {
        let mut s = store();
        // Weather is the first bar and not on the handset
        s.tap(Target::Row(0));
        let page = s.page.as_ref().expect("its page");
        assert_eq!(page.id, "weather");
        assert_eq!((page.at.value, page.leaving), (W, false), "it comes from the right edge");
        assert!(s.on_page());
        // while it is open the touches are the page's
        assert_eq!(s.hit(28.0, 60.0), Target::PageBack);
        assert_eq!(s.hit(100.0, 740.0), Target::PageGet);
        assert_eq!(s.hit(300.0, 740.0), Target::PageAsk);
        assert_eq!(s.hit(8.0, 400.0), Target::PageGrip);
        assert_eq!(s.hit(200.0, 400.0), Target::PageBody);
        // back: it leaves to the right, and the list takes the touches again at once
        s.tap(Target::PageBack);
        assert!(s.page.as_ref().unwrap().leaving && !s.on_page());
        assert_eq!(s.hit(200.0, 250.0), Target::Row(0));
        // a bar's key fetches and opens no page
        s.page = None;
        let entry = s.entries[0].clone();
        s.tap(Target::RowKey(0));
        assert!(s.page.is_none());
        assert!(s.fetching.contains_key(&entry.id) || !s.message.is_empty());
    }

    #[test]
    fn an_application_that_is_here_opens_and_has_no_page() {
        let mut s = store();
        let w = index(&s, "weather");
        s.entries[w].installed = true;
        s.tap(Target::Row(0));
        assert!(s.page.is_none());
    }

    #[test]
    fn the_deck_of_a_page_stands_where_the_reference_measures_it() {
        let mut s = store();
        // handoff/screens/store-page.json: Get 12, 707, 251 × 81; the agent's key 267, 707, 81 × 81
        assert_eq!(s.page_deck(), (707.0, 251.0, 267.0));
        assert_eq!(s.page_window(), (100.0, 703.0));
        assert_eq!(fact_h(), 64.0);
        // the page scrolls only when what it holds is longer than its window
        s.page = Some(Page::new("weather", 0.0));
        s.page.as_mut().unwrap().content = 300.0;
        assert_eq!(s.page_most_scroll(), 0.0);
        s.page.as_mut().unwrap().content = 700.0;
        assert_eq!(s.page_most_scroll(), 700.0 + layout::STACK_LG - 603.0);
    }

    #[test]
    fn a_page_drawn_back_past_half_the_screen_leaves_and_short_of_it_returns() {
        let mut s = store();
        s.page = Some(Page::new("weather", 0.0));
        let down = |s: &mut Store, x: f32| s.touch(device::TOUCH_DOWN, (x * fp::SCALE) as i32, 800);
        let mv = |s: &mut Store, x: f32| s.touch(device::TOUCH_MOVE, (x * fp::SCALE) as i32, 800);
        let up = |s: &mut Store, x: f32| s.touch(device::TOUCH_UP, (x * fp::SCALE) as i32, 800);
        down(&mut s, 8.0);
        mv(&mut s, 60.0);
        // (from where the drag is recognised: the slop is taken out)
        assert!((s.page.as_ref().unwrap().at.value - 42.0).abs() < 0.01, "it follows the finger");
        std::thread::sleep(Duration::from_millis(120));
        mv(&mut s, 61.0);
        std::thread::sleep(Duration::from_millis(120));
        up(&mut s, 61.0);
        assert!(!s.page.as_ref().unwrap().leaving, "a short, slow draw lets it come back");
        s.page = Some(Page::new("weather", 0.0));
        down(&mut s, 8.0);
        mv(&mut s, 150.0);
        mv(&mut s, 250.0);
        up(&mut s, 250.0);
        assert!(s.page.as_ref().unwrap().leaving, "drawn past half the screen it goes");
    }

    #[test]
    fn no_release_fallback_and_background_download_state_transitions() {
        let mut s = store();
        // Known entry with a GitHub repo does not clear its spinner on leave()
        s.fetching.insert("hypernova".into(), Instant::now());
        s.downloading.insert("hypernova".into(), github::InstallStage::Checking);
        s.leave();
        assert!(s.fetching.contains_key("hypernova"), "active GitHub download survives focus loss");

        // NoRelease on catalog entry opens page and flips Get to Ask the agent
        let _ = s.worker_tx.send(github::WorkerMsg::InstallDone(github::InstallOutcome::NoRelease {
            key: "skybreak".into(),
            repo: "nskpaun/skybreak-arena".into(),
            reason: "No release binary yet".into(),
        }));
        assert!(s.poll_worker());
        assert_eq!(s.message, "No release binary yet");
        assert!(s.no_release.contains("skybreak"));
        assert_eq!(s.page.as_ref().map(|p| p.id.as_str()), Some("skybreak"));
        assert!(!s.fetching.contains_key("skybreak"));

        // NoRelease on sheet keeps sheet open with Ask the agent fallback
        s.page = None;
        s.show_sheet();
        s.sheet_busy = true;
        s.downloading.insert(SHEET_KEY.into(), github::InstallStage::Checking);
        let _ = s.worker_tx.send(github::WorkerMsg::InstallDone(github::InstallOutcome::NoRelease {
            key: SHEET_KEY.into(),
            repo: "nskpaun/skybreak-arena".into(),
            reason: "No release binary yet".into(),
        }));
        assert!(s.poll_worker());
        assert!(s.sheet_open);
        assert!(!s.sheet_busy);
        assert_eq!(s.sheet_no_release.as_deref(), Some("nskpaun/skybreak-arena"));
        assert_eq!(s.message, "No release binary yet");

        // Editing address clears sheet_no_release
        s.tap(Target::SheetField);
        s.input(Key::Typed('a'));
        assert!(s.sheet_no_release.is_none());
        assert!(s.message.is_empty());
    }

    #[test]
    fn install_done_ok_closes_sheet_and_refreshes_catalog() {
        let mut s = store();
        s.show_sheet();
        s.sheet_busy = true;
        s.address = "wonderdawg/violetos-hypernova".into();
        s.downloading.insert(SHEET_KEY.into(), github::InstallStage::Installing);
        let _ = s.worker_tx.send(github::WorkerMsg::InstallDone(github::InstallOutcome::Ok {
            key: SHEET_KEY.into(),
            pkg_id: "hypernova".into(),
            receipt_saved: true,
        }));
        assert!(s.poll_worker());
        assert!(!s.sheet_open);
        assert!(!s.sheet_busy);
        assert!(s.address.is_empty());
        assert!(s.message.is_empty());
    }

    #[test]
    fn installed_without_receipt_reports_success_and_missing_provenance() {
        let mut s = store();
        s.show_sheet();
        s.sheet_busy = true;
        let _ = s.worker_tx.send(github::WorkerMsg::InstallDone(github::InstallOutcome::Ok {
            key: SHEET_KEY.into(), pkg_id: "hypernova".into(), receipt_saved: false,
        }));
        assert!(s.poll_worker());
        assert!(!s.sheet_busy);
        assert!(!s.sheet_open);
        assert_eq!(s.message, "Installed; source receipt unavailable");
    }

    #[test]
    fn removable_app_opens_page_with_update_and_two_tap_remove() {
        let mut s = store();
        s.entries = catalogue::build_with_state(
            "ladybird\tLadybird\nnotes\tNotes\n",
            "@notes\ncaps:\n",
            "ladybird\t26214400\tBrowser\n",
            &[],
        );
        let b_idx = s.results().iter().position(|e| e.key == "browser").unwrap();
        // Tapping the row opens Page for a removable app (unlike built-in apps).
        s.tap(Target::Row(b_idx));
        assert_eq!(s.page.as_ref().map(|p| p.id.as_str()), Some("browser"));
        s.page.as_mut().unwrap().at.value = 0.0;

        // Drawing the Page computes hit bands for Update and Remove application.
        let mut cv = Canvas::new(violet::W, violet::H);
        let f = Typography::load();
        let entry = s.page_entry().unwrap().clone();
        let reach = s.draw_page(&mut cv, &f, &entry, 0.0);
        s.page.as_mut().unwrap().content = reach;
        let scroll = s.page_most_scroll();
        s.page.as_mut().unwrap().scroll = scroll;

        let bands = s.page.as_ref().unwrap().action_bands.borrow().clone();
        assert_eq!(bands.len(), 3);
        assert_eq!(bands[0].0, Target::PageUpdate);
        assert_eq!(bands[1].0, Target::PageRemove);
        assert_eq!(bands[2].0, Target::PageVersions);
        let update_y = (bands[0].1 + bands[0].2) / 2.0 - scroll;
        let remove_y = (bands[1].1 + bands[1].2) / 2.0 - scroll;
        assert_eq!(s.hit(180.0, update_y), Target::PageUpdate);
        assert_eq!(s.hit(180.0, remove_y), Target::PageRemove);

        // First Remove tap arms confirmation; second tap starts removal.
        s.tap(Target::PageRemove);
        assert!(s.page.as_ref().unwrap().confirm_remove);
        assert!(!s.removing.contains("browser"));
        s.tap(Target::PageRemove);
        assert!(s.removing.contains("browser"));
        assert!(s.fetching.contains_key("browser"));

        // Built-in app Page renders no Update/Remove bands.
        let _ = s.worker_tx.send(github::WorkerMsg::InstallDone(github::InstallOutcome::Uninstalled {
            key: "browser".into(),
            pkg_id: "ladybird".into(),
        }));
        assert!(s.poll_worker());
        assert!(!s.removing.contains("browser"));
        assert!(s.page.as_ref().unwrap().leaving);

        s.entries = catalogue::build_with_state("notes\tNotes\n", "@notes\ncaps:\n", "", &[]);
        s.page = Some(Page::new("notes", 0.0));
        let notes_entry = s.page_entry().unwrap().clone();
        s.draw_page(&mut cv, &f, &notes_entry, 0.0);
        assert!(s.page.as_ref().unwrap().action_bands.borrow().is_empty());
        assert_eq!(format_size(26_214_400), "25.0 MB");
    }
    #[test]
    fn version_selection_is_explicit_and_protected_updates_are_disabled() {
        let mut s = store();
        s.page = Some(Page::new("skybreak", 0.0));
        s.page.as_mut().unwrap().versions_loading = true;
        assert_eq!(s.wait(), Some(Duration::from_millis(60)), "version loading wakes the redraw loop");
        let mut cv = Canvas::new(violet::W, violet::H);
        let f = Typography::load();
        let entry = s.page_entry().unwrap().clone();
        s.draw_page(&mut cv, &f, &entry, 0.0);
        assert!(!s.page.as_ref().unwrap().action_bands.borrow().iter().any(|band| band.0 == Target::PageVersion(0)));
        let version = github::versions::Version {
            repo: "nskpaun/skybreak-arena".into(), tag: "v1".into(), commit: "a".repeat(40),
            asset: github::ReleaseAsset {
                name: "app-aarch64.elf".into(), url: "https://example.com/app.elf".into(),
                size: 100, kind: github::AssetKind::Elf, tag: Some("v1".into()),
                digest: Some("b".repeat(64)), policy: None,
            },
        };
        let _ = s.worker_tx.send(github::WorkerMsg::Versions {
            key: "another".into(), result: Ok(vec![version.clone()]),
        });
        assert!(s.poll_worker());
        assert!(s.page.as_ref().unwrap().versions.is_none());
        assert_eq!(s.wait(), Some(Duration::from_millis(60)), "an unrelated result cannot stop polling");
        let _ = s.worker_tx.send(github::WorkerMsg::Versions {
            key: "skybreak".into(), result: Ok(vec![version]),
        });
        assert!(s.poll_worker());
        assert!(!s.page.as_ref().unwrap().versions_loading);
        s.draw_page(&mut cv, &f, &entry, 0.0);
        assert!(s.page.as_ref().unwrap().action_bands.borrow().iter().any(|band| band.0 == Target::PageVersion(0)),
            "the result renders a selectable release on the next frame without any touch");
        s.select_version(&entry, 0);
        assert_eq!(s.page.as_ref().unwrap().confirm_version, Some(0));
        assert!(!s.fetching.contains_key("skybreak"), "first tap cannot install");
        s.tap(Target::PageBody);
        assert_eq!(s.page.as_ref().unwrap().confirm_version, None);
        let mut installed = entry;
        installed.installed = true;
        installed.removable = true;
        s.page.as_mut().unwrap().protected_update = true;
        s.select_version(&installed, 0);
        assert_eq!(s.page.as_ref().unwrap().confirm_version, None);
        assert!(!s.fetching.contains_key("skybreak"));
    }

}
