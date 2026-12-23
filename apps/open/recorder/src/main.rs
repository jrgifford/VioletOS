//! Recorder as Faceplate draws it (os/apps/recorder.js): the recordings, one recording, a
//! recording being made, and what was deleted. Capture and playback are audio.rs, untouched.
mod audio;
mod kit;
mod library;
mod motion;
mod studio;
use audio::{Capture, Player, Update};
use kit::{Item, Kit, Part, Size, H, W};
use library::{day, short, Clip, Library, COLUMNS, RATE};
use std::{
    cell::{Cell, RefCell},
    fs,
    hash::{Hash, Hasher},
    sync::{mpsc::RecvTimeoutError, Arc},
    time::{Duration, Instant},
};
use violet::{
    device,
    faceplate::{
        self as fp,
        parts::{self, Row, Tone, Trail, FULL},
        spring::Glide,
        tokens::{gesture, layout, press, size, space},
    },
    keyboard::{Key, Keyboard},
    Canvas, Fonts, Rect, Screen,
};
// the waveform's clock (perf-5): a clock locked to the frames
use violet::frame::Readout;

#[derive(Copy, Clone, PartialEq, Eq, Hash, Debug)]
enum Page {
    Library,
    Deleted,
    Live,
    Detail,
}

#[derive(Copy, Clone, PartialEq, Eq, Hash, Debug)]
enum Sheet {
    None,
    More,
    Options,
    Rename,
    Trim,
    Erase,
}

/// What a finger can be on.
#[derive(Copy, Clone, PartialEq, Eq, Hash, Debug)]
enum Hit {
    Back,
    /// The bar a search that found nothing offers: it hands the words to the agent.
    Offer,
    /// The search field, and the quiet key in it that clears it.
    Search,
    Clear,
    Record,
    Bar(usize),
    Deleted,
    Recover(usize),
    Erase,
    Pause,
    Finish,
    Play,
    More,
    CancelTrim,
    ApplyTrim,
    Undo,
    /// A line of the menu.
    Item(usize),
    /// A part of the sheet.
    Part(usize),
    /// A row of the list in the sheet of options.
    Row(usize),
    /// Beside the menu or the sheet: it closes.
    Outside,
}

/// What a finger that is down is doing.
#[derive(Copy, Clone, PartialEq, Debug)]
enum Drag {
    None,
    Scroll,
    /// The waveform moves under the fixed playhead.
    Wave { from: usize, playing: bool },
    Overview,
    /// One of the two handles of a trim: the first (true) or the second.
    Handle(bool),
    /// The bar of the playback speed.
    Speed,
    /// A sheet pulled down by the finger (sheet.js): where it stood (a share of its way) and
    /// its way (logical px).
    Sheet { from: f32, travel: f32 },
    /// The strip at the left edge of a page from the right (the recently deleted, a
    /// recording): it draws the page back (os/pane.js grip). True when the list lies under it.
    Edge(bool),
}

struct Down {
    x: f32,
    y: f32,
    drag: Drag,
    moved: bool,
    /// The slop taken out once a sheet's drag was recognised.
    oy: f32,
    /// The finger's samples by the touch's own times (gesture.js Tracker).
    trail: fp::spring::Tracker,
}

/// A stand-in for the microphone where there is none (the Mac host), as the reference has
/// one: the same syllables, a column every twentieth of a second. With a limit it gives that
/// many seconds and then no more, so a picture of it can be taken.
struct StandIn {
    columns: Vec<f32>,
    given: usize,
    limit: Option<usize>,
    next: Instant,
}

/// `VIOLET_RECORDER_INPUT=simulated` or `simulated:4.2` (seconds, then it holds).
fn stand_in_asked(value: Option<&str>) -> Option<Option<f32>> {
    let rest = value?.strip_prefix("simulated")?;
    match rest.strip_prefix(':') {
        Some(seconds) => seconds.parse().ok().map(Some),
        None if rest.is_empty() => Some(None),
        None => None,
    }
}

struct Notice {
    heading: String,
    message: String,
    /// The recording that comes back with Undo.
    undo: Option<usize>,
    until: Instant,
}

struct Recorder {
    book: Library,
    page: Page,
    sheet: Sheet,
    index: usize,
    capture: Option<Capture>,
    stand_in: Option<StandIn>,
    simulated: Option<Option<f32>>,
    finishing: bool,
    paused: bool,
    samples: usize,
    levels: Vec<f32>,
    pcm: Arc<Vec<i16>>,
    player: Option<Player>,
    position: usize,
    trim: Option<(usize, usize)>,
    name: String,
    /// What is typed into "Search recordings", and whether the field has the caret.
    search: String,
    typing: bool,
    /// How far the keyboard is up, 0 to 1: the deck rides on it and its key gives way.
    keyboard: Keyboard,
    on_keys: bool,
    notice: Option<Notice>,
    /// The list's physics (thrown, past its ends and back).
    scroll: fp::scroll::Scroller,
    /// The touch being handled was sampled at this time (`Event::t_us`).
    stamp: u64,
    /// The film of the bar that hands an empty search to the agent.
    offer: fp::parts::OfferClock,
    active: bool,
    swipe: fp::swipe::SwipeRow,
    /// The frame of the bar that may be swiped aside, as it stood when the finger came down.
    swiped: Option<Rect>,
    pressed: Option<Hit>,
    down: Option<Down>,
    /// The sheet on the screen: the one asked for (`sheet`), or one on its way down.
    drawn: Sheet,
    /// How far the drawn sheet stands under its place, and the menu's scale and fade (round 27:
    /// they come and go on the glide).
    rise: motion::Rise,
    pop: motion::Pop,
    /// A page from the right drawn back by its edge (logical px from its place): one to one
    /// with the finger, gliding back with the hand's speed when let go short (os/pane.js).
    carry: Glide,
    /// The keys going down and coming back on the spring `press` (2 px an edge).
    presses: parts::Presses,
    /// The page the keys were last drawn on: a page drawn anew has its keys at rest.
    keys_page: std::cell::Cell<Option<Page>>,
    /// The hand that drew a page away: its speed and how far it had it (logical px), once.
    thrown: (f32, f32),
    /// The menu is drawn here at rest while it scales, then put on the screen.
    scratch: std::cell::RefCell<Option<Canvas>>,
    /// What the scratch picture holds: the menu with this line pressed (drawn once a change,
    /// not every frame it scales: perf-6).
    scratch_holds: Cell<Option<Option<usize>>>,
    /// The time the waveform is drawn at, and its clock (perf-5).
    readout: Readout,
    wave_t: f32,
    /// The recordings the list shows, worked out once per change of the library or of the
    /// search, with the fingerprint of what they came from (perf-12: a Vec and lowercased
    /// strings several times a frame).
    shown_list: RefCell<(u64, Vec<usize>)>,
    /// What a bar of the list says, per recording (the day, the time, the fitted title), kept
    /// until its recording changes (perf-12).
    bar_words: RefCell<Vec<(u64, String, String, String)>>,
    /// The parts of the sheet drawn, kept until what they say changes (perf-12).
    parts_kept: RefCell<Option<(u64, Vec<Part>)>>,
    /// The row to what was deleted, by the count it shows (perf-12).
    deleted_kept: RefCell<Option<(usize, Row)>>,
    /// Counts changes to the keyboard's own picture (a key under a finger, the letter shown
    /// over it), which the frame's key cannot see.
    keyboard_gen: u64,
    /// The instant of the frame being drawn (`frame::time`, set by `tick`).
    at: Instant,
}

/// What the microphone hears now, 0 to 1: its peak while a recording runs, nothing while it
/// is paused or there is none. Home's tile moves with it (HANDOFF round 15).
#[allow(dead_code)]
fn level_now(app: &Recorder) -> f32 {
    let recording = (app.capture.is_some() || app.stand_in.is_some()) && !app.paused && !app.finishing;
    if recording { app.levels.last().copied().unwrap_or(0.).clamp(0., 1.) } else { 0. }
}

/// The keys of the deck carry a word, or their icon alone: one setting, and it shows at once.
fn word(label: &'static str) -> &'static str {
    if fp::look().settings.is("recKeys", "icons") { "" } else { label }
}

/// The height of the Record key: a module, 63 in Studio (owner-recorder).
fn record_height() -> f32 {
    if studio::on() { fp::studio::KEY_H } else { Size::Key.height() }
}

/// The search field's height: a control, 52 in Studio.
fn field_height() -> f32 {
    if studio::on() { fp::studio::FIELD_H } else { size::CONTROL_MD }
}

fn bar_height() -> f32 {
    2. * layout::PAD + fp::t().heading.line + layout::STACK_XS + fp::t().caption.line
}

/// Where the waveform and the time under it stand between a heading and the deck.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Stage {
    wave: f32,
    height: f32,
    clock: f32,
    /// The overview strip with its two handles, while trimming.
    overview: Option<f32>,
}

/// Where the heading of a page stands (it has no title): 16 under the bar of 48 that holds
/// the back key (recorder-detail measures 100). A page's title stands higher since round 25
/// (`parts::title_top(true)`), the heading of a recording does not.
fn page_top() -> f32 {
    parts::title_top(false) + size::CONTROL_MD
}

/// The waveform is four and a half modules high where there is room, never under two, and
/// stands with the time in the middle of what the heading and the deck leave free.
fn stage(page: bool, deck_rows: usize, trimming: bool) -> Stage {
    let u = kit::module();
    // (a recording's page in Studio has its heading in two lines of 22)
    let lines = if page && studio::on() { studio::HEADING_LINE } else { fp::t().readout_sm.line };
    let top = if page { page_top() } else { parts::title_top(false) } + 2. * lines + layout::STACK_MD;
    let bottom = kit::deck_top(deck_rows) - layout::SEAM - layout::STACK_LG;
    let trim = if trimming { layout::STACK_MD + size::CONTROL_MD + layout::STACK_SM + fp::t().data.line } else { 0. };
    let rest = layout::STACK_MD + fp::t().readout_lg.line + trim;
    let height = (bottom - top - rest).clamp(2. * u, 4.5 * u);
    let wave = top + ((bottom - top - rest - height) / 2.).max(0.);
    let clock = wave + height + layout::STACK_MD;
    Stage { wave, height, clock, overview: trimming.then_some(clock + fp::t().readout_lg.line + layout::STACK_MD) }
}

const PIXELS_A_SECOND: f32 = 60.;

/// How far behind the latest report (a buffer of the microphone, a chunk of the player) the
/// waveform is shown, in seconds: a report's worth, so it never shows what was not heard yet,
/// and a frame more, so a report that comes a little late never holds it still for a frame
/// (perf-5: with no room it stopped and went on whenever a buffer was late).
fn wave_lag(report: f64) -> f64 {
    report + violet::frame::PERIOD.as_secs_f64()
}

/// The waveform that slides under a fixed playhead (`drawWave` in the reference, as written):
/// thin round bars, what was heard in ink and what is to come in grey, on its time scale.
fn wave(cv: &mut Canvas, k: &Kit, levels: &[f32], t: f32, y: f32, height: f32) {
    let g = fp::g();
    // a canvas has whole pixels: its height rounds, and it stands on a whole device pixel
    let (y, h) = ((y * fp::SCALE).floor() / fp::SCALE, height.round());
    let (cx, ruler) = ((W / 2.).round(), space::S24 + space::S2);
    let (base, bar) = (h - ruler, size::STROKE_MARK);
    let (mid, amp) = (base / 2., base / 2. - space::S12);
    let rate = COLUMNS as f32;
    let dev = |v: f32| v * fp::SCALE;
    let to_come = kit::over(g.chassis, g.line_strong);
    // (round 42, the owner: "all the dotted stuff is no longer our visual identity") in Studio
    // silence is one quiet line across, under the sound, and there are no hairlines
    let studio = studio::on();
    if studio {
        cv.fill(fp::bounds(0., y + mid.round() - 0.5, W, size::STROKE_HAIR), to_come);
    }
    if !levels.is_empty() {
        let first = ((t - cx / PIXELS_A_SECOND) * rate).floor().max(0.) as usize;
        let last = (((t + (W - cx) / PIXELS_A_SECOND) * rate).ceil().max(0.) as usize).min(levels.len() - 1);
        for (i, level) in levels.iter().enumerate().take(last + 1).skip(first) {
            // on a whole device pixel: the wave slides 2 device px every frame, at any speed
            // of playback, with no hiccup where the reference's whole points rounded
            let x = fp::snap(cx + (i as f32 / rate - t) * PIXELS_A_SECOND);
            let half = (level * amp).max(bar / 2.);
            let tone = if x <= cx { g.ink_1 } else { to_come };
            // a bar with round ends: two discs and what lies between them
            let (r, top, foot) = (dev(bar / 2.), dev(y + mid - half), dev(y + mid + half));
            cv.circle(dev(x), top + r, r, tone);
            cv.circle(dev(x), foot - r, r, tone);
            cv.fill(Rect::new((dev(x) - r) as i32, (top + r).round() as i32, (dev(x) + r) as i32, (foot - r).round() as i32), tone);
        }
    }
    // the time scale lies under the sound, on the line the playhead stands on; and the same
    // line lies over it (round 27, "the recorder app misses a top line": the sound lies between two)
    let line = kit::stack(g.chassis, &[g.line]);
    if !studio {
        cv.fill(fp::bounds(0., y + base, W, size::STROKE_HAIR), line);
        cv.fill(fp::bounds(0., y, W, size::STROKE_HAIR), line);
    }
    let fine = fp::Style { tracking_em: 0., ..fp::t().fine };
    let from = (((t - cx / PIXELS_A_SECOND) * 2.).floor() / 2.).max(0.);
    let mut half_seconds = (from * 2.) as i32;
    while half_seconds as f32 / 2. <= t + (W - cx) / PIXELS_A_SECOND + 0.5 {
        let second = half_seconds as f32 / 2.;
        let x = fp::snap(cx + (second - t) * PIXELS_A_SECOND);
        let whole = half_seconds % 2 == 0;
        let tick = if whole { ruler - space::S4 - space::S2 } else { space::S4 + size::STROKE_HAIR };
        cv.fill(fp::bounds(x, y + base, size::STROKE_HAIR, tick), to_come);
        if !studio {
            cv.fill(fp::bounds(x, y + base, size::STROKE_HAIR, size::STROKE_HAIR), kit::stack(g.chassis, &[g.line, g.line_strong]));
        }
        if whole {
            k.f.label(cv, fine, &short(second), x + space::S4, y + h - (space::S8 - size::STROKE_HAIR) - k.baseline(fine), g.ink_2);
        }
        half_seconds += 1;
    }
    // the playhead: orange is now
    cv.fill(fp::bounds(cx - bar / 2., y, bar, base), g.accent);
    cv.circle(dev(cx), dev(y + base), dev(space::S4), g.accent);
}

/// The whole recording in one strip (`drawOverview`): what is played, what is to come, and
/// what a trim leaves out.
fn overview(cv: &mut Canvas, levels: &[f32], duration: f32, t: f32, trim: Option<(f32, f32)>, x0: f32, y: f32, w: f32) {
    let g = fp::g();
    let (h, bar) = (size::CONTROL_MD, size::STROKE_MARK);
    let dev = |v: f32| v * fp::SCALE;
    let mut x = 1.;
    while x < w && !levels.is_empty() && duration > 0. {
        let time = x / w * duration;
        let level = levels[((time * COLUMNS as f32) as usize).min(levels.len() - 1)];
        let half = (level * (h / 2. - space::S4)).max(bar / 2.);
        let inside = trim.is_none_or(|(a, b)| time >= a && time <= b);
        let tone = if !inside { kit::over(g.chassis, g.line) } else if time <= t { g.ink_1 } else { kit::over(g.chassis, g.line_strong) };
        let (r, top, foot) = (dev(bar / 2.), dev(y + h / 2. - half), dev(y + h / 2. + half));
        cv.circle(dev(x0 + x), top + r, r, tone);
        cv.circle(dev(x0 + x), foot - r, r, tone);
        cv.fill(Rect::new((dev(x0 + x) - r) as i32, (top + r).round() as i32, (dev(x0 + x) + r) as i32, (foot - r).round() as i32), tone);
        x += 3.;
    }
    let at = if duration > 0. { (t / duration * w).round() } else { 0. };
    cv.fill(fp::bounds(x0 + at - bar / 2., y, bar, h), g.accent);
}

impl Recorder {
    fn new(book: Library, simulated: Option<Option<f32>>) -> Self {
        Self {
            book,
            page: Page::Library,
            sheet: Sheet::None,
            index: 0,
            capture: None,
            stand_in: None,
            simulated,
            finishing: false,
            paused: false,
            samples: 0,
            levels: vec![],
            pcm: Arc::default(),
            player: None,
            position: 0,
            trim: None,
            name: String::new(),
            search: String::new(),
            typing: false,
            keyboard: Keyboard::with_action("done"),
            on_keys: false,
            notice: None,
            scroll: fp::scroll::Scroller::new(1.0, 0.0),
            stamp: 0,
            offer: Default::default(),
            active: true,
            swipe: Default::default(),
            swiped: None,
            pressed: None,
            down: None,
            drawn: Sheet::None,
            rise: Default::default(),
            carry: Glide::at(0.),
            presses: Default::default(),
            keys_page: Default::default(),
            thrown: (0., 0.),
            pop: Default::default(),
            scratch: Default::default(),
            scratch_holds: Cell::new(None),
            readout: Readout::default(),
            wave_t: 0.0,
            shown_list: RefCell::new((0, Vec::new())),
            bar_words: RefCell::new(Vec::new()),
            parts_kept: RefCell::new(None),
            deleted_kept: RefCell::new(None),
            keyboard_gen: 0,
            at: Instant::now(),
        }
    }

    fn list(&self, deleted: bool) -> Vec<usize> {
        self.book.clips.iter().enumerate().filter(|(_, r)| r.deleted == deleted).map(|(i, _)| i).collect()
    }

    /// The recordings of the list: all of them, or those the search finds by name or by day.
    fn shown(&self) -> Vec<usize> {
        self.shown_ref().clone()
    }

    /// What the list shows comes from: the search and every recording's name, day and place.
    fn list_print(&self) -> u64 {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.search.trim().hash(&mut h);
        for r in &self.book.clips {
            (r.deleted, &r.title, r.created).hash(&mut h);
        }
        h.finish()
    }

    /// The recordings of the list, worked out again only when the library or the search changed.
    fn shown_ref(&self) -> std::cell::Ref<'_, Vec<usize>> {
        let print = self.list_print();
        if self.shown_list.borrow().0 != print || print == 0 {
            let q = self.search.trim().to_lowercase();
            let mut kept = self.shown_list.borrow_mut();
            kept.1.clear();
            for (i, r) in self.book.clips.iter().enumerate() {
                if !r.deleted && (q.is_empty() || r.title.to_lowercase().contains(&q) || day(r.created).to_lowercase().contains(&q)) {
                    kept.1.push(i);
                }
            }
            kept.0 = print;
        }
        std::cell::Ref::map(self.shown_list.borrow(), |kept| &kept.1)
    }

    /// How many recordings were deleted (and may come back).
    fn deleted_count(&self) -> usize {
        self.book.clips.iter().filter(|r| r.deleted).count()
    }

    fn searching(&self) -> bool {
        !self.search.trim().is_empty()
    }

    /// How far the keyboard is up under the first screen, 0 to 1.
    fn lifted(&self) -> f32 {
        if self.page == Page::Library && (self.typing || (self.keyboard.moving() && self.sheet != Sheet::Rename)) { self.keyboard.up() } else { 0. }
    }

    /// The top of the deck's row on the first screen: it rides on the keyboard and stays as
    /// high as it is.
    fn deck_row(&self) -> f32 {
        // (the room under the deck closes to one small step as the keyboard comes up: round 18)
        let up = self.lifted();
        // (Studio: the key is 63 high and its foot 21 over the edge, owner-recorder)
        let foot = if studio::on() { studio::KEY_FOOT - (studio::KEY_FOOT - space::S8) * up.clamp(0., 1.) } else { violet::keyboard::foot(up) };
        H - violet::keyboard::HEIGHT * up - foot - violet::keyboard::key_height(record_height(), up)
    }

    /// The key across that row: its top and its height. While the keyboard is up the key is
    /// a control high, in the middle of its row (HANDOFF round 17; `notes-typing.json`).
    fn record_frame(&self) -> (f32, f32) {
        // (the row gets low with the key: it ends 8 above the keyboard, design 2 December)
        let h = violet::keyboard::key_height(record_height(), self.lifted());
        (self.deck_row(), h)
    }

    /// The search field under the headline, pinned with it: 8 under the title (Round 23, the
    /// pattern's head).
    fn search_top(&self) -> f32 {
        if studio::on() { studio::SEARCH_TOP } else { parts::head_follows(false) }
    }

    fn set_typing(&mut self, on: bool) {
        if on && !self.typing {
            self.keyboard = Keyboard::with_action("search");
        }
        // the keyboard rises and falls by itself; the deck's key rides on it (round 18)
        if on { self.keyboard.show() } else if self.typing { self.keyboard.hide() }
        self.typing = on;
        self.on_keys &= on;
    }

    fn say(&mut self, heading: &str, message: &str) {
        self.notice = Some(Notice { heading: heading.into(), message: message.into(), undo: None, until: Instant::now() + Duration::from_secs(4) });
    }

    /// A recording goes to Recently deleted, and can come back.
    fn delete_clip(&mut self, index: usize) {
        self.book.clips[index].deleted = true;
        self.save();
        self.notice = Some(Notice { heading: "Recording deleted".into(), message: String::new(), undo: Some(index), until: Instant::now() + Duration::from_secs(4) });
    }

    fn save(&mut self) {
        if self.book.save().is_err() {
            self.say("Nothing was saved", "The library could not be written")
        }
    }

    fn open(&mut self, i: usize) {
        match self.book.clips[i].read() {
            Ok(pcm) => {
                self.levels = self.book.clips[i].levels(&pcm);
                self.pcm = Arc::new(pcm);
                self.index = i;
                self.position = 0;
                self.readout.reset(0.0);
                self.wave_t = 0.0;
                self.trim = None;
                self.page = Page::Detail;
            }
            Err(_) => self.say("Not opened", "The audio could not be read"),
        }
    }

    fn close_detail(&mut self) {
        self.player = None;
        self.trim = None;
        self.sheet = Sheet::None;
        self.page = Page::Library;
        self.pcm = Arc::default();
        self.levels.clear();
    }

    fn play(&mut self) {
        if self.player.take().is_some() {
            return;
        }
        let (a, b) = self.trim.unwrap_or((0, self.pcm.len()));
        if self.position + RATE / 20 >= b {
            self.position = a
        }
        self.position = self.position.clamp(a, b);
        self.readout.reset(self.position as f64 / RATE as f64);
        self.player = Some(Player::start(&self.book.clips[self.index], self.pcm.clone(), self.position, b));
    }

    fn seek(&mut self, pos: usize) {
        let playing = self.player.take().is_some();
        let (a, b) = self.trim.unwrap_or((0, self.pcm.len()));
        self.position = pos.clamp(a, b);
        if playing {
            self.play()
        }
    }

    fn rec(&mut self) {
        let mut id = self.book.next;
        while fs::metadata(library::path(id)).is_ok() {
            id += 1
        }
        self.book.next = id;
        self.samples = 0;
        self.levels.clear();
        self.readout.reset(0.0);
        self.wave_t = 0.0;
        self.paused = false;
        self.finishing = false;
        self.page = Page::Live;
        // recording begins
        fp::feel::haptic("commit");
        match self.simulated {
            Some(limit) => {
                let columns = library::voice_peaks(&library::voice(600., id as u32));
                self.stand_in = Some(StandIn { columns, given: 0, limit: limit.map(|s| (s * COLUMNS as f32).round() as usize), next: Instant::now() + Duration::from_millis(1000 / COLUMNS as u64) });
            }
            None => self.capture = Some(Capture::start(id)),
        }
    }

    /// A recording has ended with `length` samples kept (or none): it joins the library.
    fn keep(&mut self, id: u64, length: Option<usize>, seed: Option<u32>, interrupted: bool) {
        self.page = Page::Library;
        match length {
            Some(n) if n >= RATE * 3 / 10 || (interrupted && n > 0) => {
                let mut clip = Clip::new(id, n, violet::time::now_utc());
                clip.seed = seed;
                let said = format!("{} · {}", clip.title, short(clip.duration()));
                self.book.clips.insert(0, clip);
                self.book.next = id + 1;
                self.save();
                // a recording kept
                fp::feel::haptic("success");
                if interrupted {
                    self.say("Recording interrupted", "What was heard is kept")
                } else {
                    self.say("Saved", &said)
                }
            }
            Some(_) if !interrupted => {
                let _ = fs::remove_file(library::path(id));
                self.say("Nothing was saved", "The recording was too short")
            }
            other => {
                if other == Some(0) {
                    let _ = fs::remove_file(library::path(id));
                }
                self.say("Nothing was saved", "Check the microphone and the storage")
            }
        }
    }

    fn finish(&mut self) {
        if self.finishing {
            return;
        }
        if let Some(cap) = &self.capture {
            self.finishing = true;
            cap.finish()
        } else if self.stand_in.take().is_some() {
            let id = self.book.next;
            self.keep(id, Some(self.samples), Some(id as u32), false);
        }
    }

    /// Bring everything to the frame `now` (`violet::frame::time`: the grid instant of the
    /// frame to be drawn, so every movement steps one period a frame, diag-perf M1). True when
    /// something on the screen changed.
    fn tick(&mut self, now: Instant) -> bool {
        self.at = now;
        let mut changed = false;
        let mut stopped = None;
        if let Some(capture) = &self.capture {
            while let Ok(u) = capture.updates.try_recv() {
                changed = true;
                match u {
                    Update::Samples(n, p, at) => {
                        self.samples = n;
                        self.levels.push(p);
                        self.readout.report(n as f64 / RATE as f64, at, 1.0, wave_lag(1.0 / COLUMNS as f64));
                    }
                    Update::Stopped(result, written) => {
                        stopped = Some((result, written));
                        break;
                    }
                }
            }
        }
        if let Some((result, written)) = stopped {
            self.capture = None;
            let id = self.book.next;
            match result {
                Ok(n) => self.keep(id, Some(n), None, false),
                Err(_) => self.keep(id, written, None, true),
            }
        }
        if let Some(sim) = &mut self.stand_in {
            let wall = Instant::now();
            if self.paused {
                sim.next = wall + Duration::from_millis(1000 / COLUMNS as u64);
            }
            while !self.paused && wall >= sim.next && sim.limit.is_none_or(|limit| sim.given < limit) {
                // one column of the stand-in's own waveform for every twentieth of a second
                self.levels.push(sim.columns[sim.given % sim.columns.len()]);
                sim.given += 1;
                self.samples = sim.given * RATE / COLUMNS;
                self.readout.report(self.samples as f64 / RATE as f64, sim.next, 1.0, wave_lag(1.0 / COLUMNS as f64));
                sim.next += Duration::from_millis(1000 / COLUMNS as u64);
                changed = true;
            }
        }
        if let Some(p) = &self.player {
            let (pos, at) = p.heard();
            if pos != self.position {
                self.position = pos;
                // (a chunk of 20 ms, at the speed it plays)
                let speed = f64::from(p.speed);
                self.readout.report(pos as f64 / RATE as f64, at, speed, wave_lag(0.02) * speed);
                changed = true;
            }
            if let Ok(result) = p.done.try_recv() {
                self.player = None;
                changed = true;
                if result.is_err() {
                    self.say("Not played", "There is no sound output")
                }
            }
        }
        // the waveform's time at this frame: the clock while it records or plays, else where it is
        let t = match self.page {
            Page::Live => self.readout.frame(now),
            Page::Detail if self.player.is_some() => self.readout.frame(now),
            Page::Detail => {
                self.readout.reset(self.position as f64 / RATE as f64);
                self.readout.shown()
            }
            _ => 0.0,
        } as f32;
        changed |= t != self.wave_t;
        self.wave_t = t;
        if self.notice.as_ref().is_some_and(|n| Instant::now() >= n.until) {
            self.notice = None;
            changed = true;
        }
        if self.scroll.moving() {
            self.scroll.step(now);
            changed = true;
        }
        if self.keyboard.moving() {
            self.keyboard.advance(now);
            changed = true;
        }
        if self.sheet == Sheet::Rename || self.typing {
            let (keys, redraw) = self.keyboard.tick();
            if redraw || !keys.is_empty() {
                self.keyboard_gen += 1;
                changed = true;
            }
            for key in keys {
                self.type_key(key);
            }
        }
        // the bar's film plays while a search finds nothing: a frame when it steps (12 a
        // second), not at every frame of the panel (perf-8)
        let offered = self.page == Page::Library && self.searching() && self.shown_ref().is_empty();
        self.offer.track(if offered { Some(self.search.trim()) } else { None });
        changed |= self.offer.changed();
        changed |= self.settle(now);
        if self.carry.moving() {
            self.carry.advance(now);
            changed = true;
        }
        // a key on its way down or back (drawn where its spring has it)
        changed |= self.presses.moving();
        changed
    }

    /// The recording is being made and heard now (not paused, not finishing).
    fn recording(&self) -> bool {
        (self.capture.is_some() && !self.finishing) || self.stand_in.as_ref().is_some_and(|s| s.limit.is_none_or(|l| s.given < l))
    }

    /// How far a key stands down now, held or not (on the spring `press`).
    /// (9 Dec, item 38) How much of its pressed tone a key shows now (`Presses::tone`).
    fn tone(&self, hit: Hit) -> f32 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (hit, "tone").hash(&mut h);
        self.presses.tone(h.finish(), self.pressed == Some(hit))
    }

    fn travel(&self, hit: Hit) -> f32 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        hit.hash(&mut h);
        self.presses.travel(h.finish(), self.pressed == Some(hit))
    }

    /// The page from the right as a finger draws it back (or as it glides back): how far it
    /// stands from its place, logical px. None while it is in its place.
    fn carried(&self) -> Option<f32> {
        (self.carry.value != 0. || self.carry.moving()).then_some(self.carry.value)
    }

    /// The hand that drew the page away: its speed and how far it had it, once.
    fn take_thrown(&mut self) -> (f32, f32) {
        std::mem::take(&mut self.thrown)
    }

    /// The page under a page from the right (the recordings, as going back finds them).
    fn draw_under(&mut self, cv: &mut Canvas, k: &Kit, fonts: &Fonts) {
        let (page, pressed) = (self.page, self.pressed.take());
        let scroll = (page == Page::Deleted).then(|| self.scroll.clone());
        if scroll.is_some() {
            self.scroll.set(0.);
        }
        self.page = Page::Library;
        self.paint(cv, k, fonts);
        self.page = page;
        self.pressed = pressed;
        if let Some(scroll) = scroll {
            self.scroll = scroll;
        }
    }

    /// How long the screen may rest before something on it moves by itself.
    fn rest(&self) -> Option<Duration> {
        // the waveform runs on its clock at every frame while it records or plays in front,
        // and until it has caught up with what was heard (perf-5)
        let sounding = match self.page {
            Page::Live => (self.recording() && !self.paused) || self.readout.moving(),
            Page::Detail => self.player.is_some(),
            _ => false,
        };
        if sounding || self.swipe.animating() || self.scroll.moving() || self.keyboard.moving() || self.rise.moving() || self.pop.moving() || self.carry.moving() || self.presses.moving() {
            return Some(violet::frame::due());
        }
        // the microphone's reports while it records behind a page that does not show them, and
        // its last one as it finishes (the recording is kept when it comes, not at the next
        // touch: finishing is not recording, and without this the loop slept on its input)
        let mut wait = if self.capture.is_some() || self.recording() || self.player.is_some() { Some(Duration::from_millis(50)) } else { None };
        let mut sooner = |d: Duration| wait = Some(wait.map_or(d, |w| w.min(d)));
        // the offer's film: when it steps, 12 times a second (perf-8)
        if let Some(d) = self.offer.next_change() {
            sooner(d)
        }
        if let Some(n) = &self.notice {
            sooner(n.until.saturating_duration_since(Instant::now()))
        }
        if self.sheet == Sheet::Rename || self.typing {
            if let Some(at) = self.keyboard.next_tick() {
                sooner(at.saturating_duration_since(Instant::now()))
            }
        }
        wait
    }

    // ------------------------------------------------------------ where things stand

    /// The window the list scrolls in: under the pinned head, over the deck.
    fn window(&self) -> (f32, f32) {
        if self.page == Page::Deleted {
            return (page_top() + 2. * fp::t().readout_sm.line + layout::STACK_MD, kit::deck_top(1) - layout::SEAM);
        }
        if studio::on() {
            return (studio::LIST_TOP, self.deck_row() - layout::SEAM);
        }
        (parts::head_foot(false, size::CONTROL_MD), self.deck_row() - layout::SEAM)
    }

    /// The row to what was deleted, made again only when the count changes (perf-12).
    fn deleted_row(&self) -> std::cell::Ref<'_, Row> {
        let count = self.deleted_count();
        if self.deleted_kept.borrow().as_ref().is_none_or(|(n, _)| *n != count) {
            let row = Row::new("Recently deleted").icon("trash").value(count.to_string()).trail(Trail::Chevron);
            *self.deleted_kept.borrow_mut() = Some((count, row));
        }
        std::cell::Ref::map(self.deleted_kept.borrow(), |kept| &kept.as_ref().unwrap().1)
    }

    /// The tops of the bars of the list, the top of the row "Recently deleted" if it is there,
    /// and the height of it all; in the list's own coordinates.
    fn place(&self, k: &Kit) -> (Vec<f32>, Option<f32>, f32) {
        let (count, deleted, height) = self.layout(k);
        let step = bar_height() + layout::SEAM;
        ((0..count).map(|i| i as f32 * step).collect(), deleted, height)
    }

    /// `place` with nothing allocated: how many bars (the n-th stands at n times a bar and a
    /// seam), the top of the row "Recently deleted", and the height of it all.
    fn layout(&self, k: &Kit) -> (usize, Option<f32>, f32) {
        let count = self.shown_ref().len();
        let step = bar_height() + layout::SEAM;
        // nothing to show is one line
        let mut foot = if count == 0 && self.searching() { fp::parts::offer_height() } else if count == 0 { fp::t().readout_sm.line } else { count as f32 * step - layout::SEAM };
        let deleted = (self.deleted_count() > 0 && !self.searching()).then(|| {
            let top = foot + layout::STACK_LG;
            foot = top + self.deleted_row().height(&k.f, FULL);
            top
        });
        (count, deleted, foot + layout::STACK_LG)
    }

    fn deleted_rows(&self) -> Vec<Row> {
        self.list(true).iter().map(|&i| Row::new(self.book.clips[i].title.clone()).caption(format!("{} · {}", day(self.book.clips[i].created), short(self.book.clips[i].duration())))).collect()
    }

    fn most_scroll(&self, k: &Kit) -> f32 {
        let (top, bottom) = self.window();
        let height = match self.page {
            Page::Library => self.layout(k).2,
            Page::Deleted => parts::list_height(&k.f, &self.deleted_rows(), FULL) + layout::STACK_LG,
            _ => 0.,
        };
        (height - (bottom - top)).max(0.)
    }

    /// The frame on the screen of a bar of the list, by its place in the list.
    fn bar_frame(&self, k: &Kit, row: usize) -> Option<(f32, f32, f32, f32)> {
        let (top, _) = self.window();
        if row >= self.layout(k).0 {
            return None;
        }
        let at = row as f32 * (bar_height() + layout::SEAM);
        // (where it is drawn: at the list's offset snapped to the device pixel)
        Some((layout::MARGIN, top + at - fp::snap(self.scroll.offset()), FULL, bar_height()))
    }

    fn deck_rows(&self) -> usize {
        if self.page == Page::Detail && self.trim.is_some() { 2 } else { 1 }
    }

    fn stage(&self) -> Stage {
        stage(self.page == Page::Detail, self.deck_rows(), self.trim.is_some())
    }

    fn menu_items() -> [Item; 5] {
        [
            Item { word: "Rename", glyph: Some("edit") },
            Item { word: "Trim", glyph: Some("expand") },
            Item { word: "Speed and sound", glyph: Some("sliders") },
            Item { word: "Duplicate", glyph: Some("copy") },
            Item { word: "Delete", glyph: None },
        ]
    }

    fn menu_frame(&self, k: &Kit) -> (f32, f32, f32, f32) {
        kit::menu_frame(&k.f, &Self::menu_items(), self.more_frame())
    }

    /// The key the menu opens at (the deck's fourth column).
    fn more_frame(&self) -> (f32, f32, f32, f32) {
        let (x, w) = kit::columns(3, 1);
        (x, kit::deck_top(1), w, Size::Key.height())
    }

    fn sheet_parts(&self) -> std::cell::Ref<'_, Vec<Part>> {
        self.parts_of(self.sheet)
    }

    /// The parts of `sheet` (the one asked for, or one on its way down), made again only when
    /// what they say changed (a sheet is drawn every frame it moves: perf-12).
    fn parts_of(&self, sheet: Sheet) -> std::cell::Ref<'_, Vec<Part>> {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        sheet.hash(&mut h);
        if let Some(r) = self.book.clips.get(self.index) {
            (r.speed.to_bits(), r.skip, r.enhance).hash(&mut h);
        }
        (&self.name, self.trim, self.pcm.len()).hash(&mut h);
        let print = h.finish();
        if self.parts_kept.borrow().as_ref().is_none_or(|(p, _)| *p != print) {
            let made = self.make_parts(sheet);
            *self.parts_kept.borrow_mut() = Some((print, made));
        }
        std::cell::Ref::map(self.parts_kept.borrow(), |kept| &kept.as_ref().unwrap().1)
    }

    fn make_parts(&self, sheet: Sheet) -> Vec<Part> {
        let key = |word, tone| Part::Key { word, tone };
        match sheet {
            Sheet::Options => {
                let r = &self.book.clips[self.index];
                let switch = |on: bool| Trail::Switch(if on { 1. } else { 0. });
                vec![
                    Part::Bar { share: (r.speed - 0.5) / 1.5, value: format!("{}", r.speed), unit: "×", glyph: "forward" },
                    Part::Rows(vec![
                        Row::new("Skip silence").caption("Jumps over the pauses").trail(switch(r.skip)),
                        Row::new("Enhance").caption("Less rumble, more level").trail(switch(r.enhance)),
                    ]),
                    key("Reset", Tone::Key),
                    key("Done", Tone::Strong),
                ]
            }
            Sheet::Rename => vec![Part::Field { label: "Name", value: self.name.clone() }, key("Save", Tone::Strong), key("Cancel", Tone::Key)],
            Sheet::Trim => {
                let (a, b) = self.trim.unwrap_or((0, self.pcm.len()));
                let at = |n: usize| short(n as f32 / RATE as f32);
                vec![
                    Part::Message { title: "Keep the selection".into(), text: format!("{} to {} of {}. The rest is removed.", at(a), at(b), at(self.pcm.len())) },
                    key("Trim original", Tone::Strong),
                    key("Save as new recording", Tone::Key),
                    key("Cancel", Tone::Key),
                ]
            }
            Sheet::Erase => vec![
                Part::Message { title: "Delete all for good?".into(), text: "These recordings are erased from this device. This cannot be undone.".into() },
                key("Delete all", Tone::Fault),
                key("Keep", Tone::Key),
            ],
            Sheet::None | Sheet::More => vec![],
        }
    }

    /// Where a sheet's stack ends: over the bottom edge, or over the keyboard it rides on.
    fn sheet_foot(&self) -> f32 {
        Self::foot_of(self.sheet)
    }

    fn foot_of(sheet: Sheet) -> f32 {
        let edge = if sheet == Sheet::Rename { violet::keyboard::TOP as f32 / fp::SCALE } else { H };
        edge - layout::MARGIN.max(fp::tokens::device::HANDSET.safe_bottom)
    }

    /// Bring what is drawn of the sheets and the menu to what is asked for (round 27: a sheet
    /// rises from the bottom edge and goes back down on the glide, a menu scales and fades in
    /// and out). True while something of it moves or what is drawn changed.
    fn settle(&mut self, now: Instant) -> bool {
        let is_sheet = |s: Sheet| !matches!(s, Sheet::None | Sheet::More);
        let before = self.drawn;
        self.pop.turn(self.sheet == Sheet::More, now);
        self.pop.advance(now);
        if is_sheet(self.sheet) {
            if self.drawn != self.sheet && is_sheet(self.drawn) && self.rise.opening() {
                // one sheet in the place of another: the new one stands where the old one was
                self.drawn = self.sheet;
            } else if self.drawn != self.sheet || !self.rise.opening() {
                self.drawn = self.sheet;
                self.rise.open(now);
            }
        } else if is_sheet(self.drawn) {
            if self.rise.opening() {
                self.rise.close(now);
            }
            if self.rise.gone() {
                self.drawn = Sheet::None;
            }
        }
        self.rise.advance(now);
        if is_sheet(self.drawn) && self.rise.gone() {
            self.drawn = Sheet::None;
        }
        self.drawn != before || self.rise.moving() || self.pop.moving()
    }

    /// The menu as it stands in its movement: at rest drawn as it is; scaling, drawn at rest
    /// into the scratch screen and put on the screen round the corner nearest its key.
    fn draw_menu(&self, cv: &mut Canvas, k: &Kit, scale: f32, alpha: f32) {
        let pressed = match self.pressed {
            Some(Hit::Item(i)) if self.sheet == Sheet::More => Some(i),
            _ => None,
        };
        let frame = self.menu_frame(k);
        if scale >= 0.999 && alpha >= 0.999 {
            kit::menu(cv, &k.f, &Self::menu_items(), frame, pressed);
            return;
        }
        let mut scratch = self.scratch.borrow_mut();
        let s = scratch.get_or_insert_with(|| Canvas::new(cv.w, cv.h));
        if (s.w, s.h) != (cv.w, cv.h) {
            *s = Canvas::new(cv.w, cv.h);
            self.scratch_holds.set(None);
        }
        let (x, y, w, h) = frame;
        let plate = fp::bounds(x, y, w, h);
        // the menu at rest is drawn into the scratch picture once (and again when a line is
        // pressed), not at every frame it scales (perf-6)
        if self.scratch_holds.get() != Some(pressed) {
            s.fill(plate, fp::b().strong);
            kit::menu(s, &k.f, &Self::menu_items(), frame, pressed);
            self.scratch_holds.set(Some(pressed));
        }
        // the corner nearest the key (`openAt`: --_ox, --_oy)
        let (ax, ay, _, ah) = self.more_frame();
        let ox = if (x - ax).abs() < 0.5 { x } else { x + w };
        let oy = if y >= ay + ah { y } else { y + h };
        motion::scaled(cv, s, plate, fp::look().corner.tile * fp::SCALE, (ox * fp::SCALE, oy * fp::SCALE), scale, alpha);
    }

    // ------------------------------------------------------------ drawing

    /// The application went behind another, or came back: nothing is held, a bar swiped
    /// away is gone, and a key held as it went is at rest when it is seen again.
    fn let_go(&mut self) {
        self.keyboard.cancel_emoji_touch();
        self.down = None;
        self.pressed = None;
        self.presses.clear();
        // (the look may change while another application is in front)
        self.scratch_holds.set(None);
        self.bar_words.borrow_mut().clear();
        if let Some(i) = self.swipe.committed() {
            self.delete_clip(i);
        }
        self.swipe.clear();
    }

    fn draw(&self, cv: &mut Canvas, k: &Kit, fonts: &Fonts) {
        self.settle_keys();
        self.paint(cv, k, fonts);
    }

    /// The page in view as it stands (the keys as their springs have them).
    fn paint(&self, cv: &mut Canvas, k: &Kit, fonts: &Fonts) {
        self.paint_page(cv, k);
        self.paint_over(cv, k, fonts, true);
    }

    /// The page alone: the ground and what the page in view shows.
    fn paint_page(&self, cv: &mut Canvas, k: &Kit) {
        parts::ground(cv);
        match self.page {
            Page::Library => self.draw_library(cv, k),
            Page::Deleted => self.draw_deleted(cv, k),
            Page::Live => self.draw_live(cv, k),
            Page::Detail => self.draw_detail(cv, k),
        }
    }

    /// What lies over the page: the menu, a sheet and its scrim (laid here when `scrim`; not
    /// when the page was put on the screen with it already, `kit::scrim_over`), the keyboard or
    /// the home indicator, a notice.
    fn paint_over(&self, cv: &mut Canvas, k: &Kit, fonts: &Fonts, scrim: bool) {
        // the menu and the sheet where their movement has them (round 27)
        if let Some((scale, alpha)) = self.pop.frame(self.at) {
            self.draw_menu(cv, k, scale, alpha);
        }
        if let Some(share) = self.sheet_share() {
            // the scrim clears with the sheet's place, not on a timer
            if scrim {
                kit::scrim(cv, 1. - share);
            }
            let pressed = match self.pressed {
                Some(Hit::Part(i)) if self.drawn == self.sheet => Some(i),
                _ => None,
            };
            let (list, foot) = (self.parts_of(self.drawn), Self::foot_of(self.drawn));
            // its way: from its place to under the bottom edge, its grab line included; on
            // whole device pixels, its words moved with it pixel for pixel (no shimmer)
            let top = kit::sheet_tops(&k.f, &list, foot).first().copied().unwrap_or(foot) - 2. * space::S4;
            let way = fp::snap(share * (H - top));
            cv.shifted(fp::px(way), |cv| kit::sheet(cv, k, &list, foot + way, pressed, self.drawn != Sheet::Erase));
        }
        if self.sheet == Sheet::Rename || ((self.typing || self.keyboard.moving()) && self.page == Page::Library) {
            self.keyboard.draw(cv, fonts)
        } else {
            fp::home_indicator(cv)
        }
        if let Some(n) = &self.notice {
            kit::notice(cv, &k.f, &n.heading, &n.message, n.undo.map(|_| "Undo"), self.pressed == Some(Hit::Undo));
        }
    }

    /// How far the sheet on the screen stands under its place (0 at rest, 1 gone), if one is.
    fn sheet_share(&self) -> Option<f32> {
        (!matches!(self.drawn, Sheet::None | Sheet::More)).then(|| self.rise.value().clamp(0., 1.))
    }

    fn bar(&self, cv: &mut Canvas, k: &Kit, index: usize, y: f32, pressed: bool) {
        let (f, bx) = (&k.f, fp::b());
        let clip = &self.book.clips[index];
        if studio::on() {
            return self.studio_bar(cv, k, index, y, pressed);
        }
        fp::plate(cv, fp::bounds(layout::MARGIN, y, FULL, bar_height()), if pressed { bx.key_pressed } else { bx.key });
        let (heading, fine) = (fp::t().heading, fp::t().fine);
        let (left, right, top) = (layout::MARGIN + layout::PAD_LG, layout::MARGIN + FULL - layout::PAD_LG, y + layout::PAD);
        // what it says is worked out once for as long as the recording stays (perf-12)
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (&clip.title, clip.created, clip.duration().to_bits(), heading.size.to_bits(), fine.size.to_bits()).hash(&mut h);
        let print = h.finish();
        let mut words = self.bar_words.borrow_mut();
        if words.len() <= index {
            words.resize_with(self.book.clips.len().max(index + 1), || (0, String::new(), String::new(), String::new()));
        }
        let kept = &mut words[index];
        if kept.0 != print || print == 0 {
            let date = day(clip.created).to_lowercase();
            let room = right - left - space::S12 - f.width(fine, &date);
            *kept = (print, f.fit(heading, &clip.title, room), date, short(clip.duration()));
        }
        let (_, title, date, time) = &*kept;
        f.label(cv, heading, title, left, top, bx.ink_1);
        f.label_end(cv, fine, date, right, k.top_beside(fine, heading, top), bx.ink_2);
        f.label(cv, parts::caption_style(), time, left, top + heading.line + layout::STACK_XS, bx.ink_2);
    }

    /// A recording's row in Studio (studio::row), its words kept as long as it stays.
    fn studio_bar(&self, cv: &mut Canvas, k: &Kit, index: usize, y: f32, pressed: bool) {
        let f = &k.f;
        let clip = &self.book.clips[index];
        let (text, fine) = (fp::studio::text_style(), fp::t().fine);
        let room = FULL - 2. * studio::ROW_IN;
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (&clip.title, clip.created, clip.duration().to_bits(), "studio").hash(&mut h);
        let print = h.finish();
        let mut words = self.bar_words.borrow_mut();
        if words.len() <= index {
            words.resize_with(self.book.clips.len().max(index + 1), || (0, String::new(), String::new(), String::new()));
        }
        let kept = &mut words[index];
        if kept.0 != print || print == 0 {
            let date = day(clip.created).to_lowercase();
            *kept = (print, f.fit(text, &clip.title, room - space::S12 - f.width(fine, &date)), date, short(clip.duration()));
        }
        let (_, title, date, time) = &*kept;
        let top = y + layout::PAD;
        studio::row(cv, f, layout::MARGIN, y, FULL, bar_height(), title, date, time, k.top_beside(fine, text, top), pressed);
    }

    fn draw_library(&self, cv: &mut Canvas, k: &Kit) {
        let f = &k.f;
        if studio::on() {
            let all: f32 = self.list(false).iter().map(|&i| self.book.clips[i].duration()).sum();
            studio::head(cv, f, &studio::mmss(all), &studio::counts(self.list(false).len()));
            studio::search(cv, f, layout::MARGIN, self.search_top(), FULL, "Search recordings", &self.search, self.typing);
        } else {
            parts::title(cv, f, "Recordings", false);
            parts::search(cv, f, layout::MARGIN, self.search_top(), FULL, "Search recordings", &self.search, self.typing);
        }
        let (top, bottom) = self.window();
        let clip = cv.clip();
        // (9 Dec, evening, the scroll edge: faceplate 3b48da0) in Studio what scrolls runs on under
        // Record to the screen's bottom edge (never under the keyboard); the key floats over it
        let low = if studio::on() && self.lifted() <= 0. { H } else { bottom };
        cv.set_clip(clip.intersect(fp::bounds(layout::MARGIN, top, FULL, low - top)));
        let (count, deleted, _) = self.layout(k);
        // the list stands at its offset on whole device pixels, its words moved with it
        // (diag-look: they stepped a logical pixel at a time against their bars)
        let off = fp::snap(self.scroll.offset());
        let origin = top - off;
        let step = bar_height() + layout::SEAM;
        cv.shifted(-fp::px(off), |cv| {
            if count == 0 && self.searching() {
                // a search that found nothing offers to look further: the bar that hands it to the agent
                fp::parts::offer(cv, f, layout::MARGIN, origin, FULL, "Ask the agent", self.search.trim(), self.offer.frame(), false, self.pressed == Some(Hit::Offer));
            } else if count == 0 {
                f.label(cv, fp::t().readout_sm, "No recordings", layout::MARGIN + layout::PAD, origin, fp::g().ink_1);
            }
            // only the bars in the window (and in what is drawn now: the clip)
            let shown = self.shown_ref();
            let seen = cv.clip();
            for (n, &i) in shown.iter().enumerate() {
                let y = origin + n as f32 * step;
                let r = fp::bounds(layout::MARGIN, y, FULL, bar_height());
                if y < low && y + bar_height() > top && r.touches(seen) {
                    self.bar(cv, k, i, y, self.pressed == Some(Hit::Bar(i)));
                }
            }
            if let Some(at) = deleted {
                parts::list(cv, f, layout::MARGIN, origin + at, FULL, std::slice::from_ref(&*self.deleted_row()), (self.pressed == Some(Hit::Deleted)).then_some(0));
            }
        });
        // (the row being swiped aside is moved as pixels, where it was drawn)
        self.swipe.draw(cv);
        if let Some(row) = self.swiped.filter(|_| self.swipe.committed().is_none()) {
            kit::round_corners(cv, row);
        }
        cv.set_clip(clip);
        parts::round_window(cv, layout::MARGIN, top, FULL, low - top);
        if studio::on() {
            // the ground under the pinned head once the list is scrolled, and over the last of
            // what runs on under Record, each only while something is under it
            let (head, foot) = fp::studio::edges(off, (self.layout(k).2 - (bottom - top)).max(0.));
            fp::studio::head_edge_at(cv, top, head);
            fp::studio::foot_edge(cv, if self.lifted() > 0. { bottom } else { self.record_frame().0 }, foot);
        }
        let ((y, h), held) = (self.record_frame(), self.pressed == Some(Hit::Record));
        if studio::on() {
            // (Studio: the key always carries its word, recKeys is the system's own form's)
            studio::record_key(cv, f, layout::MARGIN, y, FULL, h, "Record", if held { press::TRAVEL } else { 0. }, self.tone(Hit::Record));
            return;
        }
        // the accent key: lit from its corner and grained (round 25, `parts::key_plate`)
        kit::key_toned(cv, f, layout::MARGIN, y, FULL, h, Size::Key, word("Record"), Some("record"), Tone::Accent, held);
    }

    fn draw_deleted(&self, cv: &mut Canvas, k: &Kit) {
        let f = &k.f;
        self.back(cv);
        kit::heading(cv, f, "Recently deleted", "kept until you clear them", page_top());
        let (top, bottom) = self.window();
        let rows = self.deleted_rows();
        let clip = cv.clip();
        cv.set_clip(clip.intersect(fp::bounds(layout::MARGIN, top, FULL, bottom - top)));
        if rows.is_empty() {
            kit::empty(cv, f, "trash", "Nothing here", "Deleted recordings appear here", layout::MARGIN + layout::PAD, top + layout::STACK_XL);
        } else {
            // on whole device pixels, its words moved with it (as the recordings' list)
            let off = fp::snap(self.scroll.offset());
            cv.shifted(-fp::px(off), |cv| {
                let tops = parts::list(cv, f, layout::MARGIN, top - off, FULL, &rows, None);
                // each row ends in a small key that brings its recording back
                let (w, bx) = (Size::Sm.width(f, "Recover"), fp::b());
                for (n, (&i, row)) in self.list(true).iter().zip(&tops).enumerate() {
                    let h = tops[n + 1] - row;
                    let held = self.pressed == Some(Hit::Recover(i));
                    kit::key_in(cv, f, layout::MARGIN + FULL - layout::PAD_LG - w, row + (h - Size::Sm.height()) / 2., w, Size::Sm.height(), Size::Sm, "Recover", None, Some(if held { bx.recess } else { bx.key_well }), bx.ink_1, held);
                }
            });
        }
        cv.set_clip(clip);
        parts::round_window(cv, layout::MARGIN, top, FULL, bottom - top);
        let y = kit::deck_top(1);
        if rows.is_empty() {
            // nothing to delete: the key lies in the recess and cannot be pressed
            kit::key_in(cv, f, layout::MARGIN, y, FULL, Size::Key.height(), Size::Key, "Delete all", None, Some(fp::b().recess), fp::b().ink_4, false);
        } else {
            kit::key_moving(cv, f, layout::MARGIN, y, FULL, Size::Key, "Delete all", None, Tone::Fault, self.pressed == Some(Hit::Erase), self.travel(Hit::Erase));
        }
    }

    /// The time in minutes, seconds and tenths, in the middle, all of it one size.
    fn clock(&self, cv: &mut Canvas, k: &Kit, samples: usize, y: f32) {
        // figures of one width (`tabular-nums`), so the time does not tremble as it runs
        let (f, style) = (&k.f, fp::t().readout_lg);
        let tenths = samples * 10 / RATE;
        let text = format!("{}.{}", short((tenths / 10) as f32), tenths % 10);
        let cell = kit::tabular(style);
        let width = |c: char| if c.is_ascii_digit() { cell } else { f.width(style, c.encode_utf8(&mut [0; 4])) };
        let mut x = (W - text.chars().map(width).sum::<f32>()) / 2.;
        for c in text.chars() {
            let mut one = [0; 4];
            let one = c.encode_utf8(&mut one);
            f.label(cv, style, one, x + (width(c) - f.width(style, one)) / 2., y, fp::g().ink_1);
            x += width(c);
        }
    }

    fn draw_live(&self, cv: &mut Canvas, k: &Kit) {
        let f = &k.f;
        let secondary = if self.stand_in.is_some() { "today · simulated input" } else { "today" };
        kit::heading(cv, f, &format!("Recording {}", self.book.next), secondary, parts::title_top(false));
        // the wave and the time where the clock locked to the frames has them (perf-5)
        let (stage, t) = (self.stage(), self.wave_t);
        wave(cv, k, &self.levels, t, stage.wave, stage.height);
        self.clock(cv, k, (f64::from(t) * RATE as f64).round() as usize, stage.clock);
        let y = kit::deck_top(1);
        let ((x, w), (x2, w2)) = (kit::columns(0, 3), kit::columns(3, 1));
        let (label, glyph) = if self.paused { ("Resume", "play") } else { ("Pause", "pause") };
        kit::key_moving(cv, f, x, y, w, Size::Key, word(label), Some(glyph), Tone::Key, self.pressed == Some(Hit::Pause), self.travel(Hit::Pause));
        kit::key_moving(cv, f, x2, y, w2, Size::Key, "", Some("check"), Tone::Strong, self.pressed == Some(Hit::Finish), self.travel(Hit::Finish));
    }

    /// The back key of a page: the system's, or Studio's (44, the key's corner).
    fn back(&self, cv: &mut Canvas) {
        if studio::on() {
            studio::back(cv, self.pressed == Some(Hit::Back), self.travel(Hit::Back));
        } else {
            parts::back_moving(cv, self.pressed == Some(Hit::Back), self.travel(Hit::Back));
        }
    }

    /// The key that plays: a grey key, or in Studio the black one.
    fn play_key(&self, cv: &mut Canvas, k: &Kit, x: f32, y: f32, w: f32, word: &str, glyph: &str) {
        let pressed = self.pressed == Some(Hit::Play);
        if studio::on() {
            let (fill, ink) = studio::play_tones(pressed);
            kit::key_in_moving(cv, &k.f, x, y, w, Size::Key.height(), Size::Key, word, Some(glyph), Some(fill), ink, self.travel(Hit::Play));
        } else {
            kit::key_moving(cv, &k.f, x, y, w, Size::Key, word, Some(glyph), Tone::Key, pressed, self.travel(Hit::Play));
        }
    }

    fn draw_detail(&self, cv: &mut Canvas, k: &Kit) {
        let f = &k.f;
        let r = &self.book.clips[self.index];
        // where it plays: the clock locked to the frames while it plays (perf-5)
        let t = self.wave_t;
        self.back(cv);
        if studio::on() {
            studio::heading(cv, f, &r.title, &format!("{} · {}", day(r.created), short(r.duration())), page_top());
        } else {
            kit::heading(cv, f, &r.title, &format!("{} · {}", day(r.created), short(r.duration())), page_top());
        }
        let stage = self.stage();
        wave(cv, k, &self.levels, t, stage.wave, stage.height);
        self.clock(cv, k, (f64::from(t) * RATE as f64).round() as usize, stage.clock);
        let playing = self.player.is_some();
        let glyph = if playing { "pause" } else { "play" };
        if let (Some(y), Some((a, b))) = (stage.overview, self.trim) {
            let (x, w) = (layout::INSET, W - 2. * layout::INSET);
            let seconds = |n: usize| n as f32 / RATE as f32;
            overview(cv, &self.levels, r.duration(), t, Some((seconds(a), seconds(b))), x, y, w);
            for at in [a, b] {
                let hx = x + w * at as f32 / self.pcm.len().max(1) as f32;
                fp::inner(cv, fp::bounds(hx - space::S12 / 2., y, space::S12, size::CONTROL_MD), fp::g().strong);
            }
            let (data, line) = (fp::t().data, y + size::CONTROL_MD + layout::STACK_SM);
            f.label(cv, data, &short(t), x, line, fp::g().ink_2);
            f.label_end(cv, data, &short(r.duration()), x + w, line, fp::g().ink_2);
            let tags: Vec<String> = [(r.speed != 1.).then(|| format!("{}×", r.speed)), r.skip.then(|| "skip silence".to_string()), r.enhance.then(|| "enhanced".to_string())].into_iter().flatten().collect();
            f.label_mid(cv, data, &tags.join(" · "), x, x + w, line, fp::g().ink_2);
            let (top, low) = (kit::deck_top(2), kit::deck_top(1));
            self.play_key(cv, k, layout::MARGIN, top, FULL, if playing { "Pause" } else { "Play selection" }, glyph);
            let ((x1, w1), (x2, w2)) = (kit::columns(0, 2), kit::columns(2, 2));
            kit::key_moving(cv, f, x1, low, w1, Size::Key, "Cancel", None, Tone::Key, self.pressed == Some(Hit::CancelTrim), self.travel(Hit::CancelTrim));
            kit::key_moving(cv, f, x2, low, w2, Size::Key, "Trim", None, Tone::Strong, self.pressed == Some(Hit::ApplyTrim), self.travel(Hit::ApplyTrim));
        } else {
            // the same two keys as while recording: the wide one runs it, the black one holds everything else
            let y = kit::deck_top(1);
            let ((x, w), (x2, w2)) = (kit::columns(0, 3), kit::columns(3, 1));
            self.play_key(cv, k, x, y, w, word(if playing { "Pause" } else { "Play" }), glyph);
            if studio::on() {
                let pressed = self.pressed == Some(Hit::More);
                let (fill, ink) = studio::more_tones(pressed);
                kit::key_in_moving(cv, f, x2, y, w2, Size::Key.height(), Size::Key, "", Some("more"), Some(fill), ink, self.travel(Hit::More));
            } else {
                kit::key_moving(cv, f, x2, y, w2, Size::Key, "", Some("more"), Tone::Strong, self.pressed == Some(Hit::More), self.travel(Hit::More));
            }
        }
    }

    // ------------------------------------------------------------ touch

    fn notice_key(&self, k: &Kit) -> Option<(f32, f32, f32, f32)> {
        let n = self.notice.as_ref()?;
        n.undo?;
        // only its frame, nothing drawn (perf-12: a canvas was made for it at every touch)
        parts::notice_frames(&k.f, &n.heading, &n.message, Some("Undo"), parts::NOTICE_TOP).1
    }

    /// What is under a point.
    fn hit(&self, k: &Kit, x: f32, y: f32) -> Option<Hit> {
        let within = |(fx, fy, fw, fh): (f32, f32, f32, f32)| x >= fx && x < fx + fw && y >= fy && y < fy + fh;
        if let Some((kx, ky, kw, kh)) = self.notice_key(k) {
            let grow = (size::TARGET - kh) / 2.;
            if within((kx - grow, ky - grow, kw + 2. * grow, size::TARGET)) {
                return Some(Hit::Undo);
            }
        }
        match self.sheet {
            Sheet::None => {}
            Sheet::More => {
                let frame = self.menu_frame(k);
                return Some(if within(frame) { Hit::Item((((y - frame.1) / size::ROW_SM) as usize).min(Self::menu_items().len() - 1)) } else { Hit::Outside });
            }
            _ => {
                let list = self.sheet_parts();
                let tops = kit::sheet_tops(&k.f, &list, self.sheet_foot());
                let part = list.iter().zip(&tops).position(|(p, top)| within((layout::MARGIN, *top, FULL, p.height(&k.f))));
                if let Some((Part::Rows(rows), top)) = part.map(|n| (&list[n], tops[n])) {
                    let mut edge = top;
                    for (n, row) in rows.iter().enumerate() {
                        edge += row.height(&k.f, FULL);
                        if y < edge {
                            return Some(Hit::Row(n));
                        }
                    }
                }
                return Some(part.map_or(Hit::Outside, Hit::Part));
            }
        }
        let deck = kit::deck_top(1);
        let in_deck = y >= deck && y < deck + Size::Key.height() && (layout::MARGIN..layout::MARGIN + FULL).contains(&x);
        let (top, bottom) = self.window();
        match self.page {
            Page::Library => {
                let (ry, rh) = self.record_frame();
                if y >= ry && y < ry + rh && (layout::MARGIN..layout::MARGIN + FULL).contains(&x) {
                    return Some(Hit::Record);
                }
                let field = self.search_top();
                if y >= field && y < field + field_height() && (layout::MARGIN..layout::MARGIN + FULL).contains(&x) {
                    return Some(if !self.search.is_empty() && parts::search_clear_hit(x, layout::MARGIN, FULL) { Hit::Clear } else { Hit::Search });
                }
                if y < top || y >= bottom || !(layout::MARGIN..layout::MARGIN + FULL).contains(&x) {
                    return None;
                }
                let at = y - top + self.scroll.offset();
                let (tops, deleted, _) = self.place(k);
                if self.searching() && self.shown().is_empty() && at >= 0. && at < fp::parts::offer_height() {
                    return Some(Hit::Offer);
                }
                if let Some(row) = tops.iter().position(|t| at >= *t && at < t + bar_height()) {
                    return self.shown().get(row).map(|&i| Hit::Bar(i));
                }
                deleted.filter(|t| at >= *t && at < t + self.deleted_row().height(&k.f, FULL)).map(|_| Hit::Deleted)
            }
            Page::Deleted => {
                if parts::back_hit(x, y) {
                    return Some(Hit::Back);
                }
                let list = self.list(true);
                if in_deck {
                    return (!list.is_empty()).then_some(Hit::Erase);
                }
                if y < top || y >= bottom || list.is_empty() {
                    return None;
                }
                let rows = self.deleted_rows();
                let mut edge = top - self.scroll.offset();
                for (row, &i) in rows.iter().zip(&list) {
                    let h = row.height(&k.f, FULL);
                    if y >= edge && y < edge + h {
                        // the small key, and the minimum target round it
                        return (x >= layout::MARGIN + FULL - layout::PAD_LG - Size::Sm.width(&k.f, "Recover") - space::S12).then_some(Hit::Recover(i));
                    }
                    edge += h;
                }
                None
            }
            Page::Live => in_deck.then(|| if x >= kit::columns(3, 1).0 { Hit::Finish } else { Hit::Pause }),
            Page::Detail => {
                if parts::back_hit(x, y) {
                    return Some(Hit::Back);
                }
                if self.trim.is_some() {
                    let upper = kit::deck_top(2);
                    if y >= upper && y < upper + Size::Key.height() {
                        return Some(Hit::Play);
                    }
                    return in_deck.then(|| if x >= kit::columns(2, 2).0 { Hit::ApplyTrim } else { Hit::CancelTrim });
                }
                in_deck.then(|| if x >= kit::columns(3, 1).0 { Hit::More } else { Hit::Play })
            }
        }
    }

    /// What a finger that comes down here may go on to drag.
    fn drag_at(&self, k: &Kit, x: f32, y: f32) -> Drag {
        if self.sheet == Sheet::Options {
            let list = self.sheet_parts();
            let tops = kit::sheet_tops(&k.f, &list, self.sheet_foot());
            if y >= tops[0] && y < tops[0] + list[0].height(&k.f) {
                return Drag::Speed;
            }
        }
        // a sheet with a grab line follows a finger that pulls it down (sheet.js); "Delete
        // all for good?" must be answered, and Rename stands on the keyboard
        if matches!(self.sheet, Sheet::Options | Sheet::Trim) && self.drawn == self.sheet {
            let (list, foot) = (self.sheet_parts(), self.sheet_foot());
            let top = kit::sheet_tops(&k.f, &list, foot).first().copied().unwrap_or(foot) - 2. * space::S4;
            if y >= top {
                return Drag::Sheet { from: self.rise.value(), travel: H - top };
            }
        }
        if self.sheet != Sheet::None {
            return Drag::None;
        }
        let (top, bottom) = self.window();
        // a page from the right is drawn back by the strip at its left edge (pane.js grip)
        if matches!(self.page, Page::Deleted | Page::Detail) && x < fp::back::edge() && y >= parts::TOP {
            return Drag::Edge(self.page == Page::Deleted && y >= top && y < bottom);
        }
        match self.page {
            Page::Library | Page::Deleted if y >= top && y < bottom => Drag::Scroll,
            Page::Detail => {
                let stage = self.stage();
                if y >= stage.wave && y < stage.wave + stage.height {
                    return Drag::Wave { from: self.position, playing: self.player.is_some() };
                }
                match (stage.overview, self.trim) {
                    (Some(oy), Some((a, b))) if y >= oy - space::S8 && y < oy + size::CONTROL_MD + space::S8 => {
                        let (x0, w) = (layout::INSET, W - 2. * layout::INSET);
                        let at = |n: usize| x0 + w * n as f32 / self.pcm.len().max(1) as f32;
                        // a handle is 12 wide and is taken from 16 to either side of it
                        let reach = space::S12 / 2. + space::S16;
                        let (da, db) = ((x - at(a)).abs(), (x - at(b)).abs());
                        if da.min(db) <= reach { Drag::Handle(da <= db) } else { Drag::Overview }
                    }
                    _ => Drag::None,
                }
            }
            _ => Drag::None,
        }
    }

    fn overview_at(&self, x: f32) -> usize {
        let (x0, w) = (layout::INSET, W - 2. * layout::INSET);
        (((x - x0) / w).clamp(0., 1.) * self.pcm.len() as f32) as usize
    }

    fn speed_at(&mut self, x: f32) {
        let share = ((x - layout::MARGIN) / FULL).clamp(0., 1.);
        let speed = 0.5 + (share * 6.).round() / 4.;
        let r = &mut self.book.clips[self.index];
        if r.speed != speed {
            r.speed = speed;
            // a step of the slider: a firmer one at either end (slider.js)
            fp::feel::haptic(if speed <= 0.5 || speed >= 2.0 { "commit" } else { "tick" });
            let playing = self.player.take().is_some();
            if playing {
                self.play()
            }
        }
    }

    /// What a key is felt as on touch-down: Record (accent), Finish, More, Trim and the strong
    /// keys of a sheet (strong), Back (square); the others give nothing.
    fn key_feel(&self, hit: Hit) -> Option<&'static str> {
        let strong = match hit {
            Hit::Record | Hit::Finish | Hit::More | Hit::ApplyTrim | Hit::Back => true,
            Hit::Part(n) => matches!(self.sheet_parts().get(n), Some(Part::Key { tone: Tone::Strong | Tone::Accent, .. })),
            _ => false,
        };
        strong.then_some("press")
    }

    fn touch_down(&mut self, k: &Kit, x: f32, y: f32, device: (i32, i32)) {
        let now = Instant::now();
        let hit = self.hit(k, x, y);
        self.pressed = hit.filter(|h| !matches!(h, Hit::Outside));
        // the strong, accent and square keys are felt as they go down (fp-button's press)
        if let Some(feel) = self.pressed.and_then(|h| self.key_feel(h)) {
            fp::feel::haptic(feel);
        }
        let drag = if hit == Some(Hit::Undo) { Drag::None } else { self.drag_at(k, x, y) };
        // a bar of the list may be swiped aside: the row under the finger, where it stands now
        let mut target = None;
        if self.page == Page::Library && self.sheet == Sheet::None && drag == Drag::Scroll {
            if let Some(Hit::Bar(i)) = hit {
                let row = self.shown().iter().position(|&c| c == i);
                if let Some((bx, by, bw, bh)) = row.and_then(|row| self.bar_frame(k, row)) {
                    target = Some((i, fp::bounds(bx, by, bw, bh)));
                }
            }
        }
        self.swiped = target.map(|(_, frame)| frame);
        self.swipe.begin(target, device.0, device.1, fp::scroll::stamp(self.stamp, now));
        // a list still moving is caught where it is: that touch presses nothing
        let mut caught = false;
        let mut drag = drag;
        if matches!(drag, Drag::Scroll | Drag::Edge(true)) {
            let (top, bottom) = self.window();
            self.scroll.resize(bottom - top, self.most_scroll(k));
            caught = self.scroll.down(y, fp::scroll::stamp(self.stamp, now), now);
            if caught {
                drag = Drag::Scroll;
            }
        } else if self.scroll.moving() {
            let at = self.scroll.offset();
            self.scroll.set(at);
        }
        if caught {
            self.pressed = None;
            self.swipe.close();
            self.swiped = None;
        }
        let mut trail = fp::spring::Tracker::default();
        trail.start(fp::scroll::stamp(self.stamp, now), x, y);
        if let Drag::Sheet { from, .. } = drag {
            // a sheet on its way is caught where it is
            self.rise.hold(from);
        }
        let mut from = 0.;
        if matches!(drag, Drag::Edge(_)) && self.carry.moving() {
            // a page on its way back is caught where it is
            self.carry.set(self.carry.value);
            from = self.carry.value;
        }
        self.down = Some(Down { x, y, drag, moved: caught, oy: from, trail });
        match drag {
            Drag::Speed => self.speed_at(x),
            Drag::Overview => self.seek(self.overview_at(x)),
            _ => {}
        }
    }

    fn touch_move(&mut self, _k: &Kit, x: f32, y: f32, device: (i32, i32)) -> bool {
        if self.swipe.follow(device.0, device.1, fp::scroll::stamp(self.stamp, Instant::now())) {
            self.pressed = None;
            if let Some(down) = &mut self.down {
                down.moved = true;
            }
            return true;
        }
        let t_us = fp::scroll::stamp(self.stamp, Instant::now());
        let Some(down) = &mut self.down else { return false };
        down.trail.add(t_us, x, y);
        let (dx, dy) = (x - down.x, y - down.y);
        let mut changed = false;
        if dx.abs().max(dy.abs()) > press::CANCEL_DISTANCE && self.pressed.take().is_some() {
            changed = true;
        }
        match down.drag {
            Drag::Scroll => {
                if !down.moved && dy.abs() > gesture::SLOP && dy.abs() >= dx.abs() {
                    down.moved = true;
                    self.pressed = None;
                    self.swipe.close();
                }
                if down.moved {
                    // one to one with the finger, and it gives past its ends
                    self.scroll.moved(y, t_us);
                    changed = true;
                } else {
                    self.scroll.sample(y, t_us);
                }
            }
            Drag::Wave { from, .. } if dx.abs() >= size::STROKE_MARK || down.moved => {
                down.moved = true;
                self.pressed = None;
                self.player = None;
                let (a, b) = self.trim.unwrap_or((0, self.pcm.len()));
                self.position = ((from as f32 - dx / PIXELS_A_SECOND * RATE as f32).max(0.) as usize).clamp(a, b);
                changed = true;
            }
            Drag::Overview => {
                down.moved = true;
                let at = self.overview_at(x);
                self.seek(at);
                changed = true;
            }
            Drag::Handle(first) => {
                down.moved = true;
                self.player = None;
                let at = self.overview_at(x);
                if let Some((a, b)) = self.trim {
                    let gap = (RATE * 3 / 10).min(self.pcm.len());
                    let now = if first { (at.min(b.saturating_sub(gap)), b) } else { (a, at.max(a + gap).min(self.pcm.len())) };
                    // a handle moved is felt (recorder.js; the gap keeps it under 25 a second)
                    if Some(now) != self.trim {
                        fp::feel::haptic("tick");
                    }
                    self.trim = Some(now);
                    self.position = now.0;
                }
                changed = true;
            }
            Drag::Speed => {
                down.moved = true;
                self.speed_at(x);
                changed = true;
            }
            Drag::Edge(list) => {
                if !down.moved && dx.hypot(dy) > gesture::SLOP {
                    if dx > 0. && dx > dy.abs() {
                        down.moved = true;
                        self.pressed = None;
                        // (oy holds where the page was caught; the slop is taken out with it)
                        down.oy -= gesture::SLOP.min(dx);
                    } else if list && dy.abs() >= dx.abs() {
                        // it was the list the finger meant
                        down.drag = Drag::Scroll;
                        down.moved = true;
                        self.pressed = None;
                        self.scroll.moved(y, t_us);
                        return true;
                    } else {
                        down.drag = Drag::None;
                    }
                } else if list && !down.moved {
                    self.scroll.sample(y, t_us);
                }
                if down.moved && down.drag == Drag::Edge(list) {
                    // the page follows the finger one to one; leftward it resists
                    let v = down.oy + dx;
                    self.carry.set(if v < 0. { fp::spring::rubberband(v, W) } else { v });
                    changed = true;
                }
            }
            Drag::Sheet { from, travel } => {
                if !down.moved && dy.abs() > gesture::SLOP && dy.abs() > dx.abs() {
                    down.moved = true;
                    self.pressed = None;
                    // the slop is taken out, so the sheet does not jump as it starts
                    down.oy = dy.signum() * gesture::SLOP;
                }
                if down.moved {
                    // one to one with the finger; upward, past its place, it resists
                    let to = from * travel + dy - down.oy;
                    let to = if to < 0. { fp::spring::rubberband(to, travel) } else { to };
                    self.rise.hold(to / travel);
                    changed = true;
                }
            }
            _ => {}
        }
        changed
    }

    fn touch_up(&mut self, k: &Kit, x: f32, y: f32, device: (i32, i32)) {
        let pressed = self.pressed.take();
        let Some(mut down) = self.down.take() else { return };
        let now = Instant::now();
        down.trail.add(fp::scroll::stamp(self.stamp, now), x, y);
        if let Drag::Edge(_) = down.drag {
            let vx = down.trail.velocity().0;
            if down.moved {
                // let go: the page goes on iOS's rule
                let at = self.carry.value;
                // (9 Dec) iOS's rule (faceplate interactions.swipeBack, fp::back)
                let (leaves, thrown) = fp::back::release(&down.trail, at / W, W);
                if leaves {
                    fp::feel::haptic("tick");
                    self.thrown = (thrown.max(0.), at.max(0.));
                    self.carry.set(0.);
                    self.act(Hit::Back);
                } else {
                    self.carry.to(0., true, vx, now);
                }
                return;
            }
            if self.carry.value != 0. {
                // caught on its way back and let go still: it goes on to its place
                self.carry.to(0., true, 0., now);
            }
        }
        if let Drag::Sheet { travel, .. } = down.drag {
            let vy = down.trail.velocity().1;
            if down.moved {
                // let go: it goes if where its momentum points is past half its way (sheet.js),
                // at the hand's speed; else back up with it
                let gone = self.rise.value() * travel + fp::spring::project(vy, gesture::DECELERATION_FAST) > travel * gesture::DISMISS_FRACTION;
                if gone && vy.abs() > gesture::FLICK_VELOCITY {
                    fp::feel::haptic("commit");
                }
                self.rise.throw(gone, vy / travel, now);
                if gone {
                    self.sheet = Sheet::None;
                }
                return;
            }
            // caught (or only touched) and let go still: it goes on to its place
            self.rise.throw(false, 0., now);
        }
        if down.drag == Drag::Scroll && !down.moved {
            self.scroll.cancel(Instant::now());
        }
        if self.swipe.release(device.0, device.1, fp::scroll::stamp(self.stamp, Instant::now())) {
            return;
        }
        match down.drag {
            Drag::Scroll if down.moved => {
                // let go, the list runs on by its momentum, or comes back from past an end
                let now = Instant::now();
                self.scroll.up(fp::scroll::stamp(self.stamp, now), now);
                return;
            }
            Drag::Wave { playing, .. } if down.moved => {
                // the waveform let go
                fp::feel::haptic("tick");
                if playing {
                    self.play()
                }
                return;
            }
            Drag::Handle(_) | Drag::Speed | Drag::Overview if down.moved => {
                if down.drag == Drag::Speed {
                    self.save()
                }
                return;
            }
            _ => {}
        }
        if down.moved {
            return;
        }
        let here = self.hit(k, x, y);
        if here == Some(Hit::Outside) && self.hit(k, down.x, down.y) == Some(Hit::Outside) {
            // "Delete all for good?" must be answered: a touch beside it is a warning (sheet.js)
            if self.sheet == Sheet::Erase {
                fp::feel::haptic("warning");
            }
            self.sheet = if self.sheet == Sheet::Erase { Sheet::Erase } else { Sheet::None };
            return;
        }
        match pressed.filter(|p| here == Some(*p)) {
            Some(hit) => self.act(hit),
            None if here.is_none() => self.set_typing(false),
            None => {}
        }
    }

    fn act(&mut self, hit: Hit) {
        let i = self.index;
        // a touch on anything but the field takes the caret from it, and the keyboard goes
        if !matches!(hit, Hit::Search | Hit::Clear) {
            self.set_typing(false);
        }
        match hit {
            Hit::Offer => {
                fp::feel::haptic("press");
                let _ = fp::ask_agent(&format!("Find in my recordings: {}", self.search.trim()));
            }
            Hit::Undo => {
                if let Some(index) = self.notice.take().and_then(|n| n.undo) {
                    if let Some(clip) = self.book.clips.get_mut(index) {
                        clip.deleted = false;
                    }
                    self.save();
                }
            }
            Hit::Search => self.set_typing(true),
            Hit::Clear => {
                self.search.clear();
                self.scroll.set(0.);
                self.set_typing(true)
            }
            Hit::Record => self.rec(),
            Hit::Bar(index) => self.open(index),
            Hit::Deleted => {
                self.page = Page::Deleted;
                self.scroll.set(0.)
            }
            Hit::Back => match self.page {
                Page::Detail => self.close_detail(),
                _ => {
                    self.page = Page::Library;
                    self.scroll.set(0.)
                }
            },
            Hit::Recover(index) => {
                fp::feel::haptic("success");
                self.book.clips[index].deleted = false;
                self.save()
            }
            Hit::Erase => self.sheet = Sheet::Erase,
            Hit::Pause => {
                if !self.finishing {
                    fp::feel::haptic("commit");
                    self.paused ^= true;
                    if let Some(cap) = &self.capture {
                        cap.pause(self.paused)
                    }
                }
            }
            Hit::Finish => self.finish(),
            Hit::Play => self.play(),
            Hit::More => {
                self.player = None;
                self.sheet = Sheet::More
            }
            Hit::CancelTrim => {
                self.player = None;
                self.trim = None
            }
            Hit::ApplyTrim => {
                self.player = None;
                self.sheet = Sheet::Trim
            }
            Hit::Item(n) => {
                // a choice in the menu
                fp::feel::haptic("tick");
                self.sheet = Sheet::None;
                match n {
                    0 => {
                        self.sheet = Sheet::Rename;
                        self.set_typing(false);
                        self.name = self.book.clips[i].title.clone();
                        self.keyboard = Keyboard::with_action("done");
                    }
                    1 => self.trim = Some((0, self.pcm.len())),
                    2 => self.sheet = Sheet::Options,
                    3 => {
                        let mut copy = self.book.clips[i].clone();
                        copy.title.push_str(" copy");
                        let said = copy.title.clone();
                        self.book.clips.insert(i + 1, copy);
                        self.save();
                        self.say("Duplicated", &said)
                    }
                    _ => {
                        self.close_detail();
                        self.scroll.set(0.);
                        self.delete_clip(i)
                    }
                }
            }
            Hit::Part(n) => self.choose(n),
            Hit::Row(n) => {
                // a switch thrown
                fp::feel::haptic("commit");
                let r = &mut self.book.clips[i];
                if n == 0 { r.skip ^= true } else { r.enhance ^= true }
                let playing = self.player.take().is_some();
                if playing {
                    self.play()
                }
                self.save()
            }
            Hit::Outside => {}
        }
    }

    /// A part of the sheet in view was touched.
    fn choose(&mut self, n: usize) {
        let i = self.index;
        match self.sheet {
            Sheet::Options => {
                let r = &mut self.book.clips[i];
                match n {
                    0 | 1 => return,
                    2 => {
                        r.speed = 1.;
                        r.skip = false;
                        r.enhance = false
                    }
                    _ => self.sheet = Sheet::None,
                }
                let playing = self.player.take().is_some();
                if playing {
                    self.play()
                }
                self.save()
            }
            Sheet::Rename => match n {
                1 => self.rename(),
                2 => self.sheet = Sheet::None,
                _ => {}
            },
            Sheet::Trim => {
                if n == 0 {
                    return;
                }
                self.sheet = Sheet::None;
                if n > 2 {
                    return;
                }
                let Some((a, b)) = self.trim.take() else { return };
                fp::feel::haptic("success");
                let mut r = self.book.clips[i].clone();
                let base = r.start;
                r.start = base + a;
                r.end = base + b;
                if n == 1 {
                    let said = short(r.duration());
                    self.book.clips[i] = r;
                    self.open(i);
                    self.say("Trimmed", &said)
                } else {
                    r.title.push_str(" trim");
                    r.created = violet::time::now_utc();
                    let said = r.title.clone();
                    self.book.clips.insert(i + 1, r);
                    self.open(i);
                    self.say("Saved as new recording", &said)
                }
                self.save()
            }
            Sheet::Erase => {
                if n == 0 {
                    return;
                }
                self.sheet = Sheet::None;
                if n != 1 {
                    return;
                }
                let removed: Vec<_> = self.book.clips.iter().filter(|r| r.deleted && r.seed.is_none()).map(|r| r.source).collect();
                let before = self.book.clips.clone();
                self.book.clips.retain(|r| !r.deleted);
                if self.book.save().is_err() {
                    self.book.clips = before;
                    self.say("Nothing was deleted", "The library could not be written");
                    return;
                }
                for id in removed {
                    if !self.book.clips.iter().any(|r| r.source == id) {
                        let _ = fs::remove_file(library::path(id));
                    }
                }
                self.scroll.set(0.);
            }
            Sheet::None | Sheet::More => {}
        }
    }

    fn rename(&mut self) {
        if !self.name.trim().is_empty() {
            self.book.clips[self.index].title = self.name.trim().to_owned();
            self.save()
        }
        self.sheet = Sheet::None
    }

    fn type_key(&mut self, key: Key) {
        if self.keyboard.emoji_search_input(key) { return; }
        if self.sheet != Sheet::Rename {
            // the search field: the list narrows at once, from its top
            if key == Key::Go {
                self.set_typing(false)
            } else {
                self.keyboard.press(key, &mut self.search, 64);
                self.scroll.set(0.);
            }
        } else if key == Key::Go {
            self.rename()
        } else {
            self.keyboard.press(key, &mut self.name, 80);
        }
    }
}

/// What the screen surface holds, so that a frame draws and shows only what moved (perf-4,
/// perf-5, perf-6): the print of the whole frame it holds (none after a slide or a carry), and
/// what moved alone in it.
#[derive(Default)]
struct Held {
    print: Option<u64>,
    /// The list's offset (snapped), whether a row was being swiped aside, the bar's film frame.
    scroll: f32,
    swiping: bool,
    /// The waveform's time.
    t: f32,
    /// The menu's scale and fade, and the rows it took.
    pop: Option<(f32, f32)>,
    menu: Option<Rect>,
    /// What `page` holds under a moving sheet (the print of the page alone), if anything.
    under: Option<u64>,
}

/// The rows of the screen (device px, its whole width: Display copies those on the GPU).
fn rows(y0: i32, y1: i32) -> Rect {
    Rect::new(0, y0.max(0), violet::W as i32, y1.min(violet::H as i32))
}

impl Recorder {
    /// The keys' springs before a page is drawn: a page that comes into view has its keys at
    /// rest; with no finger on a key, every key still down comes back from where it is.
    fn settle_keys(&self) {
        if self.keys_page.replace(Some(self.page)) != Some(self.page) {
            // a key let go as its page went (Back, Finish, Delete all) is only in that page's
            // picture now, and the back key of the next page is the same key
            self.presses.clear();
        } else if self.pressed.is_none() {
            self.presses.let_go();
        }
    }

    /// What the page shows that does not move by itself (all of it but the list's offset, the
    /// bar's film, the waveform's time).
    fn print_fixed(&self, h: &mut std::collections::hash_map::DefaultHasher) {
        (self.page, self.pressed, self.typing, &self.search, self.list_print(), self.book.next).hash(h);
        (self.paused, self.finishing, self.stand_in.is_some(), self.capture.is_some()).hash(h);
        (self.index, self.trim, self.player.is_some(), self.swiped.map(|r| (r.x0, r.y0, r.x1, r.y1))).hash(h);
        if let Some(r) = self.book.clips.get(self.index) {
            (r.speed.to_bits(), r.skip, r.enhance).hash(h);
        }
        // a key on its spring changes its frame wherever the key is
        if self.presses.moving() {
            self.at.hash(h);
        }
    }

    /// A print of everything on the screen but what may move alone (the list's offset and the
    /// bar's film in the list's window, the waveform's time on the stage, the menu's scale and
    /// fade): a frame in which it is unchanged draws and shows only the rows of what moved.
    fn scene_print(&self) -> u64 {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.print_fixed(&mut h);
        (self.sheet, self.drawn, self.rise.value().to_bits(), self.keyboard.up().to_bits(), self.keyboard_gen, self.on_keys).hash(&mut h);
        if let Some(n) = &self.notice {
            (&n.heading, &n.message, n.undo).hash(&mut h);
        }
        h.finish()
    }

    /// A print of the page alone (`paint_page`), all of it.
    fn page_print(&self) -> u64 {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.print_fixed(&mut h);
        (fp::snap(self.scroll.offset()).to_bits(), self.wave_t.to_bits(), self.levels.len(), self.swipe.engaged()).hash(&mut h);
        if self.offer.changed() || self.swipe.engaged() {
            self.at.hash(&mut h);
        }
        h.finish()
    }

    /// The rows of what moves alone on the page in view: the list's window, or the stage (the
    /// wave, the time, and the overview with its figures while trimming).
    fn loose_rows(&self) -> Rect {
        match self.page {
            Page::Library | Page::Deleted => {
                let (top, bottom) = self.window();
                rows(fp::px(top), fp::px(bottom))
            }
            Page::Live | Page::Detail => {
                let st = self.stage();
                let foot = st.overview.map_or(st.clock + fp::t().readout_lg.line, |y| y + size::CONTROL_MD + layout::STACK_SM + fp::t().data.line);
                rows(fp::px(st.wave) - 2, fp::px(foot) + 4)
            }
        }
    }

    /// The rows of the bar's film in the list (perf-8: only it moves, 12 times a second).
    fn film_rows(&self) -> Option<Rect> {
        if !(self.page == Page::Library && self.offer.playing()) {
            return None;
        }
        let (top, bottom) = self.window();
        let film = fp::parts::offer_film(layout::MARGIN, top - fp::snap(self.scroll.offset()));
        Some(rows(film.y0, film.y1).intersect(rows(fp::px(top), fp::px(bottom))))
    }

    /// The rows the menu takes where its movement has it now.
    fn menu_rows(&self, k: &Kit) -> Option<Rect> {
        let (scale, _) = self.pop.frame(self.at)?;
        let (x, y, w, h) = self.menu_frame(k);
        let plate = fp::bounds(x, y, w, h);
        let (ax, ay, _, ah) = self.more_frame();
        let ox = if (x - ax).abs() < 0.5 { x } else { x + w };
        let oy = if y >= ay + ah { y } else { y + h };
        let area = motion::scaled_area(plate, (ox * fp::SCALE, oy * fp::SCALE), scale.min(1.)).union(plate);
        Some(rows(area.y0 - 1, area.y1 + 1))
    }

    /// Draw the next frame on the screen surface `cv` and say which rows to show: everything,
    /// only the rows of what moved, or nothing (nothing visible changed).
    fn frame(&self, cv: &mut Canvas, page: &mut Canvas, k: &Kit, fonts: &Fonts, held: &mut Held) -> Option<Rect> {
        let whole = Rect::new(0, 0, cv.w as i32, cv.h as i32);
        let print = self.scene_print();
        let pop = self.pop.frame(self.at);
        let menu = self.menu_rows(k);
        let scroll = fp::snap(self.scroll.offset());
        let swiping = self.swipe.engaged();
        let mut show = Rect::new(0, 0, 0, 0);
        if let (Some(share), true, None) = (self.sheet_share(), self.rise.moving(), pop) {
            // a sheet on its way: the page under it is drawn once, then put on the screen with
            // the scrim in the one pass that copies it (perf-6)
            let under = self.page_print();
            self.settle_keys();
            if held.under != Some(under) {
                self.paint_page(page, k);
                held.under = Some(under);
            }
            kit::scrim_over(cv, page, 1. - share);
            self.paint_over(cv, k, fonts, false);
            show = whole;
        } else if held.print != Some(print) {
            self.draw(cv, k, fonts);
            show = whole;
        } else {
            if matches!(self.page, Page::Library | Page::Deleted) {
                if scroll != held.scroll || swiping || held.swiping {
                    show = show.union(self.loose_rows());
                } else if let Some(film) = self.film_rows().filter(|_| self.offer.changed()) {
                    if film.is_empty() {
                        // (out of sight: its frame counts as drawn, and nothing is shown)
                        self.offer.frame();
                    } else {
                        show = show.union(film);
                        // (a film's frame at its own 12 a second: not a movement for the meter)
                        violet::frame::paced();
                    }
                }
            } else if self.wave_t != held.t {
                show = show.union(self.loose_rows());
            }
            if pop != held.pop {
                show = show.union(menu.unwrap_or(Rect::new(0, 0, 0, 0))).union(held.menu.unwrap_or(Rect::new(0, 0, 0, 0)));
            }
            if !show.is_empty() {
                // everything that lies in those rows is drawn again (what is outside them is
                // skipped by the clip), and only those rows are shown
                let clip = cv.clip();
                cv.set_clip(show);
                self.draw(cv, k, fonts);
                cv.set_clip(clip);
            }
        }
        *held = Held { print: Some(print), scroll, swiping, t: self.wave_t, pop, menu, under: held.under };
        (!show.is_empty()).then_some(show)
    }

    /// One event from the system. True when something on the screen may have changed.
    fn event(&mut self, k: &Kit, event: &violet::Event) -> bool {
        if event.kind == device::LIFECYCLE {
            if event.focus_gained() {
                self.active = true;
                // a setting may have changed while another application was in front
                fp::refresh();
            } else if event.value == device::FOCUS_LOST {
                self.active = false;
                self.player = None;
                self.finish();
            }
            self.let_go();
            return true;
        }
        if !self.active {
            return false;
        }
        if self.sheet == Sheet::Rename || (self.typing && self.page == Page::Library) {
            // a touch that begins on the keyboard is the keyboard's until it lifts
            let touch = matches!(event.kind, device::TOUCH_DOWN | device::TOUCH_MOVE | device::TOUCH_UP);
            if touch && (self.on_keys || (event.kind == device::TOUCH_DOWN && event.y >= violet::keyboard::TOP)) {
                self.on_keys = event.kind != device::TOUCH_UP;
                let written = if self.sheet == Sheet::Rename { self.name.clone() } else { self.search.clone() };
                for key in self.keyboard.touch(event.kind, event.x, event.y, &written) {
                    self.type_key(key);
                }
                self.keyboard_gen += 1;
                return true;
            }
            if let Some(key) = violet::keyboard::from_event(event) {
                self.type_key(key);
                self.keyboard_gen += 1;
                return true;
            }
        }
        self.stamp = event.t_us;
        let (x, y) = (event.x as f32 / fp::SCALE, event.y as f32 / fp::SCALE);
        match event.kind {
            device::TOUCH_DOWN => {
                self.touch_down(k, x, y, (event.x, event.y));
                true
            }
            device::TOUCH_MOVE => self.touch_move(k, x, y, (event.x, event.y)),
            device::TOUCH_UP => {
                self.touch_up(k, x, y, (event.x, event.y));
                true
            }
            _ => false,
        }
    }
}

fn main() {
    let mut screen = Screen::open().expect("display");
    let mut cv = screen.canvas();
    let input = violet::events().expect("input");
    let k = Kit::load();
    let fonts = Fonts::load();
    let Ok(book) = Library::open() else {
        parts::ground(&mut cv);
        k.f.label(&mut cv, fp::t().body, "Unable to read recordings", layout::INSET, parts::title_top(false), fp::g().ink_1);
        screen.show_all(&cv);
        for _ in input {}
        return;
    };
    let mut app = Recorder::new(book, stand_in_asked(std::env::var("VIOLET_RECORDER_INPUT").ok().as_deref()));
    // the page as a picture of its own: what a slide or a carry moves, and what a moving sheet
    // stands over (otherwise every frame is drawn straight on the screen's surface, perf-4)
    let mut page = Canvas::new(cv.w, cv.h);
    let mut shown = app.page;
    // a page that arrives or leaves: where the moving one stands, from the right or from
    // below, arriving or leaving, and the page it came from; the picture it moves over (or
    // the one leaving) is kept in `shot`, one buffer for every slide
    let mut arriving: Option<(Glide, bool, bool, Page)> = None;
    let mut shot: Vec<u32> = Vec::new();
    // a page from the right drawn back by its edge: the page under it, drawn once per drag
    let mut under: Option<Canvas> = None;
    let mut carry_shown = false;
    let mut dirty = true;
    let mut held = Held::default();
    println!("recorder: ready");
    loop {
        // everything is brought to the instant of the frame to be drawn, on the panel's grid
        // (diag-perf M1), whatever moment the loop woke at
        let now = violet::frame::time();
        dirty |= app.tick(now);
        if app.swipe.animating() {
            if let Some(i) = app.swipe.advance() {
                app.delete_clip(i);
            }
            dirty = true;
        }
        // a frame is drawn once per frame of the panel, when it is due, never once per event
        // (perf-4: events that came faster than frames queued up and the list fell behind)
        let mut wait = None;
        if app.active && (dirty || arriving.is_some()) {
            let due = violet::frame::due();
            if due.is_zero() {
                let mut fresh = false;
                if app.page != shown {
                    // going deeper arrives from the right, a task from the bottom; leaving retraces it
                    let from_right = !(app.page == Page::Live || shown == Page::Live);
                    let opening = shown == Page::Library;
                    let far = if from_right { cv.w } else { cv.h } as f32;
                    match arriving.as_mut().filter(|(_, right, _, from)| *from == app.page && *right == from_right) {
                        // sent back while it still moves: the same movement turns with the speed it
                        // has, and the page that was drawn live becomes the picture
                        Some((pos, _, opening, from)) => {
                            shot.copy_from_slice(&page.px);
                            *opening = !*opening;
                            *from = shown;
                            pos.to(if *opening { 0. } else { far }, *opening, 0., now);
                        }
                        // one movement for all that opens and closes (spring::Glide), from rest; a
                        // page drawn back and let go leaves from where the finger left it, at the
                        // hand's speed
                        None => {
                            let (speed, carried_to) = app.take_thrown();
                            // the picture of what was shown: the page alone if a finger carried it
                            let was = if carry_shown { &page.px } else { &cv.px };
                            shot.resize(was.len(), 0);
                            shot.copy_from_slice(was);
                            let mut pos = Glide::at(if opening { far } else { (carried_to * fp::SCALE).clamp(0., far) });
                            pos.to(if opening { 0. } else { far }, opening, if opening { 0. } else { speed * fp::SCALE }, now);
                            arriving = Some((pos, from_right, opening, shown));
                        }
                    }
                    shown = app.page;
                    fresh = true;
                    carry_shown = false;
                }
                let carried = app.carried();
                if arriving.is_some() || carried.is_some() {
                    // a page in a slide or carried by a finger: drawn as a picture, moved
                    if dirty || fresh || carried.is_some() {
                        app.draw(&mut page, &k, &fonts);
                    }
                    held = Held::default();
                    match &mut arriving {
                        Some((pos, from_right, opening, _)) => {
                            pos.advance(now);
                            if *opening {
                                kit::slide(&mut cv, &shot, &page.px, pos.value.round() as i32, *from_right)
                            } else {
                                kit::slide(&mut cv, &page.px, &shot, pos.value.round() as i32, *from_right)
                            }
                            if !pos.moving() {
                                arriving = None;
                                cv.px.copy_from_slice(&page.px);
                            }
                        }
                        None => {
                            // the page where the finger has it, over the recordings
                            let under = under.get_or_insert_with(|| Canvas::new(cv.w, cv.h));
                            if !carry_shown {
                                app.draw_under(under, &k, &fonts);
                                carry_shown = true;
                            }
                            kit::slide(&mut cv, &under.px, &page.px, (carried.unwrap_or(0.) * fp::SCALE).round() as i32, true);
                        }
                    }
                    screen.show_all(&cv);
                } else {
                    carry_shown = false;
                    if let Some(r) = app.frame(&mut cv, &mut page, &k, &fonts, &mut held) {
                        screen.show(&cv, r);
                    }
                }
                dirty = false;
            } else {
                wait = Some(due);
            }
        }
        let wait = wait.or_else(|| if arriving.is_some() { Some(violet::frame::due()) } else { app.rest() });
        let first = match wait {
            Some(wait) => match input.recv_timeout(wait) {
                Ok(e) => e,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(_) => return,
            },
            None => {
                let Ok(e) = input.recv() else { return };
                e
            }
        };
        // everything that queued up is handled, in order, before the next frame is drawn
        let mut refocused = first.focus_gained();
        dirty |= app.event(&k, &first);
        for _ in 0..256 {
            let Ok(e) = input.try_recv() else { break };
            refocused |= e.focus_gained();
            dirty |= app.event(&k, &e);
        }
        if refocused || !app.active {
            // (the look may have changed: the next frame is drawn whole)
            held = Held::default();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use violet::faceplate::look::{settings_from, wear};

    fn app() -> Recorder {
        wear(settings_from(&[]));
        Recorder::new(Library::examples(1_796_000_000), None)
    }

    /// handoff/screens/recorder-list.json, recorder-recording.json, recorder-detail.json.
    #[test]
    fn the_screens_measure_as_the_reference_s() {
        let (app, k) = (app(), Kit::load());
        assert_eq!(bar_height(), 66.);
        // the search field stands under the headline, the list a rhythm under it
        assert_eq!((app.search_top(), app.window()), (98., (162., 703.)));
        assert_eq!(app.bar_frame(&k, 1), Some((12., 232., 336., 66.)));
        assert_eq!(app.record_frame(), (707., 81.));
        // a recording being made: the waveform at 187.25, 364.5 high, the time 16 under it
        assert_eq!(stage(false, 1, false), Stage { wave: 187.25, height: 364.5, clock: 567.75, overview: None });
        // one recording, under the bar with the back key
        assert_eq!(stage(true, 1, false), Stage { wave: 211.25, height: 364.5, clock: 591.75, overview: None });
        // trimming takes room: the waveform gives way, but never under two modules
        let trim = stage(true, 2, true);
        assert!(trim.height >= 162. && trim.height < 364.5 && trim.overview.is_some());
    }

    /// A sheet with a grab line follows the finger that pulls it down (the slop taken out),
    /// comes back up with the hand when let go short, and goes when thrown past half its way.
    #[test]
    fn a_sheet_follows_the_finger_down_and_is_thrown_away() {
        // (the look as it is: wearing one here would race the tests that wear their own)
        let (mut app, k) = (Recorder::new(Library::examples(1_796_000_000), None), Kit::load());
        app.page = Page::Detail;
        app.sheet = Sheet::Options;
        let now = Instant::now();
        app.settle(now);
        app.rise.advance(now + Duration::from_secs(2));
        assert!(app.rise.value() == 0. && !app.rise.moving());
        let top = kit::sheet_tops(&k.f, &app.sheet_parts(), app.sheet_foot())[0] - 2. * space::S4;
        let travel = H - top;
        let y0 = top + 4.;
        let d = |v: f32| (v * fp::SCALE) as i32;
        let at = |app: &mut Recorder, kind: u16, y: f32, ms: u64| {
            app.stamp = 1_000 + ms * 1_000;
            match kind {
                device::TOUCH_DOWN => app.touch_down(&k, 180., y, (d(180.), d(y))),
                device::TOUCH_MOVE => {
                    app.touch_move(&k, 180., y, (d(180.), d(y)));
                }
                _ => app.touch_up(&k, 180., y, (d(180.), d(y))),
            }
        };
        at(&mut app, device::TOUCH_DOWN, y0, 0);
        assert!(matches!(app.down.as_ref().unwrap().drag, Drag::Sheet { .. }));
        at(&mut app, device::TOUCH_MOVE, y0 + 40., 16);
        assert!((app.rise.value() * travel - 30.).abs() < 0.01, "{}", app.rise.value() * travel);
        // held, it is not sent back up by itself
        app.settle(Instant::now());
        assert!(app.rise.value() > 0. && app.drawn == Sheet::Options);
        // let go short and slowly: back up
        at(&mut app, device::TOUCH_UP, y0 + 41., 300);
        assert!(app.rise.moving() && app.rise.opening() && app.sheet == Sheet::Options);
        // thrown down: it goes, and the sheet is let go
        app.rise.hold(0.);
        at(&mut app, device::TOUCH_DOWN, y0, 1000);
        for (n, dy) in [30., 80., 140.].into_iter().enumerate() {
            at(&mut app, device::TOUCH_MOVE, y0 + dy, 1016 + 16 * n as u64);
        }
        at(&mut app, device::TOUCH_UP, y0 + 150., 1064);
        assert_eq!(app.sheet, Sheet::None);
        assert!(app.rise.moving() && !app.rise.opening());
    }

    /// The recently deleted page is drawn back by its left edge one to one (the slop taken
    /// out), glides back when let go short, and drawn far, it is the way back to the list.
    #[test]
    fn a_page_from_the_right_is_drawn_back_by_its_edge() {
        // (the look as it is: wearing one here would race the tests that wear their own)
        let (mut app, k) = (Recorder::new(Library::examples(1_796_000_000), None), Kit::load());
        app.page = Page::Deleted;
        let d = |v: f32| (v * fp::SCALE) as i32;
        let at = |app: &mut Recorder, kind: u16, x: f32, ms: u64| {
            app.stamp = 1_000 + ms * 1_000;
            match kind {
                device::TOUCH_DOWN => app.touch_down(&k, x, 400., (d(x), d(400.))),
                device::TOUCH_MOVE => {
                    app.touch_move(&k, x, 400., (d(x), d(400.)));
                }
                _ => app.touch_up(&k, x, 400., (d(x), d(400.))),
            }
        };
        at(&mut app, device::TOUCH_DOWN, 6., 0);
        at(&mut app, device::TOUCH_MOVE, 50., 16);
        assert_eq!(app.carried(), Some(34.));
        at(&mut app, device::TOUCH_UP, 51., 400);
        assert!(app.carry.moving() && app.carry.target == 0. && app.page == Page::Deleted);
        at(&mut app, device::TOUCH_DOWN, 6., 1000);
        for (n, x) in [60., 150., 240.].into_iter().enumerate() {
            at(&mut app, device::TOUCH_MOVE, x, 1016 + 16 * n as u64);
        }
        at(&mut app, device::TOUCH_UP, 250., 1064);
        assert_eq!(app.page, Page::Library);
        let (speed, from) = app.take_thrown();
        assert!(speed > 1000. && from > 200., "{speed} {from}");
    }

    #[test]
    fn the_sound_lies_between_two_lines() {
        // round 27: the hairline under the sound (the time scale's) and the same one over it
        let (_app, k) = (app(), Kit::load());
        let mut cv = Canvas::new(violet::W, violet::H);
        cv.fill(cv.bounds(), fp::g().chassis);
        let st = stage(false, 1, false);
        wave(&mut cv, &k, &[], 0., st.wave, st.height);
        let line = kit::stack(fp::g().chassis, &[fp::g().line]);
        let top = fp::px((st.wave * fp::SCALE).floor() / fp::SCALE);
        // away from the playhead, at the left
        assert_eq!(cv.get(20, top), line, "the line over the sound");
        assert_ne!(cv.get(20, top + 4), line);
    }

    #[test]
    fn a_sheet_and_the_menu_come_and_go_on_the_glide() {
        // round 27: a sheet rises from the bottom edge and goes back down; it stays on the
        // screen until it is gone. The menu scales and fades in and out.
        let mut a = app();
        let t0 = Instant::now();
        let later = |ms: u64| t0 + Duration::from_millis(ms);
        a.sheet = Sheet::Erase;
        a.settle(t0);
        assert_eq!(a.drawn, Sheet::Erase);
        assert!(a.rise.moving() && a.rise.value() > 0.99, "it starts under the edge");
        let (open, close) = ((fp::spring::GLIDE_OPEN * 1000.).round() as u64, (fp::spring::GLIDE_CLOSE * 1000.).round() as u64);
        a.settle(later(16));
        assert!(a.rise.value() > 0.9, "from rest, under a tenth of the way at the first frame: {}", a.rise.value());
        a.settle(later(open));
        assert!(a.rise.value() <= 0.1, "nine tenths of the way after one response: {}", a.rise.value());
        assert!(!a.settle(later(2000)) && a.rise.value() == 0.0, "at rest at its place");
        a.sheet = Sheet::None;
        assert!(a.settle(later(2000)));
        assert_eq!(a.drawn, Sheet::Erase, "going down it is still drawn");
        a.settle(later(2016));
        assert!(a.rise.value() < 0.1, "closing from rest: {}", a.rise.value());
        a.settle(later(2000 + close));
        assert!(a.rise.value() >= 0.9, "closing, nine tenths after its response: {}", a.rise.value());
        a.settle(later(4000));
        assert_eq!(a.drawn, Sheet::None, "gone");
        // the menu
        a.sheet = Sheet::More;
        a.settle(later(4000));
        let (scale, alpha) = a.pop.frame(later(4000)).unwrap();
        assert!(scale < 0.93 && alpha < 0.01, "it opens small and clear");
        a.settle(later(6000));
        assert_eq!(a.pop.frame(later(6000)), Some((1.0, 1.0)));
        assert_eq!(a.drawn, Sheet::None, "a menu is not a sheet");
        a.sheet = Sheet::None;
        a.settle(later(6000));
        a.settle(later(8000));
        assert_eq!(a.pop.frame(later(8000)), None);
    }

    #[test]
    fn a_recording_can_no_longer_be_marked_a_favourite() {
        let words: Vec<_> = Recorder::menu_items().iter().map(|i| i.word).collect();
        assert_eq!(words, ["Rename", "Trim", "Speed and sound", "Duplicate", "Delete"]);
    }

    #[test]
    fn the_keys_carry_a_word_or_their_icon_alone() {
        wear(settings_from(&[]));
        assert_eq!(word("Record"), "Record");
        wear(settings_from(&[("recKeys", "icons")]));
        assert_eq!((word("Record"), word("Pause"), word("Play")), ("", "", ""));
        wear(settings_from(&[]));
    }

    #[test]
    fn a_touch_finds_what_is_under_it() {
        let (mut app, k) = (app(), Kit::load());
        // Round 23: the field at 98, the bars from 162, 66 high and 4 apart
        assert_eq!(app.hit(&k, 180., 196.), Some(Hit::Bar(0)));
        assert_eq!(app.hit(&k, 180., 256.), Some(Hit::Bar(1)));
        assert_eq!(app.hit(&k, 180., 230.), None, "the seam between two bars is no bar");
        assert_eq!(app.hit(&k, 180., 122.), Some(Hit::Search));
        assert_eq!(app.hit(&k, 180., 750.), Some(Hit::Record));
        // deleted, a recording leaves the list, a row to what was deleted appears, and Undo brings it back
        app.delete_clip(0);
        assert_eq!(app.list(false), [1]);
        assert_eq!(app.hit(&k, 180., 196.), Some(Hit::Bar(1)));
        assert_eq!(app.hit(&k, 180., 162. + 66. + 24. + 20.), Some(Hit::Deleted));
        let (x, y, w, h) = app.notice_key(&k).unwrap();
        assert_eq!(app.hit(&k, x + w / 2., y + h / 2.), Some(Hit::Undo));
        app.act(Hit::Undo);
        assert_eq!(app.list(false), [0, 1]);
        // (where the library cannot be written, as in this test, a notice says so)
        assert!(app.notice.as_ref().is_none_or(|n| n.undo.is_none()));
    }

    /// recorder.js: Record (accent) is felt as it goes down; a recording begins with a commit;
    /// a touch beside "Delete all for good?" warns; a switch thrown commits.
    #[test]
    fn record_presses_on_touch_down_and_the_sheet_that_must_be_answered_warns() {
        use violet::faceplate::feel;
        let (mut app, k) = (app(), Kit::load());
        feel::record(true);
        app.touch_down(&k, 180., 750., (fp::px(180.), fp::px(750.)));
        assert_eq!(app.pressed, Some(Hit::Record), "pressed on the frame it goes down");
        assert_eq!(feel::take(), ["press"]);
        assert_eq!(app.key_feel(Hit::Bar(0)), None);
        assert_eq!(app.key_feel(Hit::Back), Some("press"));
        app.down = None;
        app.pressed = None;
        app.sheet = Sheet::Erase;
        assert_eq!(app.key_feel(Hit::Part(1)), None, "Delete all is a fault key, not a strong one");
        app.down = Some(Down { x: 180., y: 20., drag: Drag::None, moved: false, oy: 0., trail: Default::default() });
        app.touch_up(&k, 180., 20., (fp::px(180.), fp::px(20.)));
        assert_eq!(app.sheet, Sheet::Erase);
        assert_eq!(feel::take(), ["warning"]);
        app.sheet = Sheet::None;
        app.act(Hit::Row(0));
        assert_eq!(feel::take(), ["commit"]);
        feel::record(false);
    }

    /// Back held down on a recording and let go: the recordings come, and the back key of
    /// Recently deleted (the same key) is at rest there, not springing up. A key held as the
    /// Recorder goes behind is at rest when it comes back.
    #[test]
    fn a_key_let_go_as_its_page_goes_is_at_rest_on_the_next() {
        let (mut app, k, fonts) = (app(), Kit::load(), Fonts::load());
        let mut cv = Canvas::new(violet::W, violet::H);
        app.page = Page::Detail;
        app.draw(&mut cv, &k, &fonts);
        let (x, y) = (parts::BACK.0 + parts::BACK.2 - 4., parts::BACK.1 + parts::BACK.2 / 2.);
        assert!(x >= fp::back::edge(), "on the key, off the edge");
        app.touch_down(&k, x, y, (fp::px(x), fp::px(y)));
        assert_eq!(app.pressed, Some(Hit::Back));
        app.draw(&mut cv, &k, &fonts);
        assert!(app.presses.moving() && app.rest().is_some(), "frames while it goes down");
        std::thread::sleep(Duration::from_millis(300));
        assert!(!app.presses.moving(), "held all the way down");
        assert!(app.travel(Hit::Back) > 1.9);
        app.touch_up(&k, x, y, (fp::px(x), fp::px(y)));
        assert_eq!(app.page, Page::Library, "back to the recordings");
        app.draw(&mut cv, &k, &fonts);
        assert!(!app.presses.moving(), "no frames for a key no one sees");
        app.page = Page::Deleted;
        app.draw(&mut cv, &k, &fonts);
        assert!(!app.presses.moving() && app.travel(Hit::Back) == 0., "at rest, not springing up");
        // a key let go on its own page comes back there over frames, and frames are asked for
        app.touch_down(&k, x, y, (fp::px(x), fp::px(y)));
        app.draw(&mut cv, &k, &fonts);
        std::thread::sleep(Duration::from_millis(300));
        app.pressed = None;
        app.down = None;
        app.draw(&mut cv, &k, &fonts);
        assert!(app.presses.moving() && app.rest().is_some_and(|w| w <= Duration::from_millis(17)), "frames while it comes back");
        std::thread::sleep(Duration::from_millis(400));
        assert!(!app.presses.moving() && app.travel(Hit::Back) == 0.);
        // held as the Recorder goes behind: at rest when it is seen again
        app.touch_down(&k, x, y, (fp::px(x), fp::px(y)));
        app.draw(&mut cv, &k, &fonts);
        std::thread::sleep(Duration::from_millis(300));
        app.let_go();
        assert!(app.pressed.is_none() && app.down.is_none());
        assert!(!app.presses.moving());
        app.draw(&mut cv, &k, &fonts);
        assert!(!app.presses.moving() && app.travel(Hit::Back) == 0.);
    }

    /// HANDOFF round 17: found by name or by day; "Recently deleted" is not shown while
    /// searching; one line when there is nothing; the key gives way to the keyboard.
    #[test]
    fn a_search_narrows_the_list_by_name_or_by_day() {
        let (mut app, k) = (app(), Kit::load());
        app.book.clips[1].deleted = true;
        assert!(app.place(&k).1.is_some());
        app.search = "ing 2".into();
        assert_eq!(app.shown(), [0]);
        assert_eq!(app.place(&k).1, None);
        app.search = day(app.book.clips[0].created).to_uppercase();
        assert_eq!(app.shown(), [0]);
        app.search = "tape".into();
        assert!(app.shown().is_empty());
        // nothing found: the bar that hands the search to the agent stands in the list
        assert_eq!(app.place(&k), (vec![], None, fp::parts::offer_height() + layout::STACK_LG));
        // the caret in the field brings the keyboard; the key rides on it, a control high
        app.act(Hit::Search);
        app.keyboard.stand();
        assert!(app.typing);
        // (handoff/screens/notes-typing.json, 2 December: the key 48 high, 8 above the keyboard, the
        // window 4 above the key; the keyboard is the iPhone's since 9 December, 229.55 high)
        let key = 800.0 - violet::keyboard::HEIGHT - 8.0 - 48.0;
        assert_eq!((app.deck_row(), app.record_frame()), (key, (key, 48.)));
        assert_eq!(app.window().1, key - 4.0);
        // typing writes into the field, and the action key puts the keyboard away
        app.search.clear();
        app.type_key(Key::Char('2'));
        assert_eq!((app.search.as_str(), app.shown()), ("2", vec![0]));
        app.type_key(Key::Go);
        assert!(!app.typing);
    }

    /// Sixteen recordings: a list longer than its window.
    fn many() -> Recorder {
        wear(settings_from(&[]));
        let mut book = Library::examples(1_796_000_000);
        for i in 0..14 {
            let mut c = Clip::new(10 + i as u64, (5 + i) * RATE, 1_796_000_000 - (i as i64 + 6) * 86400);
            c.seed = Some(i as u32 + 11);
            book.clips.push(c);
        }
        Recorder::new(book, None)
    }

    fn touch(kind: u16, y: f32, ms: u64) -> violet::Event {
        violet::Event { t_us: 1_000 + ms * 1_000, kind, code: 0, x: fp::px(180.), y: fp::px(y), value: 0 }
    }

    /// The frame `frame` drew is the frame drawn whole, pixel for pixel.
    fn as_whole(app: &Recorder, cv: &Canvas, k: &Kit, fonts: &Fonts) {
        let mut whole = Canvas::new(cv.w, cv.h);
        app.paint(&mut whole, k, fonts);
        let differ = cv.px.iter().zip(whole.px.iter()).filter(|(a, b)| a != b).count();
        assert_eq!(differ, 0, "the frame is not the frame drawn whole");
    }

    /// perf-4: the moves of a finger that queued up are all handled before one frame is drawn
    /// (events never draw), and a frame of a scroll draws and shows only the list's window, at
    /// the screen's width (Display copies whole rows on the GPU), the same as drawn whole.
    #[test]
    fn a_scroll_draws_and_shows_only_the_list_s_window() {
        let (mut app, k, fonts) = (many(), Kit::load(), Fonts::load());
        let (mut cv, mut page, mut held) = (Canvas::new(violet::W, violet::H), Canvas::new(violet::W, violet::H), Held::default());
        let whole = cv.bounds();
        let mut frame = |app: &mut Recorder, cv: &mut Canvas| {
            app.tick(Instant::now());
            app.frame(cv, &mut page, &k, &fonts, &mut held)
        };
        assert_eq!(frame(&mut app, &mut cv), Some(whole), "the first frame is whole");
        assert_eq!(frame(&mut app, &mut cv), None, "nothing changed: nothing is shown");
        // a finger comes down on the list and moves: the press it took back is drawn whole
        app.event(&k, &touch(device::TOUCH_DOWN, 400., 0));
        for n in 1..=5u64 {
            app.event(&k, &touch(device::TOUCH_MOVE, 400. - 9. * n as f32, 8 * n));
        }
        frame(&mut app, &mut cv);
        // then five moves, one frame: the window's rows only
        for n in 6..=10u64 {
            app.event(&k, &touch(device::TOUCH_MOVE, 400. - 9.3 * n as f32, 8 * n));
        }
        let (top, bottom) = app.window();
        let shown = frame(&mut app, &mut cv).expect("a frame");
        assert_eq!(shown, Rect::new(0, fp::px(top), violet::W as i32, fp::px(bottom)));
        assert!(shown.height() >= 64);
        as_whole(&app, &cv, &k, &fonts);
        // let go: the list coasts, a window a frame
        app.event(&k, &touch(device::TOUCH_UP, 400. - 9.3 * 11., 88));
        assert!(app.scroll.moving());
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(frame(&mut app, &mut cv), Some(shown));
        as_whole(&app, &cv, &k, &fonts);
    }

    /// A bar swiped aside under the finger: each frame draws the list's window again with the
    /// row where the finger has it (the row's offset is set, not moving), the same as drawn whole.
    #[test]
    fn a_bar_swiped_aside_is_drawn_where_the_finger_has_it() {
        let (mut app, k, fonts) = (many(), Kit::load(), Fonts::load());
        let (mut cv, mut page, mut held) = (Canvas::new(violet::W, violet::H), Canvas::new(violet::W, violet::H), Held::default());
        let at = |kind: u16, x: f32, ms: u64| violet::Event { t_us: 1_000 + ms * 1_000, kind, code: 0, x: fp::px(x), y: fp::px(196.), value: 0 };
        app.tick(Instant::now());
        app.frame(&mut cv, &mut page, &k, &fonts, &mut held);
        app.event(&k, &at(device::TOUCH_DOWN, 300., 0));
        app.tick(Instant::now());
        app.frame(&mut cv, &mut page, &k, &fonts, &mut held);
        let mut shown_rows = 0;
        for n in 1..8u64 {
            assert!(app.event(&k, &at(device::TOUCH_MOVE, 300. - 14. * n as f32, 16 * n)));
            app.tick(Instant::now());
            if let Some(r) = app.frame(&mut cv, &mut page, &k, &fonts, &mut held) {
                shown_rows = r.height();
            }
            as_whole(&app, &cv, &k, &fonts);
        }
        assert!(app.swipe.engaged() && shown_rows > 0 && shown_rows < violet::H as i32, "{shown_rows}");
    }

    /// perf-5: between reports that come every 50 ms the waveform's clock runs at the frames'
    /// own pace, so a bar moves exactly 2 device px every frame, also when the reports come
    /// early or late (by 2 ms either way, by a whole 10 ms when the microphone's driver hands
    /// its samples over in periods of 20 ms, or at random by up to 5 ms); it never goes back
    /// and never shows what was not heard yet.
    #[test]
    fn the_wave_moves_two_device_pixels_a_frame_on_its_clock() {
        let p = violet::frame::PERIOD.as_secs_f64();
        let t0 = Instant::now();
        let at = |s: f64| t0 + Duration::from_secs_f64(s.max(0.0));
        let bar = |t: f64| fp::px(fp::snap(180. + (40. / 20. - t as f32) * PIXELS_A_SECOND));
        let mut seed = 0x5851_f42d_4c95_7f2du64;
        let mut random = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % 11) as f64 / 1000.0 - 0.005
        };
        for pattern in 0..4 {
            let mut r = Readout::default();
            r.reset(0.0);
            let (mut reports, mut last, mut frames) = (0u32, -1.0f64, 0);
            let mut x_was = None;
            for f in 0..300u32 {
                let now = 0.01 + f as f64 * p;
                // the microphone's buffers: every 50 ms, early or late
                loop {
                    let due = (reports + 1) as f64 * 0.05;
                    let wobble = match pattern {
                        0 => 0.0,
                        1 => if reports % 2 == 0 { 0.002 } else { -0.002 },
                        // (a buffer of 50 ms completes with the driver's next period of 20)
                        2 => (due * 1000.0 / 20.0).ceil() * 0.02 - due,
                        _ => random(),
                    };
                    if due + wobble > now {
                        break;
                    }
                    reports += 1;
                    r.report(due, at(due + wobble), 1.0, wave_lag(0.05));
                }
                let t = r.frame(at(now));
                assert!(t >= last, "it never goes back: {t} after {last}");
                assert!(t <= r.heard() + 1e-9, "never what was not heard yet");
                last = t;
                let x = bar(t);
                if let Some(was) = x_was.filter(|_| f > 20) {
                    frames += 1;
                    assert_eq!(was - x, 2, "pattern {pattern}, frame {f}");
                }
                x_was = Some(x);
            }
            assert!(frames > 250);
        }
    }

    /// perf-5: while it records, a frame draws and shows only the stage (the wave and the time)
    /// at the screen's width, the same as drawn whole; the loop asks for every frame.
    #[test]
    fn while_it_records_a_frame_is_only_the_stage() {
        let (mut app, k, fonts) = (app(), Kit::load(), Fonts::load());
        let (mut cv, mut page, mut held) = (Canvas::new(violet::W, violet::H), Canvas::new(violet::W, violet::H), Held::default());
        app.simulated = Some(None);
        app.rec();
        app.tick(Instant::now());
        assert_eq!(app.frame(&mut cv, &mut page, &k, &fonts, &mut held), Some(cv.bounds()));
        assert!(app.rest().is_some_and(|w| w <= violet::frame::PERIOD), "every frame while it records");
        // a column heard, a frame later
        app.stand_in.as_mut().unwrap().next = Instant::now() - Duration::from_millis(120);
        std::thread::sleep(Duration::from_millis(20));
        app.tick(violet::frame::time());
        let shown = app.frame(&mut cv, &mut page, &k, &fonts, &mut held).expect("a frame");
        let st = app.stage();
        assert_eq!(shown, Rect::new(0, fp::px(st.wave) - 2, violet::W as i32, fp::px(st.clock + fp::t().readout_lg.line) + 4));
        assert!(shown.height() >= 64 && shown.height() < 900);
        as_whole(&app, &cv, &k, &fonts);
    }

    /// perf-8: a search that found nothing shows the bar that hands it to the agent; its film
    /// steps 12 times a second, and the Recorder waits for the step (not for every frame of the
    /// panel), then draws and shows only the film's rows.
    #[test]
    fn an_empty_search_asks_for_a_frame_only_when_its_film_steps() {
        let (mut app, k, fonts) = (app(), Kit::load(), Fonts::load());
        let (mut cv, mut page, mut held) = (Canvas::new(violet::W, violet::H), Canvas::new(violet::W, violet::H), Held::default());
        app.search = "tape".into();
        app.tick(Instant::now());
        assert!(app.offer.playing());
        app.frame(&mut cv, &mut page, &k, &fonts, &mut held);
        // the wait is the film's next step (at most a twelfth of a second), not the next frame
        let (wait, film) = (app.rest().expect("a wait"), app.offer.next_change().unwrap());
        assert!(wait <= Duration::from_micros(83_600) && wait.abs_diff(film) < Duration::from_millis(2), "{wait:?} {film:?}");
        app.offer.track(None);
        assert_eq!(app.rest(), None, "nothing else asks for frames");
        app.tick(Instant::now());
        app.frame(&mut cv, &mut page, &k, &fonts, &mut held);
        let wait = app.offer.next_change().unwrap();
        std::thread::sleep(wait);
        assert!(app.tick(Instant::now()), "the film stepped");
        let shown = app.frame(&mut cv, &mut page, &k, &fonts, &mut held).expect("a frame");
        let (top, _) = app.window();
        let film = fp::parts::offer_film(layout::MARGIN, top);
        assert_eq!(shown, Rect::new(0, film.y0, violet::W as i32, film.y1));
        assert_eq!(shown.height(), 64);
        as_whole(&app, &cv, &k, &fonts);
    }

    /// perf-6: a menu that scales draws and shows only its rows; a sheet that rises is the page
    /// under it with the scrim laid in one pass; both are the frame drawn whole.
    #[test]
    fn a_menu_draws_only_its_rows_and_a_rising_sheet_is_the_page_under_a_scrim() {
        let (mut app, k, fonts) = (app(), Kit::load(), Fonts::load());
        let (mut cv, mut page, mut held) = (Canvas::new(violet::W, violet::H), Canvas::new(violet::W, violet::H), Held::default());
        app.open(0);
        let t0 = Instant::now();
        app.tick(t0);
        app.frame(&mut cv, &mut page, &k, &fonts, &mut held);
        app.sheet = Sheet::More;
        app.tick(t0 + Duration::from_millis(17));
        let first = app.frame(&mut cv, &mut page, &k, &fonts, &mut held).unwrap();
        app.tick(t0 + Duration::from_millis(34));
        let shown = app.frame(&mut cv, &mut page, &k, &fonts, &mut held).expect("a frame");
        assert!(first.height() == violet::H as i32 && shown.height() < 480, "{shown:?}");
        assert_eq!((shown.x0, shown.x1), (0, violet::W as i32));
        as_whole(&app, &cv, &k, &fonts);
        // the menu gone, the sheet of options rising
        app.sheet = Sheet::None;
        app.tick(t0 + Duration::from_secs(1));
        app.tick(t0 + Duration::from_secs(3));
        assert!(app.pop.frame(t0 + Duration::from_secs(3)).is_none());
        app.sheet = Sheet::Options;
        let t1 = t0 + Duration::from_secs(4);
        app.tick(t1);
        app.frame(&mut cv, &mut page, &k, &fonts, &mut held);
        for n in 1..4 {
            app.tick(t1 + Duration::from_millis(17 * n));
            assert!(app.rise.moving());
            assert_eq!(app.frame(&mut cv, &mut page, &k, &fonts, &mut held), Some(cv.bounds()));
            assert!(held.under.is_some(), "the page under it is kept");
            as_whole(&app, &cv, &k, &fonts);
        }
    }

    #[test]
    fn the_stand_in_for_a_microphone_is_asked_for_by_name() {
        assert_eq!(stand_in_asked(None), None);
        assert_eq!(stand_in_asked(Some("simulated")), Some(None));
        assert_eq!(stand_in_asked(Some("simulated:4.2")), Some(Some(4.2)));
        assert_eq!(stand_in_asked(Some("simulated:x")), None);
        assert_eq!(stand_in_asked(Some("off")), None);
    }

    /// A recording that is being finished is not recording any more, but the loop still waits
    /// for the microphone's last report, so it is kept (and its page leaves) without a touch.
    #[test]
    fn a_recording_being_finished_is_kept_without_a_touch() {
        let mut app = app();
        // (the real microphone: there is none here, its thread stops at once)
        app.rec();
        assert!(app.capture.is_some());
        app.finish();
        assert!(app.finishing && !app.recording());
        assert!(app.rest().is_some(), "the loop waits for the last report, not for a touch");
        // once it has come, the page goes back to the list
        let t0 = Instant::now();
        while app.capture.is_some() && t0.elapsed() < Duration::from_secs(2) {
            std::thread::sleep(app.rest().unwrap_or(Duration::from_millis(5)).min(Duration::from_millis(50)));
            app.tick(Instant::now());
        }
        assert!(app.capture.is_none() && app.page == Page::Library);
    }

    #[test]
    fn home_s_tile_hears_the_microphone_only_while_it_records() {
        let mut app = app();
        assert_eq!(level_now(&app), 0.);
        app.simulated = Some(Some(1.));
        app.rec();
        // the stand-in gives a column every twentieth of a second until its limit, then holds
        app.stand_in.as_mut().unwrap().next = Instant::now() - Duration::from_secs(5);
        app.tick(Instant::now());
        assert_eq!((app.levels.len(), app.samples), (COLUMNS, RATE));
        app.levels.push(0.6);
        assert_eq!(level_now(&app), 0.6);
        app.paused = true;
        assert_eq!(level_now(&app), 0.);
        // finished, a simulated recording joins the library under its number, like a real one
        app.paused = false;
        app.samples = RATE;
        app.finish();
        assert_eq!((app.page, app.book.clips[0].title.as_str(), app.book.next), (Page::Library, "Recording 3", 4));
        assert_eq!(level_now(&app), 0.);
    }
}

#[cfg(test)]
mod bench;
