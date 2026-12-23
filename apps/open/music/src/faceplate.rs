//! Music as Faceplate draws it (os/apps/music.js): the genres (Round 23: two to a row, each
//! Home's own square half tile with its name and its mark), a genre's mixtapes, one tape and
//! its tracks, the mini player, and the player built like a pocket radio: a loudspeaker
//! grille, a label plate, a tape scale behind a fixed line, a few large keys and a bar for
//! the volume.
use crate::{
    kit::{self, Kit, Size, H, W},
    library::{self, Track, STATIONS},
    player::BANDS,
    sync::LinkMode,
    tapes::{self, Tape},
    ui::{self, Picker, PlaylistKind, View},
};
use std::{
    collections::HashSet,
    f32::consts::PI,
    time::{Duration, Instant},
};
use violet::{
    device::{TOUCH_DOWN, TOUCH_MOVE, TOUCH_UP},
    faceplate::{
        self as fp,
        parts::{self, Tone, FULL},
        spring::{project, rubberband, smoothstep, Glide, Motion, Tracker},
        tokens::{gesture, layout, press, size, space, spring},
        Hold, Style,
    },
    keyboard::{self, Key, Keyboard},
    Canvas,
};

mod sketch;
mod studio;

/// The screen in view is a list of tracks (a tape, or one of the older look's lists).
fn rows_page(view: &View) -> bool {
    matches!(view, View::Playlist(kind) if !matches!(kind, PlaylistKind::Genre(_)))
}

/// The genre whose mixtapes are in view.
fn genre_page(view: &View) -> Option<&str> {
    match view {
        View::Playlist(PlaylistKind::Genre(g)) => Some(g),
        _ => None,
    }
}

/// What the first screen and a genre's screen hold: the Favorites entry, a genre (its place
/// in the feed), or a tape (its place among all tapes).
#[derive(Clone, Copy, PartialEq, Debug)]
enum Item {
    Favorites,
    Genre(usize),
    Tape(usize),
}

/// The genres and tapes of the library, and where each one shown stands in the list
/// (x, y from the top of what scrolls, width, height).
struct Shelf<'a> {
    genres: Vec<&'a str>,
    tapes: Vec<Tape<'a>>,
    items: Vec<(Item, f32, f32, f32, f32)>,
    height: f32,
}

/// A name broken into lines no wider than `width`; a name that takes two lines is broken
/// where the two are most alike in length (`text-wrap: balance`: "Future / French House").
fn balanced(f: &fp::Typography, style: Style, text: &str, width: f32) -> Vec<String> {
    let lines = parts::wrap(f, style, text, width);
    if lines.len() != 2 {
        return lines;
    }
    let words: Vec<&str> = text.split_whitespace().collect();
    let longer = |(a, b): &(String, String)| f.width(style, a).max(f.width(style, b));
    (1..words.len())
        .map(|at| (words[..at].join(" "), words[at..].join(" ")))
        .filter(|pair| longer(pair) <= width)
        .min_by(|p, q| longer(p).total_cmp(&longer(q)))
        .map_or(lines, |(a, b)| vec![a, b])
}

/// Minutes and seconds, to the nearest second (`short` of the reference).
fn time(ms: u64) -> String {
    let s = ms.saturating_add(500) / 1000;
    format!("{}:{:02}", s / 60, s % 60)
}

/// What the screens show: the library, what plays, how it sounds now, and Mac Locomo sync/generation state.
pub struct Scene<'a> {
    pub view: &'a View,
    pub tracks: &'a [Track],
    /// The tracks of the list in view, as places in `tracks`.
    pub filtered: &'a [usize],
    /// IDs of tracks cached locally on the device (built-in + downloaded MP3s).
    pub local_ids: &'a HashSet<String>,
    pub current: Option<&'a Track>,
    pub downloading_id: Option<&'a str>,
    pub playing: bool,
    pub pos_ms: u64,
    pub bands: [f32; BANDS],
    pub level: f32,
    /// The system's volume, 0 to 15.
    pub volume: u32,
    /// Mac Locomo connection mode (LAN, Relay, Offline).
    pub link: &'a LinkMode,
    /// Active sync progress text (e.g. "Saving favorites 2/5…", "Downloading over Wi-Fi…").
    pub sync_msg: &'a str,
    /// Active Mac Locomo status (e.g. "Generating Cool Jazz…").
    pub mac_status: &'a str,
    /// Native Faceplate Generate view state.
    pub gen_mode: usize,
    pub gen_station: usize,
    pub gen_length: usize,
    pub gen_count: u32,
    pub gen_picker: Option<Picker>,
}

/// What a touch asks for; the application carries it out.
#[derive(Clone, PartialEq, Debug)]
pub enum Action {
    /// A genre opens to its mixtapes.
    OpenGenre(String),
    /// A mixtape: its genre and its name.
    OpenTape(String, String),
    /// Open the Favorites track list.
    OpenFavorites,
    /// Open the native Faceplate Generate view, optionally pre-selecting a station.
    OpenGenerate(Option<String>),
    Back,
    /// Play a track of the list in view (its place in the list) and open the player.
    PlayRow(usize),
    /// (Studio) Play a track found by the search (its id), its genre after it, and open the player.
    PlayTrack(String),
    /// Toggle favorite on a specific track ID (persisted + synced to Mac Locomo).
    ToggleFavorite(String),
    /// Toggle favorite on the currently playing track.
    ToggleCurrentFavorite,
    /// Download all uncached favorite tracks from Mac for offline playback.
    SyncFavorites,
    /// Trigger a Mac Locomo library refresh & link probe.
    RefreshLibrary,
    /// Native Generate view controls.
    GenMode(usize),
    GenOpenStationPicker,
    GenOpenLengthPicker,
    GenSelectStation(usize),
    GenSelectLength(usize),
    GenClosePicker,
    GenCount(u32),
    GenStart,
    GenStop,
    OpenPlayer,
    ClosePlayer,
    Toggle,
    /// The next track (1) or the one before (-1).
    Step(isize),
    Seek(u64),
    Volume(u32),
    /// Everything that is made is asked of the agent, in words.
    Ask(String),
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Hit {
    /// The search field, and the quiet key in it that clears it.
    Search,
    Clear,
    /// The Mac Locomo status pill at top right (tap to refresh library).
    MacStatus,
    /// Compact Save All action inside the Favorites card.
    SaveAll,
    /// Favorites, a genre, or a tape of the list in view (its place in `Shelf::items`).
    Item(usize),
    Row(usize),
    /// Heart toggle on a track row.
    RowHeart(usize),
    /// Heart toggle at the top right of the pocket-radio player.
    PlayerHeart,
    Back,
    Close,
    Mini,
    MiniKey,
    Generate,
    /// Footer Save All key on the Favorites page when uncached favorites exist.
    FavSaveAll,
    /// The bar a search that found nothing offers: it hands the words to the agent.
    Offer,
    Prev,
    Play,
    Next,
    /// Studio: a place at the foot, and the black Play of a tape.
    Place(usize),
    PlayAll,
    /// Native Generate view controls.
    GenMode(usize),
    GenStation,
    GenLength,
    GenCountDec,
    GenCountInc,
    GenPreset(usize),
    GenSubmit,
    GenStop,
    GenPickerRow(usize),
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Drag {
    None,
    Scroll,
    /// The tape is wound: the scale follows the finger from where it was.
    Scale(u64),
    Volume,
    /// The grille is carried sideways: thrown far enough, the next track or the one before.
    Grille,
    /// The top of the player, pulled down to put it away.
    Handle,
    /// The strip at the left edge of a page that came in from the right: it draws the page
    /// back (os/pane.js grip). True when the list lies under it (a vertical move scrolls it).
    Edge(bool),
    /// (Studio, 9 Dec item 42) Music's two places carried sideways by a finger, the places' white
    /// tile with them (faceplate interactions.musicPlaces).
    Swipe,
}

struct Down {
    x: f32,
    y: f32,
    drag: Drag,
    moved: bool,
    /// The finger's samples by the touch's own times (gesture.js Tracker).
    trail: Tracker,
    /// Where the part it carries stood when the finger came down (it may have been caught
    /// mid-flight), and the slop taken out once the drag was recognised.
    from: f32,
    ox: f32,
    /// Winding: the second under the line when it was last felt, and whether the tape stood
    /// at one of its ends.
    wound: (u64, bool),
}

/// What a key gives as it goes down (fp-button's `pressable`): every strong, accent and square
/// key "press" (the Generate keys, the play key, the square keys: back, close, the mini
/// player's, the one that clears the search, hearts, status/save/stepper keys); a tile, a row,
/// the previous and next keys nothing.
fn press_feel(hit: Hit) -> Option<&'static str> {
    match hit {
        // the accent key and the strong one
        Hit::Generate | Hit::FavSaveAll | Hit::GenSubmit | Hit::Play | Hit::PlayAll => fp::feel::key_press(true, false),
        Hit::Back
        | Hit::Close
        | Hit::MiniKey
        | Hit::Clear
        | Hit::MacStatus
        | Hit::SaveAll
        | Hit::RowHeart(_)
        | Hit::PlayerHeart
        | Hit::GenCountDec
        | Hit::GenCountInc
        | Hit::GenPreset(_)
        | Hit::GenStop => fp::feel::key_press(false, true),
        Hit::GenMode(_) => Some("tick"),
        Hit::Prev | Hit::Next => fp::feel::key_press(false, false),
        Hit::Search
        | Hit::Item(_)
        | Hit::Row(_)
        | Hit::Mini
        | Hit::Offer
        | Hit::GenStation
        | Hit::GenLength
        | Hit::GenPickerRow(_)
        | Hit::Place(_) => None,
    }
}

/// Winding is felt (os/apps/music.js, interactions.haptics.scrub): every second that passes
/// under the line a tick, every fifteenth (a long mark) a press, and either end of the tape a
/// commit, once, as it is reached. `wound` is (the second last felt, at an end); `want` is
/// where the finger asks for (ms, before it is held to the tape), `length` the tape's.
fn scrub_feel(wound: &mut (u64, bool), want: f32, length: f32) -> Option<&'static str> {
    use fp::interactions::haptics::scrub;
    let at = want <= 0. || want >= length;
    let second = (want.clamp(0., length) / 1000.) as u64;
    let mut felt = None;
    if at != wound.1 {
        wound.1 = at;
        if at {
            felt = Some(scrub::END);
        }
    }
    if second != wound.0 {
        if !at {
            felt = felt.or(Some(if second % scrub::LONG as u64 == 0 { scrub::LONG_MARK } else { scrub::SECOND }));
        }
        wound.0 = second;
    }
    felt
}

/// The eased sound of one grille and the size every hole has now.
struct Pattern {
    at: Instant,
    bands: [f32; 8],
    level: f32,
    live: f32,
    track: String,
    n: usize,
    amp: Vec<f32>,
}

/// Holes across the grille of the player, of a tape on the shelf, of a track in a list.
const HOLES: usize = 21;
const HOLES_TILE: usize = 13;
const HOLES_ROW: usize = 9;
/// The tape scale: pixels a second, and how long its ticks are.
const PIXELS_A_SECOND: f32 = 8.;
/// The grille is four fifths of what the face has, and never smaller than this.
const GRILLE_SHARE: f32 = 0.8;
const GRILLE_LEAST: f32 = 120.;
const REST_BARS: [f32; 8] = [0.3, 0.5, 0.75, 0.45, 0.6, 0.38, 0.55, 0.3];

fn ease(now: f32, to: f32, up: f32, down: f32, dt: f32) -> f32 {
    now + (to - now) * (1. - (-dt * if to > now { up } else { down }).exp())
}

/// The seed and the tempo of a track's picture: the mixtapes carry the reference's own;
/// a track from elsewhere has no tempo, so its seed comes from its name and it keeps time
/// with the clock.
fn pattern_of(t: &Track) -> (u32, f32) {
    match crate::synth::song(&t.id) {
        Some(song) => (song.seed, song.bpm as f32 / 60.),
        None => (t.id.bytes().fold(2166136261u32, |h, b| (h ^ b as u32).wrapping_mul(16777619)), 1.),
    }
}

/// How open a hole is, at rest and while its track plays (`drawGrille` in the reference, as
/// written): the four patterns are rings, a radial spectrum, bars and a spiral.
#[allow(clippy::too_many_arguments)]
fn hole(seed: u32, n: usize, col: usize, row: usize, beat: f32, level: f32, band: &dyn Fn(f32) -> f32) -> Option<(f32, f32)> {
    let mid = (n - 1) as f32 / 2.;
    let (dx, dy) = (col as f32 - mid, row as f32 - mid);
    let d = dx.hypot(dy) / (n as f32 / 2.);
    if d > 1. {
        return None;
    }
    let a = dy.atan2(dx);
    let (rings, arms) = ((2 + seed % 3) as f32, (2 + seed % 2) as f32);
    Some(match seed % 4 {
        0 => {
            let wave = 0.5 + 0.5 * (d * rings * 2. * PI - beat * PI).cos();
            (((0.12 + 0.88 * wave) * (0.45 * level + 0.75 * band(d))).min(1.), 0.12 + 0.3 * (0.5 + 0.5 * (d * rings * 2. * PI).cos()))
        }
        1 => ((band(d) * (0.82 + 0.18 * (a * 6. + beat * PI).cos()) + 0.25 * level * (1. - d)).min(1.), 0.34 - 0.2 * d),
        2 => {
            let f = (col as f32 + 0.5) / n as f32;
            let yn = dy.abs() / (n as f32 / 2.);
            let rest = REST_BARS[((f * 8.) as usize).min(7)];
            (0.05 + 0.9 * (1. - smoothstep(-0.42, 0.3, yn - band(f) * 1.05)), 0.08 + 0.37 * (1. - smoothstep(-0.25, 0.2, yn - rest)))
        }
        _ => {
            let sweep = 0.5 + 0.5 * (a * arms + d * 7. - beat * PI / 2.).cos();
            ((sweep * (0.12 + band(d) * 1.05)).min(1.), 0.1 + 0.34 * sweep)
        }
    })
}

/// Where the parts of the player stand, from the bottom up (`.mu-deck`).
#[derive(Clone, Copy, PartialEq, Debug)]
struct Player {
    /// The face: the room the grille stands in.
    face: (f32, f32),
    grille: (f32, f32, f32),
    plate: f32,
    scale: f32,
    keys: f32,
    bar: f32,
}

fn player() -> Player {
    let look = fp::look();
    let bar = kit::foot() - size::CONTROL_MD;
    let keys = bar - layout::SEAM - look.key;
    let scale = keys - layout::SEAM - size::CONTROL_MD;
    let plate = scale - layout::SEAM - look.control_lg;
    let face = (parts::TOP + size::CONTROL_MD + layout::STACK_MD, plate - layout::SEAM - layout::STACK_LG);
    let side = ((W - 2. * layout::MARGIN).min(face.1 - face.0) * GRILLE_SHARE).max(GRILLE_LEAST);
    Player { face, grille: ((W - side) / 2., face.0 + (face.1 - face.0 - side) / 2., side), plate, scale, keys, bar }
}

fn tile_height() -> f32 {
    2. * fp::look().control_lg + space::S16
}

fn row_height() -> f32 {
    fp::look().control_lg
}

/// Height of the full-width featured Favorites category tile at the top of the Genres shelf.
fn fav_height() -> f32 {
    tile_height()
}

/// Preset track counts in Batch generation mode.
const GEN_PRESETS: [u32; 4] = [3, 5, 10, 20];

/// Shared vertical layout for the native Faceplate Generate view (`View::Generate`),
/// used by both hit-testing and drawing so targets always match rendered geometry.
struct GenLayout {
    seg_y: f32,
    list_y: f32,
    row_h: f32,
    tracks_label_y: f32,
    stepper_y: f32,
    presets_y: f32,
    presets_h: f32,
    status_y: f32,
    status_h: f32,
    stop_y: f32,
    stop_h: f32,
    submit_y: f32,
    submit_h: f32,
}

impl GenLayout {
    fn compute(f: &fp::Typography, mode: usize) -> Self {
        let top = parts::head_foot(true, 0.0);
        let seg_y = top;
        let list_y = seg_y + size::CONTROL_MD + layout::STACK_MD;
        let row_h = fp::look().row;
        let list_end = list_y + 2.0 * row_h;
        let tracks_label_y = list_end + layout::STACK_MD;
        let stepper_y = tracks_label_y + parts::group_label_height(f, "Tracks", FULL);
        let presets_y = stepper_y + size::CONTROL_MD + layout::SEAM;
        let presets_h = space::S40;
        let config_end = match mode {
            0 => list_end,
            1 => presets_y + presets_h,
            _ => list_y + 116.0,
        };
        let status_y = config_end + layout::STACK_MD;
        let status_h = row_h;
        let submit_h = Size::Key.height();
        let submit_y = kit::foot() - submit_h;
        let stop_h = size::CONTROL_MD;
        let stop_y = submit_y - layout::SEAM - stop_h;
        Self {
            seg_y,
            list_y,
            row_h,
            tracks_label_y,
            stepper_y,
            presets_y,
            presets_h,
            status_y,
            status_h,
            stop_y,
            stop_h,
            submit_y,
            submit_h,
        }
    }
}

/// Whether the Mac status indicates an active generation / overnight job.
fn is_mac_generating(mac_status: &str) -> bool {
    !mac_status.is_empty()
        && (mac_status.contains("Generating")
            || mac_status.contains("Requested")
            || mac_status.contains("Overnight"))
}

/// Whether the secondary Stop / Disarm key should be shown on the Generate screen.
fn gen_show_stop(s: &Scene) -> bool {
    s.gen_mode != 0 || is_mac_generating(s.mac_status)
}

/// Text and lamp colour for the understated Mac Locomo status pill.
fn mac_pill_info(s: &Scene) -> (String, u32) {
    let bx = fp::b();
    let lamp = match s.link {
        LinkMode::Lan => bx.active,
        LinkMode::Relay => bx.link,
        LinkMode::Offline => bx.ink_4,
    };
    let text = if !s.sync_msg.is_empty() {
        s.sync_msg.to_string()
    } else if is_mac_generating(s.mac_status) {
        s.mac_status.to_string()
    } else {
        s.link.label().to_string()
    };
    (text, lamp)
}

/// Frame `(x, y, w, h)` and fitted label for the Mac status pill in a screen's header.
fn mac_pill_frame(f: &fp::Typography, s: &Scene, y: f32, max_w: f32) -> ((f32, f32, f32, f32), String, u32) {
    let (label, lamp) = mac_pill_info(s);
    let style = fp::t().caption;
    let icon_side = 13.0;
    let lamp_part = space::S12 + size::LAMP_MD + space::S8;
    let trail_part = space::S8 + icon_side + space::S12;
    let text_room = (max_w - lamp_part - trail_part).max(24.0);
    let shown = f.fit(style, &label, text_room);
    let w = (lamp_part + f.width(style, &shown) + trail_part).ceil().min(max_w);
    let x = layout::MARGIN + FULL - w;
    ((x, y, w, size::CONTROL_SM), shown, lamp)
}

/// Compact "Save All" button width inside the Favorites card.
fn fav_save_all_width(f: &fp::Typography) -> f32 {
    (f.width(fp::t().caption, "Save All") + size::ICON_XS + space::S4 + 2.0 * space::S12).ceil().max(88.0)
}

/// Left edge of the heart toggle touch target on a track row.
fn row_heart_hit_left() -> f32 {
    layout::MARGIN + FULL - size::TARGET - space::S4
}

/// Whether the Favorites page footer key should offer "Save all offline" instead of "Generate a track".
fn fav_footer_save_all(s: &Scene) -> bool {
    matches!(s.view, View::Playlist(PlaylistKind::Favorites))
        && s.link.is_connected()
        && !tapes::uncached_favorite_ids(s.tracks, s.local_ids).is_empty()
}

/// A line whose height is a share of its size (`line-height: 1.2`), as the mini player and
/// the label plate set the name of a track.
fn tight(style: Style, share: f32) -> Style {
    Style { line: style.size * share, ..style }
}

/// Small print that keeps the tracking of the text it stands in (the tape under a title).
fn micro() -> Style {
    let (micro, label) = (fp::t().micro, fp::t().label);
    Style { tracking_em: label.tracking_em * label.size / micro.size, ..micro }
}

pub struct Music {
    /// The Faceplate look; false shows the look Music had before it.
    pub native: bool,
    patterns: Vec<Pattern>,
    k: Kit,
    /// The list's physics (thrown, past its ends and back).
    scroll: fp::scroll::Scroller,
    /// The touch being handled was sampled at this time (`Event::t_us`).
    pub stamp: u64,
    /// The film of the bar that hands an empty search to the agent.
    offer: parts::OfferClock,
    pressed: Option<Hit>,
    down: Option<Down>,
    /// How far the grille is carried to the side, and the track it is leaving for.
    swing: Motion,
    leaving: Option<isize>,
    began: Instant,
    /// What is typed into "Search music", and whether the field has the caret.
    search: String,
    typing: bool,
    keys: Keyboard,
    /// The finger that is down came down on the keyboard.
    on_keys: bool,
    /// How far the keyboard is up, 0 to 1: the deck rides on it and its key gives way.
    stale: bool,
    /// Where the lists under the screen in view stood when it was opened over them: going
    /// back finds each where it was left.
    kept: Vec<f32>,
    /// The speed (logical px a second) of the hand that threw the player or a page shut, and
    /// how far it had carried it: the glide it leaves on begins there, at that speed.
    thrown: (f32, f32),
    /// The player pulled down by its top, or a page drawn back by its edge, logical px: it
    /// follows the finger one to one and, let go short of leaving, glides back with the
    /// hand's speed (os/pane.js). `carry_right`: a page from the right (else the player).
    carry: Glide,
    carry_right: bool,
    /// The keys going down and coming back on the spring `press` (2 px an edge).
    presses: parts::Presses,
    /// The volume bar's steps under the finger: a tick at each, a commit at either end.
    notches: fp::feel::Notches,
    /// What the Studio design keeps (studio.rs).
    st: studio::State,
}

impl Music {
    pub fn new() -> Self {
        Self { native: true, patterns: Vec::new(), k: Kit::load(), scroll: fp::scroll::Scroller::new(1.0, 0.0), stamp: 0, offer: Default::default(), pressed: None, down: None, swing: Motion::at(0.), leaving: None, began: Instant::now(), search: String::new(), typing: false, keys: Keyboard::with_action("search"), on_keys: false, stale: false, kept: Vec::new(), thrown: (0., 0.), carry: Glide::at(0.), carry_right: false, presses: Default::default(), notches: Default::default(), st: Default::default() }
    }

    /// A screen comes into view: its list starts at its top and nothing is held.
    pub fn enter(&mut self) {
        self.set_typing(false);
        self.offer.track(None);
        self.scroll.set(0.);
        self.swing.set(0.);
        self.leaving = None;
        self.pressed = None;
        // (its keys at rest: a key let go as the screen before went is only in that screen's
        // picture now, and Back is one key on every page)
        self.presses.clear();
        self.down = None;
        self.carry.set(0.);
    }

    /// A page opens over the screen in view (a genre, a tape): its list starts at its top,
    /// and the one under it is kept where it stands.
    pub fn deeper(&mut self) {
        self.kept.push(self.scroll.offset());
        self.enter();
    }

    /// Back to the screen under this one, its list where it was left.
    pub fn back(&mut self) {
        let at = self.kept.pop().unwrap_or(0.);
        self.enter();
        self.scroll.set(at);
    }

    /// The player comes or goes: nothing is held, and the list under it stays where it was.
    pub fn rest(&mut self) {
        self.set_typing(false);
        self.offer.track(None);
        self.swing.set(0.);
        self.leaving = None;
        self.pressed = None;
        // (Close, let go as the player went, is at rest when the player is seen again)
        self.presses.clear();
        self.down = None;
        self.carry.set(0.);
    }

    /// Music went behind another application, or came back: no key is held, and a key held
    /// as it went is at rest when it is seen again (not springing up then, nor pressing
    /// itself on a later lift).
    pub fn leave(&mut self) {
        self.keys.cancel_emoji_touch();
        self.pressed = None;
        self.presses.clear();
    }

    /// Only the offer's film has a new frame: nothing else on the screen moves.
    pub fn film_only(&self) -> bool {
        self.offer.changed() && !(self.scroll.moving() || self.swing.moving() || self.keys.moving() || self.carry.moving() || self.presses.moving() || self.s_moving())
    }

    /// Is something on the screen moving by itself.
    pub fn animating(&self) -> bool {
        // (the offer's film steps 12 times a second: a frame when it has, not every frame, perf-8)
        self.scroll.moving() || self.swing.moving() || self.keys.moving() || self.offer.changed() || self.carry.moving() || self.presses.moving() || self.s_moving()
    }

    /// (9 Dec, item 38) How much of its pressed tone a key shows now (`Presses::tone`: at once
    /// under the finger, fading back once let go).
    fn tone(&self, hit: Hit) -> f32 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (hit, "tone").hash(&mut h);
        self.presses.tone(h.finish(), self.pressed == Some(hit))
    }

    /// How far a key stands down now, held or not (on the spring `press`).
    fn travel(&self, hit: Hit) -> f32 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        hit.hash(&mut h);
        self.presses.travel(h.finish(), self.pressed == Some(hit))
    }

    /// The player or the page in view as a finger carries it (or as it glides back): how far
    /// it is from its place (logical px) and whether it is a page from the right (drawn back
    /// to the right) or the player (pulled down). None while it stands in its place.
    pub fn carried(&self) -> Option<(f32, bool)> {
        (self.carry.value != 0. || self.carry.moving()).then_some((self.carry.value, self.carry_right))
    }

    /// Draw the screen under the one in view (`s.view` names it): the player's, as it is, or
    /// the page under a page from the right, its list where it was left.
    pub fn draw_under(&mut self, cv: &mut Canvas, s: &Scene, deeper: bool) {
        let (scroll, pressed) = (self.scroll.clone(), self.pressed.take());
        if let Some(&at) = self.kept.last().filter(|_| deeper) {
            self.scroll.set(at);
        }
        self.paint(cv, s);
        self.scroll = scroll;
        self.pressed = pressed;
    }

    fn set_typing(&mut self, on: bool) {
        if on && !self.typing {
            self.keys = Keyboard::with_action("search");
        }
        // the keyboard rises and falls by itself; the deck's key rides on it (round 18)
        if on { self.keys.show() } else if self.typing { self.keys.hide() }
        self.typing = on;
        self.on_keys &= on;
    }

    /// A key of the keyboard, the screen's or one that is plugged in.
    fn type_key(&mut self, key: Key) {
        if self.keys.emoji_search_input(key) { return; }
        if key == Key::Go {
            self.set_typing(false)
        } else {
            self.keys.press(key, &mut self.search, 64);
            self.scroll.set(0.);
        }
    }

    /// An event that is no touch: with the caret in the field, a key of a keyboard. True if it was taken.
    pub fn key_event(&mut self, e: &violet::Event) -> bool {
        let key = keyboard::from_event(e).filter(|_| self.typing);
        key.map(|key| self.type_key(key)).is_some()
    }

    /// Has the keyboard changed what the screen shows since this was last asked.
    pub fn stale(&mut self) -> bool {
        std::mem::take(&mut self.stale) || self.st.due
    }

    /// The speed of the hand that threw the player or a page shut, and how far it had
    /// carried it (logical px), once ((0, 0) when a key closed it).
    pub fn take_thrown(&mut self) -> (f32, f32) {
        std::mem::take(&mut self.thrown)
    }

    /// How long the keyboard can wait before it wants its time (delete repeats while held).
    pub fn wait(&self) -> Option<Duration> {
        let keys = self.keys.next_tick().filter(|_| self.typing).map(|at| at.saturating_duration_since(Instant::now()));
        // the offer's film, when it steps (perf-8); in Studio the drawings' boil and the ring
        [keys, self.offer.next_change(), self.s_wait().filter(|_| Self::studio())].into_iter().flatten().min()
    }

    /// What the first screen or a genre's screen shows, and where. The first screen: the
    /// featured Favorites card at the top, followed by the genres, two to a row, in their
    /// fixed order; with words in the field, Favorites if it matches, the genres that have
    /// them in their name, then every tape that has them in its name or in a track's title.
    /// A genre's screen: its mixtapes, one under the other.
    fn shelf<'a>(&self, s: &Scene<'a>) -> Shelf<'a> {
        let (genres, tapes) = (tapes::genres(s.tracks), tapes::tapes(s.tracks));
        let q = self.search.trim().to_lowercase();
        let has = |v: &str| v.to_lowercase().contains(&q);
        let show_fav = genre_page(s.view).is_none() && (q.is_empty() || "favorites".contains(&q));
        let (grid, list): (Vec<usize>, Vec<usize>) = match genre_page(s.view) {
            Some(g) => (Vec::new(), (0..tapes.len()).filter(|&i| tapes[i].genre == g).collect()),
            None if q.is_empty() => ((0..genres.len()).collect(), Vec::new()),
            None => (
                (0..genres.len()).filter(|&i| has(genres[i])).collect(),
                (0..tapes.len()).filter(|&i| has(&tapes[i].name) || tapes[i].tracks.iter().any(|t| has(&t.title))).collect(),
            ),
        };
        // a genre is Home's square half tile: two modules by two
        let half = kit::columns(0, 2).1;
        let mut items = Vec::new();
        let mut y = 0.;
        if show_fav {
            let fh = fav_height();
            items.push((Item::Favorites, layout::MARGIN, y, FULL, fh));
            y += fh + layout::SEAM;
        }
        let grid_top = y;
        for (n, &g) in grid.iter().enumerate() {
            let x = kit::columns(2 * (n % 2), 2).0;
            items.push((Item::Genre(g), x, grid_top + (n / 2) as f32 * (half + layout::SEAM), half, half));
            y = grid_top + (n / 2 + 1) as f32 * (half + layout::SEAM);
        }
        for &t in &list {
            items.push((Item::Tape(t), layout::MARGIN, y, FULL, tile_height()));
            y += tile_height() + layout::SEAM;
        }
        Shelf { genres, tapes, items, height: (y - layout::SEAM).max(0.) }
    }

    /// Let what moves by itself move on. A grille thrown off the screen asks for its track.
    pub fn tick(&mut self) -> Vec<Action> {
        // the instant of the frame to be drawn, on the panel's grid (diag-perf M1)
        let now = violet::frame::time();
        self.scroll.step(now);
        self.swing.advance(now, &spring::THROW, 0.5);
        self.carry.advance(now);
        self.keys.advance(now);
        self.s_tick(now);
        if self.typing {
            let (keys, redraw) = self.keys.tick();
            self.stale |= redraw || !keys.is_empty();
            for key in keys {
                self.type_key(key);
            }
        }
        let mut asked = Vec::new();
        if let Some(d) = self.leaving {
            let far = W + space::S48;
            if !self.swing.moving() || self.swing.value.abs() >= far - 1. {
                // it has left to one side; the next one comes in from the other
                self.leaving = None;
                asked.push(Action::Step(d));
                self.swing.set(d as f32 * far);
                self.swing.to(0., 0.);
            }
        }
        asked
    }

    // ------------------------------------------------------------ where things stand

    fn has_mini(s: &Scene) -> bool {
        s.current.is_some()
    }

    /// The key at the foot: its top, its height and its size. On the first screen it rides on
    /// the keyboard; on a genre's screen it is a key one module high, on a tape one of 64.
    fn key_box(&self, s: &Scene) -> (f32, f32, Size) {
        if rows_page(s.view) {
            (kit::foot() - Size::Lg.height(), Size::Lg.height(), Size::Lg)
        } else if genre_page(s.view).is_some() {
            (kit::foot() - Size::Key.height(), Size::Key.height(), Size::Key)
        } else {
            let (top, h) = self.key_frame();
            (top, h, Size::Key)
        }
    }

    /// The top of the deck's key, the top of the mini player if there is one, and the window
    /// the list scrolls in.
    fn list_frame(&self, s: &Scene) -> (f32, Option<f32>, (f32, f32)) {
        if *s.view == View::Generate {
            let top = parts::head_foot(true, 0.0);
            let key = kit::foot() - Size::Key.height();
            return (key, None, (top, kit::foot() - layout::SEAM));
        }
        if Self::studio() {
            let (top, bottom) = self.s_window(s);
            return (bottom, None, (top, bottom));
        }
        let page = matches!(s.view, View::Playlist(_));
        let key = self.key_box(s).0;
        let mini = Self::has_mini(s).then(|| key - layout::SEAM - row_height());
        // the head of a screen: the title, 8, the search field, 16 (Round 23); a page has no field
        let top = parts::head_foot(page, if page { 0. } else { size::CONTROL_MD });
        (key, mini, (top, mini.unwrap_or(key) - layout::SEAM))
    }

    /// How far the keyboard is up, 0 to 1.
    fn up(&self) -> f32 {
        if self.typing || self.keys.moving() { self.keys.up() } else { 0. }
    }

    /// The top of the row of the shelf's deck: it rides on the keyboard and stays as high as it
    /// is, and the room under it closes to one small step (round 18).
    fn deck_row(&self) -> f32 {
        let up = self.up();
        H - keyboard::foot(up) - keyboard::HEIGHT * up - keyboard::key_height(Size::Key.height(), up)
    }

    /// The key across that row: its top and its height. While the keyboard is up the key is
    /// a control high, in the middle of its row, by the same number the keyboard rises with
    /// (HANDOFF rounds 17 and 18; `notes-typing.json`).
    fn key_frame(&self) -> (f32, f32) {
        let h = keyboard::key_height(Size::Key.height(), self.up());
        // (the row gets low with the key: the key ends 8 above the keyboard, design 2 December)
        (self.deck_row(), h)
    }

    /// The search field stands 8 under the title (Round 23: "title, 8, search field, 16").
    fn search_top() -> f32 {
        parts::head_follows(false)
    }

    fn most_scroll(&self, s: &Scene) -> f32 {
        if Self::studio() && *s.view != View::Generate {
            return self.s_most_scroll(s);
        }
        let (_, _, (top, bottom)) = self.list_frame(s);
        if *s.view == View::Generate {
            let Some(picker) = s.gen_picker else { return 0. };
            let count = match picker {
                Picker::Station => STATIONS.len(),
                Picker::Length => ui::LENGTHS.len(),
            };
            let height = count as f32 * fp::look().row;
            return (height + space::S24 + layout::STACK_LG - (bottom - top)).max(0.);
        }
        let height = if rows_page(s.view) {
            (s.filtered.len() as f32 * (row_height() + layout::SEAM) - layout::SEAM).max(0.)
        } else {
            self.shelf(s).height
        };
        // under the last tile or row: the list's own 24 (`.mu-genres`, `.mu-shelf`, `.mu-tracks`)
        // and the display zone's 24 (`fp-display`: bottom padding stack-lg); music-genres-end
        // measures the last row's foot 48 over the window's
        (height + space::S24 + layout::STACK_LG - (bottom - top)).max(0.)
    }

    fn hit(&self, s: &Scene, x: f32, y: f32) -> Option<Hit> {
        if Self::studio() && *s.view != View::Generate {
            return self.s_hit(s, x, y);
        }
        let across = (layout::MARGIN..layout::MARGIN + FULL).contains(&x);
        if *s.view == View::NowPlaying {
            let p = player();
            let grow = (size::TARGET - size::CONTROL_SM) / 2.;
            if x < layout::MARGIN + size::CONTROL_SM + grow + space::S16 && y >= parts::TOP && y < parts::TOP + size::CONTROL_MD {
                return Some(Hit::Close);
            }
            if s.current.is_some()
                && x >= layout::MARGIN + FULL - size::CONTROL_SM - grow - space::S16
                && y >= parts::TOP
                && y < parts::TOP + size::CONTROL_MD
            {
                return Some(Hit::PlayerHeart);
            }
            if across && y >= p.keys && y < p.keys + fp::look().key {
                return Some(if x < kit::columns(1, 2).0 { Hit::Prev } else if x >= kit::columns(3, 1).0 { Hit::Next } else { Hit::Play });
            }
            return None;
        }
        if *s.view == View::Generate {
            if parts::back_hit(x, y) {
                return Some(Hit::Back);
            }
            if let Some(picker) = s.gen_picker {
                if !across {
                    return None;
                }
                let (_, _, (top, bottom)) = self.list_frame(s);
                if y < top || y >= bottom {
                    return None;
                }
                let row_h = fp::look().row;
                let count = match picker {
                    Picker::Station => STATIONS.len(),
                    Picker::Length => ui::LENGTHS.len(),
                };
                let n = ((y - top + self.scroll.offset()) / row_h) as usize;
                return (n < count).then_some(Hit::GenPickerRow(n));
            }
            let ((px, py, _pw, ph), _, _) = mac_pill_frame(&self.k.f, s, parts::BACK.1, 260.0);
            if x >= px - space::S8 && x <= layout::MARGIN + FULL + space::S4 && y >= parts::TOP && y < py + ph + space::S8 {
                return Some(Hit::MacStatus);
            }
            if !across {
                return None;
            }
            let g = GenLayout::compute(&self.k.f, s.gen_mode);
            if y >= g.seg_y && y < g.seg_y + size::CONTROL_MD {
                return Some(Hit::GenMode(parts::segment_at(x, layout::MARGIN, FULL, 3)));
            }
            if s.gen_mode != 2 {
                if y >= g.list_y && y < g.list_y + g.row_h {
                    return Some(Hit::GenStation);
                }
                if y >= g.list_y + g.row_h && y < g.list_y + 2.0 * g.row_h {
                    return Some(Hit::GenLength);
                }
            }
            if s.gen_mode == 1 {
                if y >= g.stepper_y && y < g.stepper_y + size::CONTROL_MD {
                    let (x0, w0) = kit::columns(0, 1);
                    let (x3, w3) = kit::columns(3, 1);
                    if x >= x0 && x < x0 + w0 {
                        return Some(Hit::GenCountDec);
                    }
                    if x >= x3 && x < x3 + w3 {
                        return Some(Hit::GenCountInc);
                    }
                }
                if y >= g.presets_y && y < g.presets_y + g.presets_h {
                    for i in 0..GEN_PRESETS.len() {
                        let (cx, cw) = kit::columns(i, 1);
                        if x >= cx && x < cx + cw {
                            return Some(Hit::GenPreset(i));
                        }
                    }
                }
            }
            if gen_show_stop(s) && y >= g.stop_y && y < g.stop_y + g.stop_h {
                return Some(Hit::GenStop);
            }
            if y >= g.submit_y && y < g.submit_y + g.submit_h {
                return Some(Hit::GenSubmit);
            }
            return None;
        }
        let page = matches!(s.view, View::Playlist(_));
        if page && parts::back_hit(x, y) {
            return Some(Hit::Back);
        }
        if !page {
            let pill_y = parts::title_top(false) + (fp::t().readout_md.line - size::CONTROL_SM) / 2.0;
            let ((px, _, _, _), _, _) = mac_pill_frame(&self.k.f, s, pill_y, 204.0);
            if x >= px - space::S8 && x <= layout::MARGIN + FULL + space::S4 && y >= parts::TOP && y < Self::search_top() {
                return Some(Hit::MacStatus);
            }
        }
        let (_, mini, (top, bottom)) = self.list_frame(s);
        if !across {
            return None;
        }
        let (key_top, key_h, _) = self.key_box(s);
        if y >= key_top && y < key_top + key_h {
            return Some(if fav_footer_save_all(s) { Hit::FavSaveAll } else { Hit::Generate });
        }
        if !page && y >= Self::search_top() && y < Self::search_top() + size::CONTROL_MD {
            return Some(if !self.search.is_empty() && parts::search_clear_hit(x, layout::MARGIN, FULL) { Hit::Clear } else { Hit::Search });
        }
        if mini.is_some_and(|my| y >= my && y < my + row_height()) {
            return Some(if x >= layout::MARGIN + FULL - space::S8 - size::CONTROL_MD - space::S8 { Hit::MiniKey } else { Hit::Mini });
        }
        if y < top || y >= bottom {
            return None;
        }
        let at = y - top + self.scroll.offset();
        if rows_page(s.view) {
            let step = row_height() + layout::SEAM;
            let n = (at / step) as usize;
            if n < s.filtered.len() && at - n as f32 * step < row_height() {
                return Some(if x >= row_heart_hit_left() { Hit::RowHeart(n) } else { Hit::Row(n) });
            }
            return None;
        }
        let shelf = self.shelf(s);
        if !page && shelf.items.is_empty() && parts::offer_hit(x, y, layout::MARGIN, top - self.scroll.offset(), FULL) {
            return Some(Hit::Offer);
        }
        let found = shelf.items.iter().position(|&(_, ix, iy, w, h)| x >= ix && x < ix + w && at >= iy && at < iy + h);
        if let Some(idx) = found {
            if let (Item::Favorites, ix, iy, _, ih) = shelf.items[idx] {
                if s.link.is_connected() && !tapes::uncached_favorite_ids(s.tracks, s.local_ids).is_empty() {
                    let btn_w = fav_save_all_width(&self.k.f);
                    let btn_h = size::CONTROL_SM;
                    let btn_left = ix + layout::PAD_LG;
                    let btn_top = iy + ih - layout::PAD_LG - btn_h;
                    if x >= btn_left - space::S4
                        && x <= btn_left + btn_w + space::S4
                        && at >= btn_top - space::S4
                        && at <= btn_top + btn_h + space::S4
                    {
                        return Some(Hit::SaveAll);
                    }
                }
            }
            return Some(Hit::Item(idx));
        }
        None
    }

    fn drag_at(&self, s: &Scene, x: f32, y: f32) -> Drag {
        if Self::studio() && *s.view != View::Generate {
            return self.s_drag_at(s, x, y);
        }
        if *s.view == View::NowPlaying {
            let p = player();
            return if y >= p.bar && y < kit::foot() {
                Drag::Volume
            } else if y >= p.scale && y < p.scale + size::CONTROL_MD {
                Drag::Scale(s.pos_ms)
            } else if y >= p.face.0 && y < p.face.1 {
                Drag::Grille
            } else if y < parts::TOP + size::CONTROL_MD {
                Drag::Handle
            } else {
                Drag::None
            };
        }
        if *s.view == View::Generate && s.gen_picker.is_none() {
            return Drag::None;
        }
        let (_, _, (top, bottom)) = self.list_frame(s);
        if y >= top && y < bottom { Drag::Scroll } else { Drag::None }
    }

    fn volume_at(x: f32) -> u32 {
        if Self::studio() {
            return Self::s_volume_at(x);
        }
        (((x - layout::MARGIN) / FULL).clamp(0., 1.) * 15.).round() as u32
    }

    /// A touch on the Faceplate screens. Returns what it asks for.
    pub fn touch(&mut self, kind: u16, x: i32, y: i32, s: &Scene) -> Vec<Action> {
        let asked = self.touch_on(kind, x, y, s);
        if self.pressed.is_none() {
            // a key let go (or slid off) is on its way back from now: `animating` says so at
            // once, and the loop draws it without waiting for the next touch
            self.presses.let_go();
        }
        asked
    }

    fn touch_on(&mut self, kind: u16, x: i32, y: i32, s: &Scene) -> Vec<Action> {
        // a touch that begins on the keyboard is the keyboard's until it lifts
        if self.typing && (self.on_keys || (kind == TOUCH_DOWN && y >= keyboard::TOP)) {
            self.on_keys = kind != TOUCH_UP;
            for key in self.keys.touch(kind, x, y, &self.search.clone()) {
                self.type_key(key);
            }
            return Vec::new();
        }
        let (x, y) = (x as f32 / fp::SCALE, y as f32 / fp::SCALE);
        let mut asked = Vec::new();
        let now = Instant::now();
        match kind {
            TOUCH_DOWN => {
                self.pressed = self.hit(s, x, y);
                let mut drag = self.drag_at(s, x, y);
                // a page from the right is drawn back by the strip at its left edge
                if (matches!(s.view, View::Playlist(_)) || (*s.view == View::Generate && s.gen_picker.is_none()))
                    && x < fp::back::edge()
                    && y >= parts::TOP
                    && matches!(drag, Drag::Scroll | Drag::None)
                {
                    drag = Drag::Edge(drag == Drag::Scroll);
                }
                let t_us = fp::scroll::stamp(self.stamp, now);
                // a list still moving is caught where it is: that touch presses nothing
                let mut caught = false;
                if matches!(drag, Drag::Scroll | Drag::Edge(true)) {
                    let (_, _, (top, bottom)) = self.list_frame(s);
                    self.scroll.resize(bottom - top, self.most_scroll(s));
                    caught = self.scroll.down(y, t_us, now);
                } else if self.scroll.moving() {
                    let at = self.scroll.offset();
                    self.scroll.set(at);
                }
                if caught {
                    self.pressed = None;
                    drag = Drag::Scroll;
                }
                // (Studio) the places' pages sliding are caught where they are by a touch on them
                if Self::s_swipes(s) && matches!(drag, Drag::Scroll) && self.s_catch() {
                    self.pressed = None;
                    drag = Drag::Swipe;
                }
                // a key is felt as it goes down, on the frame it is drawn down
                if let Some(kind) = self.pressed.and_then(press_feel) {
                    fp::feel::haptic(kind);
                }
                // the grille, the player or a page on its way back is caught where it is
                let mut from = 0.;
                if drag == Drag::Swipe {
                    from = self.s_pages_at();
                }
                if drag == Drag::Grille && self.leaving.is_none() {
                    self.swing.set(self.swing.value);
                    from = self.swing.value;
                }
                if matches!(drag, Drag::Handle | Drag::Edge(_)) && self.carry.moving() {
                    self.carry.set(self.carry.value);
                    from = self.carry.value;
                }
                let mut trail = Tracker::default();
                trail.start(t_us, x, y);
                self.down = Some(Down { x, y, drag, moved: caught, trail, from, ox: 0., wound: (s.pos_ms / 1000, false) });
                if let (true, Drag::Scale(at), Some(down)) = (Self::studio(), drag, self.down.as_mut()) {
                    // (8 Dec) in Studio a touch puts the tape where the finger is, felt as a
                    // second of it, and the line answers while it is held
                    down.wound = (at / 1000, false);
                    fp::feel::haptic(fp::interactions::haptics::scrub::SECOND);
                    asked.push(Action::Seek(at));
                    self.s_asked(at);
                    self.s_hold_line(true);
                }
                if drag == Drag::Volume && Self::studio() {
                    // (Studio's slider) held where it is: it greys and grows; only the finger's
                    // travel moves it, a touch that does not move puts it where it was touched
                    self.notches.start(s.volume.min(15) as f32 / 15.);
                    self.s_volume_down(s);
                } else if drag == Drag::Volume {
                    // the bar answers where the finger comes down: a step is felt (slider.js onTap)
                    let level = Self::volume_at(x);
                    self.notches.start(s.volume.min(15) as f32 / 15.);
                    self.notches.moved(level as f32 / 15.);
                    asked.push(Action::Volume(level));
                }
            }
            TOUCH_MOVE => {
                let t_us = fp::scroll::stamp(self.stamp, now);
                let Some(down) = &mut self.down else { return asked };
                let (dx, dy) = (x - down.x, y - down.y);
                down.trail.add(t_us, x, y);
                if dx.abs().max(dy.abs()) > press::CANCEL_DISTANCE {
                    self.pressed = None;
                }
                match down.drag {
                    Drag::Scroll => {
                        // (Studio) more sideways than down: the places' pages, not the list
                        if !down.moved && Self::s_swipes(s) && dx.abs() > gesture::SLOP && dx.abs() > dy.abs() {
                            down.drag = Drag::Swipe;
                            down.moved = true;
                            down.ox = dx.signum() * gesture::SLOP;
                            down.from = self.st.thumb.value;
                            self.pressed = None;
                            self.scroll.cancel(now);
                            let (from, travel) = (down.from, dx - down.ox);
                            self.set_typing(false);
                            self.s_carry_pages(from, travel);
                            return asked;
                        }
                        if !down.moved && dy.abs() > gesture::SLOP {
                            down.moved = true;
                            self.pressed = None;
                        }
                        if down.moved {
                            // one to one with the finger, and it gives past its ends
                            self.scroll.moved(y, t_us);
                        } else {
                            self.scroll.sample(y, t_us);
                        }
                    }
                    Drag::Scale(from) => {
                        let studio = Self::studio();
                        // (Studio's line takes the drag after 2: `drag(scale, { slop: 2 })`)
                        if !down.moved && dx.abs() >= if studio { 2. } else { size::STROKE_MARK } {
                            down.moved = true;
                        }
                        if down.moved {
                            let length = s.current.map_or(0, |t| t.duration_ms) as f32;
                            // the scale winds against the finger; Studio's line is a bar, so the
                            // finger takes the point along it
                            let want = if studio { from as f32 + dx / studio::LINE_SPAN * length } else { from as f32 - dx / PIXELS_A_SECOND * 1000. };
                            if let Some(kind) = scrub_feel(&mut down.wound, want, length) {
                                fp::feel::haptic(kind);
                            }
                            let want = want.clamp(0., length) as u64;
                            if studio {
                                self.s_asked(want);
                            }
                            asked.push(Action::Seek(want));
                        }
                    }
                    Drag::Swipe => {
                        if !down.moved && dx.abs() > gesture::SLOP {
                            down.moved = true;
                            down.ox = dx.signum() * gesture::SLOP;
                        }
                        if down.moved {
                            let (from, travel) = (down.from, dx - down.ox);
                            self.s_carry_pages(from, travel);
                        }
                    }
                    Drag::Volume if Self::studio() => {
                        // (Studio's slider, drag axis x after the slop) the value moves by the
                        // finger's travel along it
                        if !down.moved && dx.abs() > gesture::SLOP {
                            down.moved = true;
                            down.ox = dx.signum() * gesture::SLOP;
                        }
                        if down.moved {
                            let travel = dx - down.ox;
                            let level = self.s_volume_drag(travel);
                            self.notches.moved(level as f32 / 15.);
                            if level != s.volume {
                                asked.push(Action::Volume(level));
                            }
                        }
                    }
                    Drag::Volume => {
                        down.moved = true;
                        let level = Self::volume_at(x);
                        self.notches.moved(level as f32 / 15.);
                        if level != s.volume {
                            asked.push(Action::Volume(level));
                        }
                    }
                    Drag::Grille => {
                        if !down.moved && dx.abs() > gesture::SLOP && dx.abs() > dy.abs() {
                            down.moved = true;
                            // the slop is taken out: it does not jump as the drag starts
                            down.ox = dx.signum() * gesture::SLOP;
                        }
                        if down.moved && self.leaving.is_none() {
                            self.swing.set(down.from + dx - down.ox);
                        }
                    }
                    Drag::Handle => {
                        if !down.moved && dy > gesture::SLOP && dy > dx.abs() {
                            down.moved = true;
                            self.pressed = None;
                            down.ox = gesture::SLOP;
                        }
                        if down.moved {
                            // the player follows the finger one to one; upward it resists
                            let v = down.from + dy - down.ox;
                            self.carry.set(if v < 0. { rubberband(v, H) } else { v });
                            self.carry_right = false;
                        }
                    }
                    Drag::Edge(list) => {
                        if !down.moved && dx.hypot(dy) > gesture::SLOP {
                            if dx > 0. && dx > dy.abs() {
                                down.moved = true;
                                self.pressed = None;
                                down.ox = gesture::SLOP.min(dx);
                            } else if list && dy.abs() >= dx.abs() {
                                // it was the list the finger meant
                                down.drag = Drag::Scroll;
                                down.moved = true;
                                self.pressed = None;
                                self.scroll.moved(y, t_us);
                            } else {
                                down.drag = Drag::None;
                            }
                        } else if list && !down.moved {
                            self.scroll.sample(y, t_us);
                        }
                        if down.moved && down.drag == Drag::Edge(list) {
                            // the page follows the finger one to one; leftward it resists
                            let v = down.from + dx - down.ox;
                            self.carry.set(if v < 0. { rubberband(v, W) } else { v });
                            self.carry_right = true;
                        }
                    }
                    Drag::None => {}
                }
            }
            TOUCH_UP => {
                let pressed = self.pressed.take();
                let Some(mut down) = self.down.take() else { return asked };
                if matches!(down.drag, Drag::Scale(_)) && Self::studio() {
                    // let go: the line, its knob and the time settle back
                    self.s_hold_line(false);
                }
                if down.drag == Drag::Volume && Self::studio() {
                    // let go: it settles back; touched without moving, it goes where it was touched
                    let tapped = (!down.moved).then(|| Self::volume_at(x));
                    self.s_volume_up(tapped);
                    if let Some(level) = tapped {
                        fp::feel::haptic("tick");
                        self.pressed = None;
                        if level != s.volume {
                            asked.push(Action::Volume(level));
                        }
                        return asked;
                    }
                }
                if down.drag == Drag::Swipe {
                    // let go: where the pages would come to rest chooses the place; caught and let
                    // go still, they go on to the nearer one
                    down.trail.add(fp::scroll::stamp(self.stamp, now), x, y);
                    let (vx, _) = down.trail.velocity();
                    self.s_let_pages_go(down.from, vx, down.moved);
                    return asked;
                }
                if matches!(down.drag, Drag::Scroll | Drag::Edge(true)) && !down.moved {
                    self.scroll.cancel(now);
                }
                down.trail.add(fp::scroll::stamp(self.stamp, now), x, y);
                let (vx, vy) = down.trail.velocity();
                if !down.moved {
                    // caught on its way back and let go still: it goes on to its place
                    if matches!(down.drag, Drag::Handle | Drag::Edge(_)) && self.carry.value != 0. {
                        self.carry.to(0., true, 0., now);
                    }
                    if down.drag == Drag::Grille && self.leaving.is_none() && self.swing.value != 0. {
                        self.swing.to(0., 0.);
                    }
                }
                if down.moved {
                    match down.drag {
                        Drag::Scroll => {
                            // let go, the list runs on by its momentum, or comes back from past an end
                            self.scroll.up(fp::scroll::stamp(self.stamp, now), now);
                        }
                        Drag::Grille if self.leaving.is_none() => {
                            let rest = self.swing.value + project(vx, gesture::DECELERATION_FAST);
                            if rest.abs() > W / 2. && s.current.is_some() {
                                let d: isize = if rest < 0. { 1 } else { -1 };
                                // thrown: felt as it is let go (music.js: haptic('tick'))
                                fp::feel::haptic("tick");
                                self.leaving = Some(d);
                                self.swing.to(-(d as f32) * (W + space::S48), vx);
                            } else {
                                self.swing.to(0., vx);
                            }
                        }
                        Drag::Handle => {
                            let at = self.carry.value;
                            if at + project(vy, gesture::DECELERATION_FAST) > H * gesture::DISMISS_FRACTION {
                                // let go far enough: it goes from where the finger left it
                                // (os/pane.js: haptic('tick'))
                                self.thrown = (vy.max(0.), at.max(0.));
                                fp::feel::haptic("tick");
                                asked.push(Action::ClosePlayer);
                            } else {
                                // (the hand's speed whichever way it went: spring::Glide::release)
                                self.carry.release(0., true, vy, now);
                            }
                        }
                        Drag::Edge(_) => {
                            let at = self.carry.value;
                            // (9 Dec) iOS's rule (faceplate interactions.swipeBack, fp::back)
                            let (leaves, thrown) = fp::back::release(&down.trail, at / W, W);
                            if leaves {
                                self.thrown = (thrown.max(0.), at.max(0.));
                                fp::feel::haptic("tick");
                                asked.push(Action::Back);
                            } else {
                                self.carry.release(0., true, vx, now);
                            }
                        }
                        _ => {}
                    }
                    return asked;
                }
                let here = self.hit(s, x, y);
                let Some(hit) = pressed.filter(|p| here == Some(*p)) else {
                    // a touch on nothing takes the caret from the field, and the keyboard goes
                    if here.is_none() {
                        self.set_typing(false);
                    }
                    return asked;
                };
                match hit {
                    Hit::Search => {
                        self.set_typing(true);
                        return asked;
                    }
                    Hit::Clear => {
                        self.search.clear();
                        self.scroll.set(0.);
                        self.set_typing(true);
                        return asked;
                    }
                    _ => self.set_typing(false),
                }
                if Self::studio() && *s.view != View::Generate && !matches!(hit, Hit::Row(_) | Hit::Back | Hit::Close | Hit::Mini | Hit::MiniKey | Hit::Play | Hit::Prev | Hit::Next | Hit::PlayerHeart) {
                    asked.extend(self.s_action(hit, s));
                    return asked;
                }
                asked.push(match hit {
                    Hit::Search | Hit::Clear | Hit::Place(_) => return asked,
                    Hit::PlayAll => Action::PlayRow(0),
                    Hit::MacStatus => Action::RefreshLibrary,
                    Hit::SaveAll | Hit::FavSaveAll => Action::SyncFavorites,
                    Hit::Item(n) => {
                        let shelf = self.shelf(s);
                        match shelf.items.get(n) {
                            Some((Item::Favorites, ..)) => Action::OpenFavorites,
                            Some((Item::Genre(g), ..)) => Action::OpenGenre(shelf.genres[*g].to_owned()),
                            Some((Item::Tape(t), ..)) => Action::OpenTape(shelf.tapes[*t].genre.to_owned(), shelf.tapes[*t].name.clone()),
                            None => return asked,
                        }
                    }
                    Hit::Row(n) => Action::PlayRow(n),
                    Hit::RowHeart(n) => match s.filtered.get(n).and_then(|&i| s.tracks.get(i)) {
                        Some(t) => Action::ToggleFavorite(t.id.clone()),
                        None => return asked,
                    },
                    Hit::PlayerHeart => Action::ToggleCurrentFavorite,
                    Hit::Back => {
                        if *s.view == View::Generate && s.gen_picker.is_some() {
                            Action::GenClosePicker
                        } else {
                            Action::Back
                        }
                    }
                    Hit::Close => Action::ClosePlayer,
                    Hit::Mini => Action::OpenPlayer,
                    Hit::MiniKey | Hit::Play => Action::Toggle,
                    Hit::Prev => Action::Step(-1),
                    Hit::Next => Action::Step(1),
                    // the search found nothing: the agent makes it (os.offer)
                    Hit::Offer => {
                        // handing words to the agent (os/shell.js `.os-offer`)
                        fp::feel::haptic("press");
                        Action::Ask(format!("Make me a mixtape: {}", self.search.trim()))
                    }
                    Hit::Generate => Action::OpenGenerate(match s.view {
                        View::Playlist(PlaylistKind::Genre(g)) => Some(g.clone()),
                        View::Playlist(PlaylistKind::Tape(g, _)) => Some(g.clone()),
                        _ => None,
                    }),
                    Hit::GenMode(m) => Action::GenMode(m),
                    Hit::GenStation => Action::GenOpenStationPicker,
                    Hit::GenLength => Action::GenOpenLengthPicker,
                    Hit::GenCountDec => Action::GenCount(s.gen_count.saturating_sub(1).max(1)),
                    Hit::GenCountInc => Action::GenCount((s.gen_count + 1).min(100)),
                    Hit::GenPreset(i) => Action::GenCount(GEN_PRESETS[i.min(GEN_PRESETS.len() - 1)]),
                    Hit::GenSubmit => Action::GenStart,
                    Hit::GenStop => Action::GenStop,
                    Hit::GenPickerRow(i) => match s.gen_picker {
                        Some(Picker::Station) => Action::GenSelectStation(i),
                        Some(Picker::Length) => Action::GenSelectLength(i),
                        None => return asked,
                    },
                });
            }
            _ => {}
        }
        asked
    }

    // ------------------------------------------------------------ drawing

    /// The grille: one hole a cell, its size how much sound there is in that part of the
    /// pattern. Nothing in it jumps: the sound is eased before it is drawn, a hole reads
    /// between two bands, and every hole follows its target quickly up and slowly down.
    #[allow(clippy::too_many_arguments)]
    fn grille(&mut self, cv: &mut Canvas, t: &Track, s: &Scene, x: f32, y: f32, side: f32, n: usize, color: u32) {
        let i = self.patterns.iter().position(|p| p.track == t.id && p.n == n);
        let fresh = i.is_none();
        let i = i.unwrap_or_else(|| {
            if self.patterns.len() >= 60 {
                self.patterns.remove(0);
            }
            self.patterns.push(Pattern { track: t.id.clone(), n, amp: vec![0.; n * n], at: Instant::now(), bands: [0.; 8], level: 0., live: 0. });
            self.patterns.len() - 1
        });
        let state = &mut self.patterns[i];
        // (eased by the frames' own instants on the panel's grid: diag-perf M1)
        let now = violet::frame::time();
        let dt = if fresh { 0.016 } else { now.saturating_duration_since(state.at).as_secs_f32().min(0.05) };
        state.at = now;
        let on = s.playing && s.current.is_some_and(|c| c.id == t.id);
        for i in 0..8 {
            // a band at full strength is rare, not the rule
            // (the player gives sixteen bands where the reference's analyser gives eight: the
            // louder of each two. They are on the player's own scale: see spectrum() in player.rs.)
            let target = if on { s.bands[2 * i].max(s.bands[2 * i + 1]).clamp(0., 1.).powf(1.7) } else { 0. };
            state.bands[i] = ease(state.bands[i], target, 22., 5., dt);
        }
        state.level = ease(state.level, if on { (s.level * 1.5).min(1.) } else { 0. }, 24., 4.5, dt);
        state.live = ease(state.live, if on { 1. } else { 0. }, 6., 3., dt);
        let (bands, level, live) = (state.bands, state.level, state.live);
        let band = |f: f32| {
            let x = (f * 8. - 0.5).clamp(0., 7.);
            let i = x as usize;
            bands[i] + (bands[(i + 1).min(7)] - bands[i]) * (x - i as f32)
        };
        let (seed, tempo) = pattern_of(t);
        let beat = if on { s.pos_ms as f32 / 1000. * tempo } else { 0. };
        let pitch = side / n as f32;
        // (square holes when the dots are square, or when the icons are not dots: `dotSquare()`)
        let settings = &fp::look().settings;
        let square = matches!(settings.get("dots"), "square" | "pixel") || !settings.is("iconTheme", "dots");
        for row in 0..n {
            for col in 0..n {
                let Some((play, rest)) = hole(seed, n, col, row, beat, level, &band) else { continue };
                let target = rest + (play - rest) * live;
                let cell = &mut state.amp[row * n + col];
                *cell = if fresh { target } else { ease(*cell, target, 20., 8., dt) };
                let r = pitch * (0.07 + 0.4 * *cell);
                let (cx, cy) = (x + (col as f32 + 0.5) * pitch, y + (row as f32 + 0.5) * pitch);
                if square {
                    // where it falls, not snapped to the pixels: a hole smaller than a pixel is
                    // a lighter pixel, as the reference's canvas draws it
                    square_at(cv, (cx - r) * fp::SCALE, (cy - r) * fp::SCALE, 2. * r * fp::SCALE, r * 0.3 * fp::SCALE, color)
                } else {
                    cv.circle(cx * fp::SCALE, cy * fp::SCALE, r * fp::SCALE, color)
                }
            }
        }
    }

    pub fn draw(&mut self, cv: &mut Canvas, s: &Scene) {
        if self.pressed.is_none() {
            // no finger on a key: every key still down comes back from where it is
            self.presses.let_go();
        }
        self.paint(cv, s);
    }

    /// The screen in view as it stands (its keys as their springs have them).
    fn paint(&mut self, cv: &mut Canvas, s: &Scene) {
        if Self::studio() && *s.view != View::Generate {
            return self.s_paint(cv, s);
        }
        parts::ground(cv);
        match s.view {
            View::Stations | View::Playlist(PlaylistKind::Genre(_)) => self.draw_shelf(cv, s),
            View::Playlist(_) => self.draw_tape(cv, s),
            View::NowPlaying => self.draw_player(cv, s),
            View::Generate => self.draw_generate(cv, s),
        }
        if (self.typing || self.keys.moving()) && *s.view == View::Stations {
            self.keys.draw(cv, self.k.fonts())
        } else {
            fp::home_indicator(cv)
        }
    }

    /// Understated Faceplate Mac Locomo status pill (lamp, link/progress text, refresh icon).
    fn draw_mac_pill(&self, cv: &mut Canvas, s: &Scene, y: f32, max_w: f32) {
        let (f, bx) = (&self.k.f, fp::b());
        let ((x, y, w, h), shown, lamp) = mac_pill_frame(f, s, y, max_w);
        let held = self.pressed == Some(Hit::MacStatus);
        let travel = self.travel(Hit::MacStatus);
        fp::plate(
            cv,
            fp::bounds(x + travel, y + travel, w - 2.0 * travel, h - 2.0 * travel),
            if held { bx.key_pressed } else { bx.key },
        );
        let lx = x + space::S12 + size::LAMP_MD / 2.0;
        parts::lamp(cv, lx, y + h / 2.0, size::LAMP_MD, lamp);
        let style = fp::t().caption;
        let tx = x + space::S12 + size::LAMP_MD + space::S8;
        f.label(cv, style, &shown, tx, y + (h - style.line) / 2.0, bx.ink_1);
        let icon_side = 13.0;
        fp::icon(
            cv,
            "refresh",
            x + w - space::S12 - icon_side,
            y + (h - icon_side) / 2.0,
            icon_side,
            bx.ink_2,
        );
    }

    /// The first screen (Favorites + genres, or what a search finds) and a genre's screen (its mixtapes).
    fn draw_shelf(&mut self, cv: &mut Canvas, s: &Scene) {
        let genre = genre_page(s.view);
        match genre {
            Some(g) => {
                parts::back_moving(cv, self.pressed == Some(Hit::Back), self.travel(Hit::Back));
                parts::title(cv, &self.k.f, g, true);
            }
            None => {
                parts::title(cv, &self.k.f, "Music", false);
                let pill_y = parts::title_top(false) + (fp::t().readout_md.line - size::CONTROL_SM) / 2.0;
                self.draw_mac_pill(cv, s, pill_y, 204.0);
                parts::search(cv, &self.k.f, layout::MARGIN, Self::search_top(), FULL, "Search music", &self.search, self.typing);
            }
        }
        let (_, mini, (top, bottom)) = self.list_frame(s);
        let clip = cv.clip();
        cv.set_clip(clip.intersect(fp::bounds(layout::MARGIN, top, FULL, bottom - top)));
        let shelf = self.shelf(s);
        let words = self.search.trim().to_string();
        let nothing = shelf.items.is_empty();
        // the list stands at its offset on whole device pixels, its words moved with it
        // (diag-look: they stepped a logical pixel at a time against their tiles)
        let off = fp::snap(self.scroll.offset());
        let shift = cv.shift_by(-fp::px(off));
        if self.offer.track((genre.is_none() && nothing && !words.is_empty()).then_some(words.as_str())) {
            // a search that found nothing offers to make it: the bar that hands it to the agent
            parts::offer(cv, &self.k.f, layout::MARGIN, top - off, FULL, "Generate", &words, self.offer.frame(), false, self.pressed == Some(Hit::Offer));
        } else if genre.is_some() && nothing {
            // a genre with no tape: one line, on the ground (fp-empty, round 17)
            let style = fp::t().readout_sm;
            self.k.f.label(cv, style, "No tapes", layout::MARGIN + layout::PAD, top - off, fp::g().ink_1);
        }
        for (n, &(item, x, y, w, h)) in shelf.items.iter().enumerate() {
            let y = top + y - off;
            if y + h < top || y > bottom {
                continue;
            }
            let held = self.pressed == Some(Hit::Item(n));
            match item {
                Item::Favorites => self.favorites_tile(cv, s, x, y, w, h, held),
                Item::Genre(g) => self.genre_tile(cv, s, shelf.genres[g], g, x, y, w, h, held),
                // searching, a tape's fine line begins with its genre
                Item::Tape(t) => self.tape_tile(cv, s, &shelf.tapes[t], x, y, w, h, held, genre.is_none()),
            }
        }
        cv.set_shift_y(shift);
        cv.set_clip(clip);
        parts::round_window(cv, layout::MARGIN, top, FULL, bottom - top);
        if let Some(y) = mini {
            self.mini(cv, s, y)
        }
        let held = self.pressed == Some(Hit::Generate);
        let (key_top, key_h, size) = self.key_box(s);
        let word = if genre.is_some() { "Generate a tape" } else { "Generate" };
        // the accent key: lit from its corner and grained (round 25, `parts::key_plate`)
        kit::key_toned_moving(cv, &self.k.f, layout::MARGIN, key_top, FULL, key_h, size, word, Some("plus"), Tone::Accent, held, self.travel(Hit::Generate));
    }

    /// Full-width featured Favorites category tile at the top of the Genres screen,
    /// matching the Faceplate genre bento tiles with wonderdawg's dot-matrix heart-headphones
    /// illustration on the right, title + offline count on the left, and Save All when uncached.
    #[allow(clippy::too_many_arguments)]
    fn favorites_tile(&self, cv: &mut Canvas, s: &Scene, x: f32, y: f32, w: f32, h: f32, held: bool) {
        let (f, bx) = (&self.k.f, fp::b());
        let favs = tapes::favorites(s.tracks, s.local_ids);
        let travel = if held { press::TRAVEL } else { 0.0 };
        fp::plate(
            cv,
            fp::bounds(x + travel, y + travel, w - 2.0 * travel, h - 2.0 * travel),
            if held { bx.key_pressed } else { bx.key },
        );
        let ink = if held { bx.ink_1 } else { bx.ink_2 };

        // Right-side wonderdawg heart-headphones dot-matrix widget (matches genre marks style)
        let art_side = (h - 2.0 * layout::PAD).clamp(84.0, 112.0);
        let art_x = x + w - layout::PAD_LG - art_side;
        let art_y = y + (h - art_side) / 2.0;
        crate::marks::draw_favorites(cv, art_x, art_y, art_side, ink);

        // Live playing lamp at top right when a favorite track is active
        let here = s.current.is_some_and(|c| c.favorite);
        if here {
            let lamp = if s.playing { bx.accent } else { bx.active };
            parts::lamp(
                cv,
                x + w - layout::PAD_LG - size::LAMP_MD / 2.0,
                y + layout::PAD_LG + layout::SEAM + size::LAMP_MD / 2.0,
                size::LAMP_MD,
                lamp,
            );
        }

        // Top-left category heading ("Favorites") + offline track count
        let text_left = x + layout::PAD_LG;
        let room = (art_x - space::S12 - text_left).max(40.0);
        let heading = fp::t().heading;
        let fine = fp::t().fine;
        f.label(cv, heading, &f.fit(heading, "Favorites", room), text_left, y + layout::PAD_LG, ink);
        let summary = if favs.is_empty() {
            "No favorites yet".to_string()
        } else {
            let noun = if favs.total() == 1 { "track" } else { "tracks" };
            if favs.all_cached() {
                format!("{} {noun} · all offline", favs.total())
            } else {
                format!("{} {noun} · {} offline", favs.total(), favs.cached_count)
            }
        };
        f.label(cv, fine, &f.fit(fine, &summary, room), text_left, y + layout::PAD_LG + heading.line + space::S4, bx.ink_3);

        // Bottom-left Save All key when uncached favorites exist and Mac is connected
        let show_save = s.link.is_connected() && favs.uncached_count() > 0;
        if show_save {
            let btn_w = fav_save_all_width(f).min(room);
            let btn_h = size::CONTROL_SM;
            let by_btn = y + h - layout::PAD_LG - btn_h;
            let save_held = self.pressed == Some(Hit::SaveAll);
            kit::key_toned_moving(
                cv,
                f,
                text_left,
                by_btn,
                btn_w,
                btn_h,
                Size::Sm,
                "Save All",
                Some("download"),
                Tone::Strong,
                save_held,
                self.travel(Hit::SaveAll),
            );
        }
    }

    /// A genre: Home's own square half tile (`fp-app span="2" rows="2" wrap`). Its name at
    /// the top left (heading, two lines if it needs them), its mark at the bottom left (85),
    /// a lamp at the top right when what plays is in it. Nothing else: no count.
    #[allow(clippy::too_many_arguments)]
    fn genre_tile(&self, cv: &mut Canvas, s: &Scene, name: &str, index: usize, x: f32, y: f32, w: f32, h: f32, held: bool) {
        let (f, bx) = (&self.k.f, fp::b());
        // pressed, it takes the pressed tone, travels and its print darkens (as on Home)
        let travel = if held { press::TRAVEL } else { 0. };
        fp::plate(cv, fp::bounds(x + travel, y + travel, w - 2. * travel, h - 2. * travel), if held { bx.key_pressed } else { bx.key });
        let ink = if held { bx.ink_1 } else { bx.ink_2 };
        let here = s.current.is_some_and(|c| tapes::genre_of(c) == name);
        if here {
            // `now` while it plays, `on` while it waits
            let lamp = if s.playing { bx.accent } else { bx.active };
            parts::lamp(cv, x + w - layout::PAD_LG - size::LAMP_MD / 2., y + layout::PAD_LG + layout::SEAM + size::LAMP_MD / 2., size::LAMP_MD, lamp);
        }
        let style = fp::t().heading;
        let room = w - 2. * layout::PAD_LG - if here { size::LAMP_MD + space::S8 } else { 0. };
        let lines = balanced(f, style, name, room);
        for (i, line) in lines.iter().take(2).enumerate() {
            // a third line is not drawn: the second ends in an ellipsis (`line-clamp: 2`)
            let line = if i == 1 && lines.len() > 2 { f.fit(style, &lines[1..].join(" "), room) } else { f.fit(style, line, room) };
            f.label(cv, style, &line, x + layout::PAD_LG, y + layout::PAD_LG + i as f32 * style.line, ink);
        }
        // round 27: wonderdawg's drawing in dots of ten sizes, a module and 4 across (85: pitch 1.77)
        let side = kit::module() + space::S4;
        crate::marks::draw(cv, index, x + layout::PAD_LG, y + h - layout::PAD_LG - side, side, ink);
    }

    /// A mixtape: a tile like the ones on Home. Its name at the top, the picture its music
    /// makes at the bottom, how many tracks and how long at the bottom right; found by a
    /// search, that line begins with its genre.
    #[allow(clippy::too_many_arguments)]
    fn tape_tile(&mut self, cv: &mut Canvas, s: &Scene, tape: &Tape, x: f32, y: f32, w: f32, h: f32, held: bool, with_genre: bool) {
        let bx = fp::b();
        let ink = if held { bx.ink_1 } else { bx.ink_2 };
        fp::tile(cv, fp::bounds(x, y, w, h), if held { bx.key_pressed } else { bx.key });
        let (left, right) = (x + layout::PAD_LG, x + w - layout::PAD_LG);
        let title = fp::t().title;
        let here = s.current.filter(|c| tape.holds(c));
        let name_room = right - left - if here.is_some() { size::LAMP_MD + space::S8 } else { 0. };
        self.k.f.label(cv, title, &self.k.f.fit(title, &tape.name, name_room), left, y + layout::PAD_LG, ink);
        if here.is_some() {
            let lamp = if s.playing { bx.accent } else { bx.lamp_off };
            parts::lamp(cv, right - size::LAMP_MD / 2., y + layout::PAD_LG + space::S4 + size::LAMP_MD / 2., size::LAMP_MD, lamp);
        }
        // the tape that is playing shows what plays, live; the others the picture of their first track
        let shown = here.filter(|_| s.playing).unwrap_or(tape.tracks[0]);
        self.grille(cv, shown, s, left, y + h - layout::PAD_LG - size::CONTROL_LG, size::CONTROL_LG, HOLES_TILE, ink);
        let fine = fp::t().fine;
        let summary = format!("{} tracks · {}", tape.tracks.len(), time(tape.length_ms()));
        let summary = if with_genre { format!("{} · {summary}", tape.genre) } else { summary };
        let room = right - left - size::CONTROL_LG - space::S12;
        self.k.f.label_end(cv, fine, &self.k.f.fit(fine, &summary, room), right, y + h - layout::PAD_LG - fine.line, bx.ink_2);
    }

    fn draw_tape(&mut self, cv: &mut Canvas, s: &Scene) {
        let View::Playlist(kind) = s.view else { return };
        let is_favorites = matches!(kind, PlaylistKind::Favorites);
        parts::back_moving(cv, self.pressed == Some(Hit::Back), self.travel(Hit::Back));
        parts::title(cv, &self.k.f, kind.title(), true);
        if is_favorites {
            let favs = tapes::favorites(s.tracks, s.local_ids);
            if !favs.is_empty() {
                let cap = fp::t().caption;
                let summary = if favs.all_cached() {
                    format!("{} · all offline", favs.total())
                } else {
                    format!("{}/{} offline", favs.cached_count, favs.total())
                };
                self.k.f.label_end(
                    cv,
                    cap,
                    &summary,
                    layout::MARGIN + FULL,
                    parts::BACK.1 + (size::CONTROL_SM - cap.line) / 2.0,
                    fp::g().ink_2,
                );
            }
        }
        let (key, mini, (top, bottom)) = self.list_frame(s);
        let clip = cv.clip();
        let window = clip.intersect(fp::bounds(layout::MARGIN, top, FULL, bottom - top));
        cv.set_clip(window);
        let (bx, h) = (fp::b(), row_height());
        let max_off = self.most_scroll(s);
        if self.down.is_none() && !self.scroll.moving() && self.scroll.offset() > max_off {
            self.scroll.set(max_off);
        }
        // the list stands at its offset on whole device pixels, its words moved with it
        let off = fp::snap(self.scroll.offset());
        let shift = cv.shift_by(-fp::px(off));
        if s.filtered.is_empty() {
            cv.set_shift_y(shift);
            let style = fp::t().readout_sm;
            let cap = fp::t().caption;
            let empty_title = if is_favorites { "No favorites yet" } else { "No tracks" };
            let empty_sub = if is_favorites { "Tap the heart on any track to keep it here." } else { "" };
            self.k.f.label(cv, style, empty_title, layout::MARGIN + layout::PAD, top, fp::g().ink_1);
            if !empty_sub.is_empty() {
                self.k.f.label(cv, cap, empty_sub, layout::MARGIN + layout::PAD, top + style.line + space::S8, fp::g().ink_2);
            }
            cv.set_clip(clip);
            parts::round_window(cv, layout::MARGIN, top, FULL, bottom - top);
            if let Some(y) = mini {
                self.mini(cv, s, y)
            }
            if fav_footer_save_all(s) {
                kit::key_toned_moving(
                    cv,
                    &self.k.f,
                    layout::MARGIN,
                    key,
                    FULL,
                    Size::Lg.height(),
                    Size::Lg,
                    "Save all offline",
                    Some("download"),
                    Tone::Strong,
                    self.pressed == Some(Hit::FavSaveAll),
                    self.travel(Hit::FavSaveAll),
                );
            } else {
                kit::key_toned_moving(
                    cv,
                    &self.k.f,
                    layout::MARGIN,
                    key,
                    FULL,
                    Size::Lg.height(),
                    Size::Lg,
                    "Generate a track",
                    Some("plus"),
                    Tone::Accent,
                    self.pressed == Some(Hit::Generate),
                    self.travel(Hit::Generate),
                );
            }
            return;
        }
        let heart_side = size::CONTROL_SM;
        let heart_x = layout::MARGIN + FULL - space::S8 - heart_side;
        for (row, &i) in s.filtered.iter().enumerate() {
            let y = top + row as f32 * (h + layout::SEAM) - off;
            if y + h < top || y > bottom {
                continue;
            }
            let t = &s.tracks[i];
            fp::plate(cv, fp::bounds(layout::MARGIN, y, FULL, h), if self.pressed == Some(Hit::Row(row)) { bx.key_pressed } else { bx.key });
            // the track's own picture; the one that plays is drawn in the first ink, and lives
            let now = s.current.is_some_and(|c| c.id == t.id);
            let cached = library::is_cached(&t.id, s.local_ids);
            let downloading = s.downloading_id == Some(t.id.as_str());
            let picture = space::S40;
            let left = layout::MARGIN + layout::PAD;
            self.grille(cv, t, s, left, y + (h - picture) / 2., picture, HOLES_ROW, if now { bx.ink_1 } else { bx.ink_2 });
            let (name, sub_style, data) = (tight(fp::t().label, 1.2), micro(), fp::t().data);
            let length = time(t.duration_ms);
            let dur_right = heart_x - space::S8;
            let text_left = left + picture + space::S12;
            let room = (dur_right - self.k.f.width(data, &length) - space::S12 - text_left).max(24.0);
            let sub_info: Option<(String, u32, bool)> = if downloading {
                Some(("Downloading…".into(), bx.accent, false))
            } else if is_favorites {
                let status = if cached { "Offline" } else { "On Mac" };
                let station = tapes::genre_of(t);
                let txt = if station.is_empty() { status.into() } else { format!("{station} · {status}") };
                Some((txt, if cached { bx.ink_2 } else { bx.ink_3 }, cached))
            } else if !cached {
                Some(("On Mac".into(), bx.ink_3, false))
            } else {
                None
            };
            if let Some((sub, sub_ink, dot_offline)) = sub_info {
                let top_line = y + (h - name.line - sub_style.line) / 2.0;
                self.k.f.label(cv, name, &self.k.f.fit(name, &t.title, room), text_left, top_line, bx.ink_1);
                let mut sub_x = text_left;
                let mut sub_room = room;
                if dot_offline {
                    let dot = size::LAMP_SM;
                    parts::lamp(cv, sub_x + dot / 2.0, top_line + name.line + sub_style.line / 2.0, dot, bx.active);
                    sub_x += dot + space::S4;
                    sub_room = (sub_room - dot - space::S4).max(16.0);
                }
                self.k.f.label(cv, sub_style, &self.k.f.fit(sub_style, &sub, sub_room), sub_x, top_line + name.line, sub_ink);
            } else {
                self.k.f.label(cv, name, &self.k.f.fit(name, &t.title, room), text_left, y + (h - name.line) / 2.0, bx.ink_1);
            }
            self.k.f.label_end(cv, data, &length, dur_right, y + (h - data.line) / 2.0, bx.ink_2);
            // Tactile heart toggle key at the right end of each row
            let heart_y = y + (h - heart_side) / 2.0;
            let heart_hit = Hit::RowHeart(row);
            let heart_held = self.pressed == Some(heart_hit);
            let travel = self.travel(heart_hit);
            if t.favorite {
                fp::plate(
                    cv,
                    fp::bounds(heart_x + travel, heart_y + travel, heart_side - 2.0 * travel, heart_side - 2.0 * travel),
                    if heart_held { bx.accent_pressed } else { bx.accent_soft },
                );
                let icon_side = size::ICON_XS * (heart_side - 2.0 * travel) / heart_side;
                fp::icon(
                    cv,
                    "heart",
                    heart_x + (heart_side - icon_side) / 2.0,
                    heart_y + (heart_side - icon_side) / 2.0,
                    icon_side,
                    if heart_held { bx.on_accent } else { bx.accent },
                );
            } else {
                if heart_held || travel > 0.01 {
                    fp::plate(
                        cv,
                        fp::bounds(heart_x + travel, heart_y + travel, heart_side - 2.0 * travel, heart_side - 2.0 * travel),
                        bx.key_well,
                    );
                }
                let icon_side = size::ICON_XS * (heart_side - 2.0 * travel) / heart_side;
                fp::icon(
                    cv,
                    "heart",
                    heart_x + (heart_side - icon_side) / 2.0,
                    heart_y + (heart_side - icon_side) / 2.0,
                    icon_side,
                    if heart_held { bx.ink_1 } else { bx.ink_3 },
                );
            }
        }
        cv.set_shift_y(shift);
        cv.set_clip(clip);
        parts::round_window(cv, layout::MARGIN, top, FULL, bottom - top);
        if let Some(y) = mini {
            self.mini(cv, s, y)
        }
        if fav_footer_save_all(s) {
            kit::key_toned_moving(
                cv,
                &self.k.f,
                layout::MARGIN,
                key,
                FULL,
                Size::Lg.height(),
                Size::Lg,
                "Save all offline",
                Some("download"),
                Tone::Strong,
                self.pressed == Some(Hit::FavSaveAll),
                self.travel(Hit::FavSaveAll),
            );
        } else {
            kit::key_toned_moving(
                cv,
                &self.k.f,
                layout::MARGIN,
                key,
                FULL,
                Size::Lg.height(),
                Size::Lg,
                "Generate a track",
                Some("plus"),
                Tone::Accent,
                self.pressed == Some(Hit::Generate),
                self.travel(Hit::Generate),
            );
        }
    }

    /// The mini player: what is playing, and one key.
    fn mini(&self, cv: &mut Canvas, s: &Scene, y: f32) {
        let Some(t) = s.current else { return };
        let (f, bx, h) = (&self.k.f, fp::b(), row_height());
        fp::plate(cv, fp::bounds(layout::MARGIN, y, FULL, h), bx.key);
        let left = layout::MARGIN + layout::PAD;
        let frame = if s.playing { fp::film_frame("music", self.began.elapsed().as_secs_f64() * 1000., true) } else { 0 };
        fp::picture(cv, "music", frame, left, y + (h - size::ICON_LG) / 2., size::ICON_LG, (Hold::Grid, Hold::Grid), bx.ink_1, None);
        let side = size::CONTROL_MD;
        let key = layout::MARGIN + FULL - space::S8 - side;
        let (name, tape) = (tight(fp::t().label, 1.2), micro());
        let (text_left, top) = (left + size::ICON_LG + space::S12, y + (h - name.line - tape.line) / 2.);
        let room = key - space::S12 - text_left;
        f.label(cv, name, &f.fit(name, &t.title, room), text_left, top, bx.ink_1);
        f.label(cv, tape, &f.fit(tape, &tapes::tape_of(t), room), text_left, top + name.line, bx.ink_2);
        // a key set into a key: the well, and the recess while it is held
        let held = self.pressed == Some(Hit::MiniKey);
        kit::key_in_moving(cv, f, key, y + (h - side) / 2., side, side, Size::Md, "", Some(if s.playing { "pause" } else { "play" }), Some(if held { bx.recess } else { bx.key_well }), bx.ink_1, self.travel(Hit::MiniKey));
    }

    /// The loudspeaker, carried by the finger or standing still: where it is and how clear.
    fn face(&mut self, cv: &mut Canvas, s: &Scene, t: &Track) {
        let p = player();
        let (x, y, side) = p.grille;
        let carried = self.swing.value;
        let ink = violet::mix(fp::g().chassis, fp::g().ink_1, 1. - (carried.abs() / (W - space::S40)).min(1.) * 0.7);
        self.grille(cv, t, s, x + carried, y, side, HOLES, ink);
    }

    /// The label plate: the track's number in dots, its name over its tape, the time over its length.
    fn plate(&self, cv: &mut Canvas, s: &Scene, t: &Track) {
        let (f, bx, p, h) = (&self.k.f, fp::b(), player(), fp::look().control_lg);
        fp::tile(cv, fp::bounds(layout::MARGIN, p.plate, FULL, h), bx.key);
        // its place on its tape
        let (genre, on) = (tapes::genre_of(t), tapes::tape_of(t));
        let number = s.tracks.iter().filter(|r| tapes::genre_of(r) == genre && tapes::tape_of(r) == on).position(|r| r.id == t.id).unwrap_or(0) + 1;
        let (number, left, right) = (format!("{number:02}"), layout::MARGIN + layout::PAD_LG, layout::MARGIN + FULL - layout::PAD_LG);
        fp::numerals(cv, &number, left, p.plate + (h - size::ICON_LG) / 2., size::ICON_LG, bx.ink_1);
        let (name, tape, data, fine) = (tight(fp::t().heading, 1.15), micro(), fp::t().data, fp::t().fine);
        let (at, length) = (time(s.pos_ms), time(t.duration_ms));
        let times = p.plate + (h - data.line - space::S2 - fine.line) / 2.;
        f.label_end(cv, data, &at, right, times, bx.ink_2);
        f.label_end(cv, fine, &length, right, times + data.line + space::S2, bx.ink_2);
        let text_left = left + fp::numerals_width(&number, size::ICON_LG) + space::S16;
        let room = right - f.width(data, &at).max(f.width(fine, &length)) - space::S16 - text_left;
        let top = p.plate + (h - name.line - tape.line) / 2.;
        f.label(cv, name, &f.fit(name, &t.title, room), text_left, top, bx.ink_1);
        f.label(cv, tape, &f.fit(tape, &on, room), text_left, top + name.line, bx.ink_2);
    }

    /// The tape scale (`drawScale`): seconds as ticks sliding behind a fixed line. The line is now.
    fn scale(&self, cv: &mut Canvas, s: &Scene, t: &Track) {
        let (bx, p, h) = (fp::b(), player(), size::CONTROL_MD);
        let frame = fp::bounds(layout::MARGIN, p.scale, FULL, h);
        fp::tile(cv, frame, bx.key);
        let clip = cv.clip();
        cv.set_clip(clip.intersect(frame));
        let (now, length) = (s.pos_ms as f32 / 1000., t.duration_ms as f32 / 1000.);
        let cx = (FULL / 2.).round();
        let to_come = kit::over(bx.key, bx.line_strong);
        let fine = Style { tracking_em: 0., ..fp::t().fine };
        let mut second = (now - cx / PIXELS_A_SECOND).floor().max(0.) as u32;
        while second as f32 <= length.min(now + cx / PIXELS_A_SECOND + 1.) {
            // on a whole device pixel: the scale slides the same each frame (perf-9)
            let x = layout::MARGIN + fp::snap(cx + (second as f32 - now) * PIXELS_A_SECOND);
            let (long, mid) = (second % 15 == 0, second % 5 == 0);
            let tick = if long { space::S12 + space::S2 } else if mid { space::S8 + size::STROKE_HAIR } else { space::S4 + size::STROKE_HAIR };
            cv.fill(fp::bounds(x, p.scale + space::S8, size::STROKE_HAIR, tick), if second as f32 <= now { bx.ink_1 } else { to_come });
            if long {
                let label = time(second as u64 * 1000);
                let w = self.k.f.width(fine, &label);
                self.k.f.label(cv, fine, &label, x - w / 2., p.scale + h - space::S8 - self.k.baseline(fine), bx.ink_2);
            }
            second += 1;
        }
        cv.fill(fp::bounds(layout::MARGIN + cx - size::STROKE_MARK / 2., p.scale, size::STROKE_MARK, h), bx.accent);
        cv.set_clip(clip);
    }

    fn draw_player(&mut self, cv: &mut Canvas, s: &Scene) {
        let p = player();
        let top_y = parts::TOP + (size::CONTROL_MD - size::CONTROL_SM) / 2.;
        parts::square_key_moving(cv, layout::MARGIN, top_y, "chevron-down", self.pressed == Some(Hit::Close), self.travel(Hit::Close));
        if let Some(t) = s.current {
            if s.downloading_id == Some(t.id.as_str()) {
                let cap = fp::t().caption;
                self.k.f.label_mid(
                    cv,
                    cap,
                    "Downloading…",
                    layout::MARGIN + size::CONTROL_SM + space::S8,
                    layout::MARGIN + FULL - size::CONTROL_SM - space::S8,
                    top_y + (size::CONTROL_SM - cap.line) / 2.0,
                    fp::b().accent,
                );
            }
            let hx = layout::MARGIN + FULL - size::CONTROL_SM;
            let held = self.pressed == Some(Hit::PlayerHeart);
            let travel = self.travel(Hit::PlayerHeart);
            if t.favorite {
                let bx = fp::b();
                let side = size::CONTROL_SM;
                fp::plate(
                    cv,
                    fp::bounds(hx + travel, top_y + travel, side - 2.0 * travel, side - 2.0 * travel),
                    if held { bx.accent_pressed } else { bx.accent },
                );
                let icon_side = size::ICON_XS * (side - 2.0 * travel) / side;
                fp::icon(
                    cv,
                    "heart",
                    hx + (side - icon_side) / 2.0,
                    top_y + (side - icon_side) / 2.0,
                    icon_side,
                    bx.on_accent,
                );
            } else {
                parts::square_key_moving(cv, hx, top_y, "heart", held, travel);
            }
            self.face(cv, s, t);
            self.plate(cv, s, t);
            self.scale(cv, s, t);
        }
        let f = &self.k.f;
        let ((x1, w1), (x2, w2), (x3, w3)) = (kit::columns(0, 1), kit::columns(1, 2), kit::columns(3, 1));
        let h = Size::Key.height();
        let key = |cv: &mut Canvas, x: f32, w: f32, glyph: &str, tone: Tone, hit: Hit| {
            kit::key_toned_moving(cv, f, x, p.keys, w, h, Size::Key, "", Some(glyph), tone, self.pressed == Some(hit), self.travel(hit))
        };
        key(cv, x1, w1, "prev", Tone::Key, Hit::Prev);
        key(cv, x2, w2, if s.playing { "pause" } else { "play" }, Tone::Strong, Hit::Play);
        key(cv, x3, w3, "next", Tone::Key, Hit::Next);
        let share = s.volume.min(15) as f32 / 15.;
        kit::bar(cv, f, layout::MARGIN, p.bar, FULL, share, &format!("{}", (share * 100.).round()), "%", "volume", &self.k);
    }

    /// Native Faceplate Round 5 Generate view: pick Single / Batch / Overnight, choose Station
    /// and Length via native Faceplate pickers, adjust count with tactile keys, see live Mac
    /// status, and start or stop generation directly on the Mac.
    fn draw_generate(&mut self, cv: &mut Canvas, s: &Scene) {
        parts::back_moving(cv, self.pressed == Some(Hit::Back), self.travel(Hit::Back));
        if let Some(picker) = s.gen_picker {
            let heading = match picker {
                Picker::Station => "Station",
                Picker::Length => "Length",
            };
            parts::title(cv, &self.k.f, heading, true);
            let (_, _, (top, bottom)) = self.list_frame(s);
            let rows: Vec<parts::Row> = match picker {
                Picker::Station => STATIONS
                    .iter()
                    .enumerate()
                    .map(|(i, &name)| parts::Row::new(name).trail(parts::Trail::Check(i == s.gen_station)))
                    .collect(),
                Picker::Length => ui::LENGTHS
                    .iter()
                    .enumerate()
                    .map(|(i, &len)| parts::Row::new(ui::length_label(len)).trail(parts::Trail::Check(i == s.gen_length)))
                    .collect(),
            };
            let pressed_row = match self.pressed {
                Some(Hit::GenPickerRow(i)) => Some(i),
                _ => None,
            };
            let clip = cv.clip();
            cv.set_clip(clip.intersect(fp::bounds(layout::MARGIN, top, FULL, bottom - top)));
            let off = fp::snap(self.scroll.offset());
            let shift = cv.shift_by(-fp::px(off));
            parts::list(cv, &self.k.f, layout::MARGIN, top - off, FULL, &rows, pressed_row);
            cv.set_shift_y(shift);
            cv.set_clip(clip);
            parts::round_window(cv, layout::MARGIN, top, FULL, bottom - top);
            return;
        }
        self.draw_mac_pill(cv, s, parts::BACK.1, 260.0);
        parts::title(cv, &self.k.f, "Generate", true);
        let (f, bx) = (&self.k.f, fp::b());
        let g = GenLayout::compute(f, s.gen_mode);
        let mode = s.gen_mode.min(2);
        parts::segmented(cv, f, layout::MARGIN, g.seg_y, FULL, &["Single", "Batch", "Overnight"], mode as f32, mode, false);

        if mode != 2 {
            let station_name = STATIONS.get(s.gen_station).copied().unwrap_or(STATIONS[0]);
            let length_name = ui::length_label(ui::LENGTHS.get(s.gen_length).copied().flatten());
            let rows = [
                parts::Row::new("Station").value(station_name).trail(parts::Trail::Chevron),
                parts::Row::new("Length").value(length_name).trail(parts::Trail::Chevron),
            ];
            let pressed_row = match self.pressed {
                Some(Hit::GenStation) => Some(0),
                Some(Hit::GenLength) => Some(1),
                _ => None,
            };
            parts::list(cv, f, layout::MARGIN, g.list_y, FULL, &rows, pressed_row);

            if mode == 1 {
                parts::group_label(cv, f, "Tracks", layout::MARGIN, g.tracks_label_y, FULL);
                let (x0, w0) = kit::columns(0, 1);
                let (x1, w1) = kit::columns(1, 2);
                let (x3, w3) = kit::columns(3, 1);
                kit::key_toned_moving(
                    cv,
                    f,
                    x0,
                    g.stepper_y,
                    w0,
                    size::CONTROL_MD,
                    Size::Md,
                    "",
                    Some("minus"),
                    Tone::Key,
                    self.pressed == Some(Hit::GenCountDec),
                    self.travel(Hit::GenCountDec),
                );
                fp::plate(cv, fp::bounds(x1, g.stepper_y, w1, size::CONTROL_MD), bx.key);
                let count_str = format!("{}", s.gen_count);
                let noun = if s.gen_count == 1 { " track" } else { " tracks" };
                let (num_style, cap_style) = (fp::t().heading, fp::t().caption);
                let total_w = f.width(num_style, &count_str) + f.width(cap_style, noun);
                let left = x1 + (w1 - total_w) / 2.0;
                let num_top = g.stepper_y + (size::CONTROL_MD - num_style.line) / 2.0;
                f.label(cv, num_style, &count_str, left, num_top, bx.ink_1);
                f.label(cv, cap_style, noun, left + f.width(num_style, &count_str), self.k.top_beside(cap_style, num_style, num_top), bx.ink_2);
                kit::key_toned_moving(
                    cv,
                    f,
                    x3,
                    g.stepper_y,
                    w3,
                    size::CONTROL_MD,
                    Size::Md,
                    "",
                    Some("plus"),
                    Tone::Key,
                    self.pressed == Some(Hit::GenCountInc),
                    self.travel(Hit::GenCountInc),
                );
                for (i, &preset) in GEN_PRESETS.iter().enumerate() {
                    let (cx, cw) = kit::columns(i, 1);
                    let hit = Hit::GenPreset(i);
                    let tone = if s.gen_count == preset { Tone::Strong } else { Tone::Key };
                    kit::key_toned_moving(
                        cv,
                        f,
                        cx,
                        g.presets_y,
                        cw,
                        g.presets_h,
                        Size::Sm,
                        &format!("{preset}"),
                        None,
                        tone,
                        self.pressed == Some(hit),
                        self.travel(hit),
                    );
                }
            }
        } else {
            // Overnight info card
            fp::tile(cv, fp::bounds(layout::MARGIN, g.list_y, FULL, 116.0), bx.key);
            let left = layout::MARGIN + layout::PAD_LG;
            let top = g.list_y + layout::PAD_LG;
            fp::icon(cv, "moon", left, top, size::ICON_MD, bx.accent);
            let head_style = fp::t().heading;
            f.label(cv, head_style, "Overnight Radio", left + size::ICON_MD + space::S12, top + (size::ICON_MD - head_style.line) / 2.0, bx.ink_1);
            let cap = fp::t().caption;
            let body = "Mac generates fresh Locomo tracks across stations while you sleep and caches them for morning.";
            let lines = parts::wrap(f, cap, body, FULL - 2.0 * layout::PAD_LG);
            for (i, line) in lines.iter().take(3).enumerate() {
                f.label(cv, cap, line, left, top + size::ICON_MD + space::S12 + i as f32 * cap.line, bx.ink_2);
            }
        }

        // Live Mac status readout card
        let max_status_y = if gen_show_stop(s) { g.stop_y } else { g.submit_y } - layout::SEAM - g.status_h;
        let status_y = g.status_y.min(max_status_y);
        fp::plate(cv, fp::bounds(layout::MARGIN, status_y, FULL, g.status_h), bx.key);
        let (_, lamp) = mac_pill_info(s);
        let lx = layout::MARGIN + layout::PAD_LG + size::LAMP_MD / 2.0;
        parts::lamp(cv, lx, status_y + g.status_h / 2.0, size::LAMP_MD, lamp);
        let status_text = if !s.mac_status.is_empty() {
            s.mac_status.to_string()
        } else if !s.sync_msg.is_empty() {
            s.sync_msg.to_string()
        } else {
            match s.link {
                LinkMode::Lan => "Ready · connected over Wi-Fi LAN".into(),
                LinkMode::Relay => "Ready · connected via Chariot Relay".into(),
                LinkMode::Offline => "Mac offline · connect to generate".into(),
            }
        };
        let tx = layout::MARGIN + layout::PAD_LG + size::LAMP_MD + space::S12;
        let room = layout::MARGIN + FULL - layout::PAD_LG - tx;
        let st_style = fp::t().label;
        f.label(cv, st_style, &f.fit(st_style, &status_text, room), tx, status_y + (g.status_h - st_style.line) / 2.0, bx.ink_2);

        if gen_show_stop(s) {
            let stop_word = if mode == 2 { "Disarm overnight" } else { "Stop generation" };
            kit::key_toned_moving(
                cv,
                f,
                layout::MARGIN,
                g.stop_y,
                FULL,
                g.stop_h,
                Size::Md,
                stop_word,
                Some("stop"),
                Tone::Key,
                self.pressed == Some(Hit::GenStop),
                self.travel(Hit::GenStop),
            );
        }
        let (submit_word, submit_icon) = match mode {
            0 => ("Generate track".to_string(), "plus"),
            1 => (format!("Generate {} {}", s.gen_count, if s.gen_count == 1 { "track" } else { "tracks" }), "plus"),
            _ => ("Arm overnight".to_string(), "moon"),
        };
        kit::key_toned_moving(
            cv,
            f,
            layout::MARGIN,
            g.submit_y,
            FULL,
            g.submit_h,
            Size::Key,
            &submit_word,
            Some(submit_icon),
            Tone::Accent,
            self.pressed == Some(Hit::GenSubmit),
            self.travel(Hit::GenSubmit),
        );
    }

    /// While a track plays, only what moves is drawn again: the grille, the time, the scale.
    pub fn playback_frame(&mut self, cv: &mut Canvas, s: &Scene, screen: &mut violet::Screen) {
        if Self::studio() {
            return self.s_playback_frame(cv, s, screen);
        }
        let Some(t) = s.current else { return };
        let p = player();
        let face = fp::bounds(0., p.face.0, W, p.face.1 - p.face.0);
        let clip = cv.clip();
        cv.set_clip(clip.intersect(face));
        cv.fill(face, fp::g().chassis);
        self.face(cv, s, t);
        cv.set_clip(clip);
        self.plate(cv, s, t);
        self.scale(cv, s, t);
        // one band at the screen's width from the grille to the keys: one copy on the GPU
        // (perf-9: the second rect began at the margin, so Display copied it with the CPU)
        let band = fp::bounds(layout::MARGIN, p.plate, FULL, p.keys - layout::SEAM - p.plate).union(face);
        screen.show(cv, violet::Rect::new(0, band.y0, cv.w as i32, band.y1));
    }

    /// The whole of what the player shows of a clip region, for the tests: the frame of its grille.
    #[cfg(test)]
    fn grille_frame() -> (f32, f32, f32) {
        player().grille
    }
}

/// A square with rounded corners at a place of fractions of a pixel (device px), its edges
/// covered as far as it covers them (`roundRect` on a canvas): what is wholly inside is filled,
/// an edge pixel takes its share, a corner pixel its distance from the corner's arc.
fn square_at(cv: &mut Canvas, x0: f32, y0: f32, side: f32, radius: f32, color: u32) {
    let (x1, y1) = (x0 + side, y0 + side);
    let radius = radius.min(side / 2.);
    let (ix0, iy0, ix1, iy1) = (x0.floor() as i32, y0.floor() as i32, x1.ceil() as i32, y1.ceil() as i32);
    // the pixels wholly inside, less the corners' rows and columns
    let (fx0, fy0, fx1, fy1) = ((x0 + radius).ceil() as i32, y0.ceil() as i32, (x1 - radius).floor() as i32, y1.floor() as i32);
    if fx1 > fx0 && fy1 > fy0 {
        cv.fill(violet::Rect::new(fx0, fy0, fx1, fy1), color | 0xff00_0000);
    }
    let (gx0, gy0, gx1, gy1) = (x0.ceil() as i32, (y0 + radius).ceil() as i32, x1.floor() as i32, (y1 - radius).floor() as i32);
    if gx1 > gx0 && gy1 > gy0 {
        cv.fill(violet::Rect::new(gx0, gy0, gx1, gy1), color | 0xff00_0000);
    }
    for py in iy0..iy1 {
        let oy = ((py + 1) as f32).min(y1) - (py as f32).max(y0);
        let cy = py as f32 + 0.5;
        // (only the pixels the two fills left: the edges and the corners)
        let (a, b) = if py >= gy0 && py < gy1 && gx1 > gx0 { (gx0, gx1) } else if py >= fy0 && py < fy1 && fx1 > fx0 { (fx0, fx1) } else { (ix1, ix1) };
        for px in (ix0..a.min(ix1)).chain(b.max(ix0)..ix1) {
            let ox = ((px + 1) as f32).min(x1) - (px as f32).max(x0);
            let mut cov = ox.clamp(0., 1.) * oy.clamp(0., 1.);
            let cx = px as f32 + 0.5;
            let (kx, ky) = (if cx < x0 + radius { x0 + radius } else if cx > x1 - radius { x1 - radius } else { cx }, if cy < y0 + radius { y0 + radius } else if cy > y1 - radius { y1 - radius } else { cy });
            if (kx != cx) && (ky != cy) {
                let d = ((cx - kx).powi(2) + (cy - ky).powi(2)).sqrt() - radius;
                cov = cov.min((0.5 - d).clamp(0., 1.));
            }
            cv.blend(px, py, color, cov);
        }
    }
}

/// The level of what is heard now, 0 to 1 (the player's level × 1.5), for Home's tile: it
/// moves with the sound while Music plays (HANDOFF round 15).
pub fn level_now(player: Option<&crate::player::Player>) -> f32 {
    player.filter(|p| p.is_playing()).map_or(0., |p| (p.level() * 1.5).clamp(0., 1.))
}

#[cfg(test)]
mod tests {
    use super::*;
    use violet::faceplate::look::{settings_from, wear};

    fn library() -> Vec<Track> {
        let (mut tracks, mut local) = (Vec::new(), Default::default());
        crate::synth::include(&mut tracks, &mut local);
        tracks
    }

    fn empty_local() -> &'static HashSet<String> {
        static EMPTY: std::sync::OnceLock<HashSet<String>> = std::sync::OnceLock::new();
        EMPTY.get_or_init(HashSet::new)
    }

    fn scene<'a>(view: &'a View, tracks: &'a [Track], filtered: &'a [usize], current: Option<&'a Track>) -> Scene<'a> {
        static OFFLINE: LinkMode = LinkMode::Offline;
        Scene {
            view,
            tracks,
            filtered,
            local_ids: empty_local(),
            current,
            downloading_id: None,
            playing: current.is_some(),
            pos_ms: 0,
            bands: [0.; BANDS],
            level: 0.,
            volume: 12,
            link: &OFFLINE,
            sync_msg: "",
            mac_status: "",
            gen_mode: 0,
            gen_station: 10,
            gen_length: 0,
            gen_count: 5,
            gen_picker: None,
        }
    }

    /// The reference's library (os/synth.js `library`): every genre's tapes, the built-in one
    /// first, then the stand-ins named by a day. handoff/screens/music-shelf.json: Lo-Fi
    /// Hip-Hop holds Field tape (4 tracks, 5:51) and 2 December (4 tracks, 9:49).
    #[test]
    fn the_shelf_holds_the_mixtapes_of_the_reference() {
        let tracks = library();
        let shown: Vec<_> = tapes::tapes(&tracks).iter().map(|k| (k.genre, k.name.clone(), k.tracks.len(), time(k.length_ms()))).collect();
        assert_eq!(shown.len(), 31);
        assert_eq!(&shown[..2], [("Future French House", "2 December".into(), 5, "8:56".into()), ("Future French House", "30 November".into(), 4, "7:27".into())]);
        let lofi: Vec<_> = shown.iter().filter(|k| k.0 == "Lo-Fi Hip-Hop").cloned().collect();
        assert_eq!(lofi, [("Lo-Fi Hip-Hop", "Field tape".into(), 4, "5:51".into()), ("Lo-Fi Hip-Hop", "2 December".into(), 4, "9:49".into())]);
        let built: Vec<_> = shown.iter().filter(|k| !k.1.chars().next().unwrap().is_ascii_digit()).cloned().collect();
        assert_eq!(
            built,
            [("Synth-Pop", "Night drive".into(), 4, "5:51".into()), ("Lo-Fi Hip-Hop", "Field tape".into(), 4, "5:51".into()), ("Cool Jazz", "Workshop".into(), 4, "5:57".into())]
        );
        // every genre has a tape to open
        assert!(crate::library::STATIONS.iter().all(|g| shown.iter().any(|k| k.0 == *g)));
        let field: Vec<_> = tracks.iter().filter(|t| tapes::tape_of(t) == "Field tape").map(|t| (t.title.as_str(), time(t.duration_ms))).collect();
        assert_eq!(field, [("Side A", "1:26".into()), ("Grey room", "1:27".into()), ("Line out", "1:30".into()), ("Rotary", "1:29".into())]);
    }

    /// handoff/screens/music-genres.json (Round 23), music-tape.json, music-mini.json, music-player.json.
    #[test]
    fn the_screens_measure_as_the_reference_s() {
        let _look = crate::kit::tests::wearing();
        wear(settings_from(&[]));
        let tracks = library();
        let (first, tape) = (View::Stations, View::Playlist(PlaylistKind::Tape("Lo-Fi Hip-Hop".into(), "Field tape".into())));
        let genre = View::Playlist(PlaylistKind::Genre("Cool Jazz".into()));
        assert_eq!(tile_height(), 144.);
        let mut face = Music::new();
        // the head: the title, 8, the search field (98), 16, the genres (162)
        assert_eq!((Music::search_top(), face.list_frame(&scene(&first, &tracks, &[], None))), (98., (707., None, (162., 703.))));
        // the genres screen starts with the full-width Favorites category tile (144 high + 4 seam = 148),
        // followed by the 18 genres as Home's square half tiles (166 by 166, two to a row with 4 between)
        let shelf = face.shelf(&scene(&first, &tracks, &[], None));
        assert_eq!(shelf.items.len(), 19);
        assert_eq!(
            &shelf.items[..4],
            &[
                (Item::Favorites, 12., 0., 336., 144.),
                (Item::Genre(0), 12., 148., 166., 166.),
                (Item::Genre(1), 182., 148., 166., 166.),
                (Item::Genre(2), 12., 318., 166., 166.),
            ]
        );
        assert_eq!((shelf.genres[8], shelf.genres[17], shelf.height), ("Lo-Fi Hip-Hop", "Cinematic Hip-Hop", 148. + 9. * 170. - 4.));
        // scrolled to its end the last row's foot stands 48 over the window's (24 of the list,
        // 24 of the display zone), shifted by the 148 px Favorites category tile + seam at the top
        assert_eq!(face.most_scroll(&scene(&first, &tracks, &[], None)), 148. + 9. * 170. - 4. + 48. - (703. - 162.));
        // a genre's screen: its title on the page, its mixtapes, the key one module high (the
        // title's line at 92 under the back key since round 25: music-tape measures the list at 146)
        assert_eq!(face.list_frame(&scene(&genre, &tracks, &[], None)), (707., None, (146., 703.)));
        // (Cool Jazz: Workshop, then 2 December; tiles 144 high, 4 apart)
        assert_eq!(face.shelf(&scene(&genre, &tracks, &[], None)).items, [(Item::Tape(17), 12., 0., 336., 144.), (Item::Tape(18), 12., 148., 336., 144.)]);
        assert_eq!(face.list_frame(&scene(&tape, &tracks, &[0, 1, 2, 3], None)), (724., None, (146., 720.)));
        // with something playing the mini player stands over the key, one seam apart
        assert_eq!(face.list_frame(&scene(&tape, &tracks, &[0, 1, 2, 3], Some(&tracks[2]))), (724., Some(656.), (146., 652.)));
        // the keyboard up: the first screen's key rides on it and is a control high (round 17)
        face.set_typing(true);
        // (it starts from under the edge: nothing has moved yet)
        assert_eq!((face.deck_row(), face.key_frame()), (707., (707., 81.)));
        face.keys.stand();
        // (handoff/screens/notes-typing.json, 2 December: the key 48 high, 8 above the keyboard, at
        // 512 then; 9 Dec the iPhone's keyboard (studio-port 5c9579f1) is lower, and the key with it)
        let over = H - keyboard::HEIGHT - 8. - 48.;
        assert_eq!((face.deck_row(), face.key_frame()), (over, (over, 48.)));
        assert_eq!(face.list_frame(&scene(&first, &tracks, &[], None)).2 .1, over - 4.);
        let p = player();
        assert_eq!((p.plate, p.scale, p.keys, p.bar), (535., 603., 655., 740.));
        // the grille: 80 % of the smaller of the face's width less 24 and its height, in the middle
        let (x, y, side) = Music::grille_frame();
        assert!((side - 268.8).abs() < 0.01 && (x - 45.6).abs() < 0.01 && (y - 169.1).abs() < 0.01, "{x} {y} {side}");
    }

    #[test]
    fn a_touch_asks_for_what_is_under_it() {
        let _look = crate::kit::tests::wearing();
        wear(settings_from(&[]));
        let tracks = library();
        let mut face = Music::new();
        let tap = |face: &mut Music, s: &Scene, x: i32, y: i32| {
            face.touch(TOUCH_DOWN, 2 * x, 2 * y, s);
            face.touch(TOUCH_UP, 2 * x, 2 * y, s)
        };
        let first = View::Stations;
        let s = scene(&first, &tracks, &[], None);
        // Favorites category tile occupies y = 162..306 (0..144 inside shelf); genres begin at y = 310 (148 inside shelf)
        assert_eq!(tap(&mut face, &s, 100, 220), [Action::OpenFavorites]);
        assert_eq!(tap(&mut face, &s, 100, 390), [Action::OpenGenre("Future French House".into())]);
        assert_eq!(tap(&mut face, &s, 260, 390), [Action::OpenGenre("Latin House".into())]);
        assert_eq!(tap(&mut face, &s, 260, 540), [Action::OpenGenre("Synth-Pop".into())]);
        assert_eq!(tap(&mut face, &s, 180, 390), [], "the seam between two tiles is no tile");
        assert_eq!(tap(&mut face, &s, 100, 478), [], "nor the seam between two rows");
        // searching: the genres with the words in their name, then the tapes that have them
        assert_eq!(tap(&mut face, &s, 100, 120), []);
        assert!(face.typing);
        for c in "solder".chars() {
            face.type_key(Key::Char(c));
        }
        let found = |face: &Music| {
            let shelf = face.shelf(&s);
            shelf
                .items
                .iter()
                .map(|(item, ..)| match *item {
                    Item::Favorites => "Favorites".into(),
                    Item::Genre(g) => shelf.genres[g].to_owned(),
                    Item::Tape(t) => shelf.tapes[t].name.clone(),
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(found(&face), ["Workshop"]);
        face.type_key(Key::Go);
        assert!(!face.typing);
        assert_eq!(tap(&mut face, &s, 180, 240), [Action::OpenTape("Cool Jazz".into(), "Workshop".into())]);
        // (and the tapes with a track whose title has it: Greenhouse, Lighthouse, as the reference finds them)
        face.search = "house".into();
        assert_eq!(found(&face), ["Future French House", "Latin House", "House", "30 November", "2 December", "30 November", "2 December"]);
        assert_eq!(tap(&mut face, &s, 100, 400), [Action::OpenGenre("House".into())]);
        face.search = "night drive".into();
        assert_eq!(tap(&mut face, &s, 180, 240), [Action::OpenTape("Synth-Pop".into(), "Night drive".into())]);
        face.search = "zzz".into();
        assert!(found(&face).is_empty() && tap(&mut face, &s, 180, 240).is_empty());
        // the search found nothing: the bar under it hands the words to the agent
        assert_eq!(tap(&mut face, &s, 180, 200), [Action::Ask("Make me a mixtape: zzz".into())]);
        face.search.clear();
        // bottom Generate key now opens the native Faceplate Generate view
        assert_eq!(tap(&mut face, &s, 180, 750), [Action::OpenGenerate(None)]);
        // top right now holds the understated Mac Locomo status pill (tap to refresh)
        assert_eq!(tap(&mut face, &s, 332, 60), [Action::RefreshLibrary]);
        // a genre's screen: its mixtapes, back, and the key that opens Generate pre-selected to that genre
        let genre = View::Playlist(PlaylistKind::Genre("Cool Jazz".into()));
        let s = scene(&genre, &tracks, &[], None);
        assert_eq!(tap(&mut face, &s, 180, 200), [Action::OpenTape("Cool Jazz".into(), "Workshop".into())]);
        assert_eq!(tap(&mut face, &s, 28, 60), [Action::Back]);
        assert_eq!(tap(&mut face, &s, 180, 750), [Action::OpenGenerate(Some("Cool Jazz".into()))]);
        // a genre with no tape (one of Locomo's that is not one of the eighteen): one line, nothing to touch
        let empty = View::Playlist(PlaylistKind::Genre("Polka".into()));
        assert_eq!(tap(&mut face, &scene(&empty, &tracks, &[], None), 180, 200), []);
        let tape = View::Playlist(PlaylistKind::Tape("Lo-Fi Hip-Hop".into(), "Field tape".into()));
        let list = [0, 1, 2, 3];
        let s = scene(&tape, &tracks, &list, Some(&tracks[2]));
        assert_eq!(tap(&mut face, &s, 180, 250), [Action::PlayRow(1)]);
        assert_eq!(tap(&mut face, &s, 28, 60), [Action::Back]);
        assert_eq!(tap(&mut face, &s, 100, 690), [Action::OpenPlayer]);
        assert_eq!(tap(&mut face, &s, 316, 690), [Action::Toggle]);
        assert_eq!(tap(&mut face, &s, 180, 750), [Action::OpenGenerate(Some("Lo-Fi Hip-Hop".into()))]);
        let player = View::NowPlaying;
        let s = scene(&player, &tracks, &list, Some(&tracks[1]));
        assert_eq!(tap(&mut face, &s, 50, 700), [Action::Step(-1)]);
        assert_eq!(tap(&mut face, &s, 180, 700), [Action::Toggle]);
        assert_eq!(tap(&mut face, &s, 300, 700), [Action::Step(1)]);
        assert_eq!(tap(&mut face, &s, 28, 60), [Action::ClosePlayer]);
        // the bar of the volume answers where the finger comes down: 16 steps across it
        assert_eq!(face.touch(TOUCH_DOWN, 2 * 348, 2 * 760, &s), [Action::Volume(15)]);
        face.touch(TOUCH_UP, 2 * 348, 2 * 760, &s);
        // the scale is wound: 8 px a second, the tape following the finger
        face.touch(TOUCH_DOWN, 2 * 200, 2 * 620, &scene(&player, &tracks, &list, Some(&tracks[1])));
        let mut wound = scene(&player, &tracks, &list, Some(&tracks[1]));
        wound.pos_ms = 10_000;
        face.down.as_mut().unwrap().drag = Drag::Scale(10_000);
        assert_eq!(face.touch(TOUCH_MOVE, 2 * 216, 2 * 620, &wound), [Action::Seek(8_000)]);
    }

    /// Where Music is felt (os/apps/music.js and the parts it is built of; the haptics table):
    /// the accent, strong and square keys as they go down, a tile or a row or the previous and
    /// next keys never; winding a tick a second, a press at a long mark, a commit at an end;
    /// a step of the volume a tick, its ends a commit; the grille thrown and the player let go
    /// a tick; the bar that hands words to the agent a press.
    #[test]
    fn music_is_felt_where_the_reference_feels_it() {
        use violet::faceplate::feel;
        let _look = crate::kit::tests::wearing();
        wear(settings_from(&[]));
        let tracks = library();
        let mut face = Music::new();
        feel::record(true);
        let tap = |face: &mut Music, s: &Scene, x: i32, y: i32| {
            face.touch(TOUCH_DOWN, 2 * x, 2 * y, s);
            let down = feel::take();
            face.touch(TOUCH_UP, 2 * x, 2 * y, s);
            (down, feel::take())
        };
        let none = Vec::<&str>::new;
        let first = View::Stations;
        let s = scene(&first, &tracks, &[], None);
        assert_eq!(tap(&mut face, &s, 100, 310), (none(), none()), "a genre tile");
        assert_eq!(tap(&mut face, &s, 100, 190), (none(), none()), "the Favorites card");
        assert_eq!(tap(&mut face, &s, 332, 60), (vec!["press"], none()), "the Mac status pill");
        assert_eq!(tap(&mut face, &s, 180, 750), (vec!["press"], none()), "the accent key, as it goes down");
        face.search = "zzz".into();
        assert_eq!(tap(&mut face, &s, 180, 200), (none(), vec!["press"]), "words handed to the agent");
        face.search.clear();
        let tape = View::Playlist(PlaylistKind::Tape("Lo-Fi Hip-Hop".into(), "Field tape".into()));
        let list = [0, 1, 2, 3];
        let s = scene(&tape, &tracks, &list, Some(&tracks[2]));
        assert_eq!(tap(&mut face, &s, 180, 250), (none(), none()), "a row");
        assert_eq!(tap(&mut face, &s, 28, 60), (vec!["press"], none()), "the square back key");
        assert_eq!(tap(&mut face, &s, 316, 690), (vec!["press"], none()), "the mini player's square key");
        assert_eq!(tap(&mut face, &s, 100, 690), (none(), none()), "the mini player");
        let player = View::NowPlaying;
        let t = &tracks[1];
        let s = scene(&player, &tracks, &list, Some(t));
        assert_eq!(tap(&mut face, &s, 50, 700), (none(), none()), "previous");
        assert_eq!(tap(&mut face, &s, 180, 700), (vec!["press"], none()), "the strong key");
        assert_eq!(tap(&mut face, &s, 300, 700), (none(), none()), "next");
        assert_eq!(tap(&mut face, &s, 28, 60), (vec!["press"], none()), "close");
        // winding from 0:10: 16 px is two seconds back, a tick each (a step a frame here)
        let mut at = scene(&player, &tracks, &list, Some(t));
        at.pos_ms = 10_000;
        face.touch(TOUCH_DOWN, 2 * 200, 2 * 620, &at);
        let mut felt = Vec::new();
        for x in (200..=216).step_by(2) {
            face.touch(TOUCH_MOVE, 2 * x, 2 * 620, &at);
            felt.extend(feel::take());
        }
        assert_eq!(felt, ["tick", "tick"]);
        // on to 0:00 and past it: a second a tick, 0:00 a long mark (a press), and the start
        // of the tape a commit, felt once however far the finger goes
        for x in (218..=300).step_by(2) {
            face.touch(TOUCH_MOVE, 2 * x, 2 * 620, &at);
            felt.extend(feel::take());
        }
        assert_eq!(felt, ["tick"; 9].iter().chain(&["press", "commit"]).copied().collect::<Vec<_>>());
        face.touch(TOUCH_UP, 2 * 300, 2 * 620, &at);
        assert_eq!(feel::take(), none());
        // the volume, from 12 of 15: a tick a step, a commit at the top
        face.touch(TOUCH_DOWN, 2 * (12 + 336 * 12 / 15), 2 * 760, &s);
        assert_eq!(feel::take(), none(), "where it already stands");
        face.touch(TOUCH_MOVE, 2 * (12 + 336 * 13 / 15), 2 * 760, &s);
        assert_eq!(feel::take(), ["tick"]);
        face.touch(TOUCH_MOVE, 2 * 348, 2 * 760, &s);
        assert_eq!(feel::take(), ["commit"]);
        face.touch(TOUCH_UP, 2 * 348, 2 * 760, &s);
        // the grille thrown aside: one tick as it is let go; carried and put back: nothing
        face.touch(TOUCH_DOWN, 2 * 180, 2 * 300, &s);
        for x in [170, 140, 100, 60, 20] {
            std::thread::sleep(Duration::from_millis(8));
            face.touch(TOUCH_MOVE, 2 * x, 2 * 300, &s);
        }
        face.touch(TOUCH_UP, 2 * 20, 2 * 300, &s);
        assert_eq!(feel::take(), ["tick"]);
        let mut face = Music::new();
        face.touch(TOUCH_DOWN, 2 * 180, 2 * 300, &s);
        face.touch(TOUCH_MOVE, 2 * 170, 2 * 300, &s);
        std::thread::sleep(Duration::from_millis(120));
        face.touch(TOUCH_MOVE, 2 * 168, 2 * 300, &s);
        face.touch(TOUCH_UP, 2 * 168, 2 * 300, &s);
        assert_eq!(feel::take(), none());
        // the player pulled down by its top and let go far enough: a tick, and it goes
        face.touch(TOUCH_DOWN, 2 * 180, 2 * 70, &s);
        for y in [90, 200, 400, 600] {
            face.touch(TOUCH_MOVE, 2 * 180, 2 * y, &s);
        }
        assert_eq!(face.touch(TOUCH_UP, 2 * 180, 2 * 600, &s), [Action::ClosePlayer]);
        assert_eq!(feel::take(), ["tick"]);
        feel::record(false);
    }

    /// The player pulled down by its top follows the finger one to one (the slop taken out),
    /// glides back with the hand's speed when let go short, and, let go far enough, leaves
    /// from where the finger left it; a page from the right is drawn back by its edge the
    /// same way. A grille caught on its way back and let go still goes on home.
    #[test]
    fn the_player_and_a_page_follow_the_finger_and_leave_from_where_it_left_them() {
        let _look = crate::kit::tests::wearing();
        wear(settings_from(&[]));
        let tracks = library();
        let list = [0, 1, 2, 3];
        let player = View::NowPlaying;
        let s = scene(&player, &tracks, &list, Some(&tracks[1]));
        let mut face = Music::new();
        let at = |face: &mut Music, kind, x: f32, y: f32, ms: u64| {
            face.stamp = 1_000 + ms * 1_000;
            face.touch(kind, (2. * x) as i32, (2. * y) as i32, &s)
        };
        at(&mut face, TOUCH_DOWN, 180., 70., 0);
        at(&mut face, TOUCH_MOVE, 180., 76., 16);
        assert!(face.carried().is_none(), "under the slop nothing moves");
        at(&mut face, TOUCH_MOVE, 180., 130., 32);
        assert_eq!(face.carried(), Some((50., false)), "60 down, less the slop");
        at(&mut face, TOUCH_MOVE, 180., 150., 48);
        assert_eq!(face.carried(), Some((70., false)));
        // let go short, moving down slowly: back up, setting off at the hand's speed
        assert!(at(&mut face, TOUCH_UP, 180., 151., 64).is_empty());
        assert!(face.carry.moving() && face.carry.target == 0. && face.carried().is_some());
        // pulled far and let go: it goes, from where it was
        at(&mut face, TOUCH_DOWN, 180., 70., 1000);
        assert!(!face.carry.moving(), "caught on its way back");
        for (n, y) in [120., 250., 400., 520.].into_iter().enumerate() {
            at(&mut face, TOUCH_MOVE, 180., y, 1016 + 16 * n as u64);
        }
        let held = face.carried().unwrap().0;
        assert_eq!(at(&mut face, TOUCH_UP, 180., 520., 1080), [Action::ClosePlayer]);
        let (speed, from) = face.take_thrown();
        assert!(from == held && speed > 1000., "{from} {held} {speed}");
        // a tape page: drawn back by its left edge, and let go far enough it is the way back
        let tape = View::Playlist(PlaylistKind::Tape("Lo-Fi Hip-Hop".into(), "Field tape".into()));
        let s = scene(&tape, &tracks, &list, Some(&tracks[2]));
        let mut face = Music::new();
        let at = |face: &mut Music, kind, x: f32, y: f32, ms: u64| {
            face.stamp = 1_000 + ms * 1_000;
            face.touch(kind, (2. * x) as i32, (2. * y) as i32, &s)
        };
        at(&mut face, TOUCH_DOWN, 8., 300., 0);
        at(&mut face, TOUCH_MOVE, 40., 302., 16);
        assert_eq!(face.carried(), Some((22., true)));
        at(&mut face, TOUCH_MOVE, 260., 302., 48);
        assert_eq!(at(&mut face, TOUCH_UP, 262., 302., 64), [Action::Back]);
        assert_eq!(face.take_thrown().1, 242.);
        // from the same strip, a vertical move is the list's
        let mut face = Music::new();
        at(&mut face, TOUCH_DOWN, 8., 300., 0);
        at(&mut face, TOUCH_MOVE, 9., 340., 16);
        assert!(face.carried().is_none());
        assert_eq!(face.down.as_ref().unwrap().drag, Drag::Scroll);
        // the grille caught as it springs back, let go without moving: it goes on home
        let s = scene(&player, &tracks, &list, Some(&tracks[1]));
        let mut face = Music::new();
        face.swing.set(40.);
        face.swing.to(0., 0.);
        face.touch(TOUCH_DOWN, 2 * 180, 2 * 300, &s);
        assert!(!face.swing.moving() && face.swing.value == 40.);
        face.touch(TOUCH_UP, 2 * 180, 2 * 300, &s);
        assert!(face.swing.moving() && face.swing.target == 0.);
        // caught and carried, it goes on from where it was caught, not from the finger
        face.touch(TOUCH_DOWN, 2 * 180, 2 * 300, &s);
        let caught = face.swing.value;
        face.touch(TOUCH_MOVE, 2 * 150, 2 * 300, &s);
        assert!((face.swing.value - (caught - 20.)).abs() < 0.01, "{} {caught}", face.swing.value);
    }

    /// Back held down on a tape and let go: it is on its way back at once (the loop is asked
    /// for frames before anything is drawn), and the genre's page it goes back to has its
    /// back key (the same key) at rest, not springing up. A key held as Music goes behind is
    /// at rest when it comes back.
    #[test]
    fn a_key_let_go_as_its_screen_goes_is_at_rest_on_the_next() {
        let _look = crate::kit::tests::wearing();
        wear(settings_from(&[]));
        let tracks = library();
        let list = [0, 1, 2, 3];
        let tape = View::Playlist(PlaylistKind::Tape("Lo-Fi Hip-Hop".into(), "Field tape".into()));
        let genre = View::Playlist(PlaylistKind::Genre("Lo-Fi Hip-Hop".into()));
        let mut cv = Canvas::new(violet::W, violet::H);
        let mut face = Music::new();
        face.deeper();
        face.deeper();
        let s = scene(&tape, &tracks, &list, None);
        let (x, y) = (parts::BACK.0 + parts::BACK.2 - 4., parts::BACK.1 + parts::BACK.2 / 2.);
        let (dx, dy) = ((2. * x) as i32, (2. * y) as i32);
        face.touch(TOUCH_DOWN, dx, dy, &s);
        assert_eq!(face.pressed, Some(Hit::Back));
        face.draw(&mut cv, &s);
        assert!(face.animating(), "frames while it goes down");
        std::thread::sleep(Duration::from_millis(300));
        face.draw(&mut cv, &s);
        assert!(!face.animating(), "held all the way down");
        assert_eq!(face.touch(TOUCH_UP, dx, dy, &s), [Action::Back]);
        assert!(face.animating(), "on its way back the moment it is let go");
        face.back();
        assert!(!face.animating(), "no frames for a key no one sees");
        let s = scene(&genre, &tracks, &list, None);
        face.draw(&mut cv, &s);
        assert!(!face.animating() && face.travel(Hit::Back) == 0., "at rest, not springing up");
        // the player: Play let go comes back on its own screen, frames asked for at once
        let player = View::NowPlaying;
        let s = scene(&player, &tracks, &list, Some(&tracks[1]));
        face.rest();
        let (px, py) = (0..180).flat_map(|x| (0..400).map(move |y| (2. * x as f32, 2. * y as f32))).find(|&(x, y)| face.hit(&s, x, y) == Some(Hit::Play)).expect("the play key");
        let (dx, dy) = ((2. * px) as i32, (2. * py) as i32);
        face.touch(TOUCH_DOWN, dx, dy, &s);
        assert_eq!(face.pressed, Some(Hit::Play));
        face.draw(&mut cv, &s);
        std::thread::sleep(Duration::from_millis(300));
        face.draw(&mut cv, &s);
        assert!(!face.animating());
        assert_eq!(face.touch(TOUCH_UP, dx, dy, &s), [Action::Toggle]);
        assert!(face.animating(), "before it is drawn");
        std::thread::sleep(Duration::from_millis(400));
        face.draw(&mut cv, &s);
        assert!(!face.animating() && face.travel(Hit::Play) == 0.);
        // held as Music goes behind: at rest when it is seen again, and its lift presses nothing
        face.touch(TOUCH_DOWN, dx, dy, &s);
        face.draw(&mut cv, &s);
        std::thread::sleep(Duration::from_millis(300));
        face.leave();
        assert!(face.pressed.is_none() && !face.animating());
        face.draw(&mut cv, &s);
        assert!(!face.animating() && face.travel(Hit::Play) == 0.);
        assert!(face.touch(TOUCH_UP, dx, dy, &s).is_empty());
    }

    /// The tape's own rule, step by step: (second, at an end) after each place the finger asks for.
    #[test]
    fn winding_is_felt_by_the_second() {
        let mut w = (10, false);
        assert_eq!(scrub_feel(&mut w, 10_400., 60_000.), None, "within the second");
        assert_eq!(scrub_feel(&mut w, 9_900., 60_000.), Some("tick"));
        assert_eq!(scrub_feel(&mut w, 15_100., 60_000.), Some("press"), "a long mark");
        assert_eq!(scrub_feel(&mut w, 61_000., 60_000.), Some("commit"), "the end");
        assert_eq!(scrub_feel(&mut w, 64_000., 60_000.), None, "held past it: felt once");
        assert_eq!(scrub_feel(&mut w, 58_500., 60_000.), Some("tick"), "back onto the tape");
        assert_eq!(w, (58, false));
    }

    #[test]
    fn going_back_finds_the_list_where_it_was_left() {
        let mut face = Music::new();
        face.scroll.set(340.);
        face.deeper();
        assert_eq!(face.scroll.offset(), 0.);
        face.scroll.set(50.);
        face.deeper();
        face.back();
        assert_eq!(face.scroll.offset(), 50.);
        face.back();
        assert_eq!(face.scroll.offset(), 340.);
    }

    #[test]
    fn a_grille_at_rest_is_the_picture_of_its_track() {
        // rings, a radial spectrum, bars, a spiral: by the seed; a hole outside the circle is none
        let quiet = |_: f32| 0.;
        assert_eq!(hole(1054, 13, 0, 0, 0., 0., &quiet), None);
        let (play, rest) = hole(1073, 21, 10, 10, 0., 0., &quiet).unwrap();
        assert!((rest - 0.34).abs() < 1e-6 && play == 0.);
        // bars at rest: the third of eight is the highest
        let rest_of = |col: usize, row: usize| hole(1054, 21, col, row, 0., 0., &quiet).unwrap().1;
        assert!(rest_of(6, 4) > rest_of(12, 4));
        // a hole takes every size in between: with full sound it is wide open, never more
        let loud = |_: f32| 1.;
        assert!(hole(1054, 21, 10, 10, 0., 1., &loud).unwrap().0 <= 1.);
    }

    #[test]
    fn favorites_card_and_save_all_hit_testing() {
        let _look = crate::kit::tests::wearing();
        wear(settings_from(&[]));
        let mut tracks = vec![
            Track {
                id: "mac-fav-1".into(),
                title: "Midnight Groove".into(),
                station: "Cool Jazz".into(),
                duration_ms: 185_000,
                favorite: true,
                played: false,
                remake: false,
                created_at: 1_796_202_000,
            },
            Track {
                id: "mac-fav-2".into(),
                title: "Velvet Echo".into(),
                station: "House".into(),
                duration_ms: 210_000,
                favorite: true,
                played: false,
                remake: false,
                created_at: 1_796_202_100,
            },
        ];
        let mut local = HashSet::new();
        local.insert("mac-fav-1".into());
        crate::synth::include(&mut tracks, &mut local);
        let mut face = Music::new();
        let tap = |face: &mut Music, s: &Scene, x: i32, y: i32| {
            face.touch(TOUCH_DOWN, 2 * x, 2 * y, s);
            face.touch(TOUCH_UP, 2 * x, 2 * y, s)
        };
        let stations = View::Stations;
        let lan = LinkMode::Lan;
        let offline = LinkMode::Offline;

        // Connected + 1 uncached favorite: Save All button appears at bottom-left of Favorites category tile
        // (y = 162..306; Save All at x = 28..126, y = 250..290); tapping top/right opens Favorites.
        let mut s = scene(&stations, &tracks, &[], None);
        s.local_ids = &local;
        s.link = &lan;
        assert_eq!(tap(&mut face, &s, 260, 220), [Action::OpenFavorites]);
        assert_eq!(tap(&mut face, &s, 72, 270), [Action::SyncFavorites]);

        // Offline: Save All is hidden, so tapping bottom-left of Favorites tile opens Favorites
        s.link = &offline;
        assert_eq!(tap(&mut face, &s, 72, 270), [Action::OpenFavorites]);

        // Favorites page: footer offers "Save all offline" when connected + uncached, else Generate
        let fav_view = View::Playlist(PlaylistKind::Favorites);
        let list = [0, 1];
        let mut sf = scene(&fav_view, &tracks, &list, Some(&tracks[0]));
        sf.local_ids = &local;
        sf.link = &lan;
        assert_eq!(tap(&mut face, &sf, 180, 750), [Action::SyncFavorites]);
        sf.link = &offline;
        assert_eq!(tap(&mut face, &sf, 180, 750), [Action::OpenGenerate(None)]);

        // Smoke-render Favorites screen (populated & empty) without panic, and verify
        // scroll offset clamps cleanly when unfavoriting shrinks the list (including to 0).
        let mut cv = Canvas::new(violet::W, violet::H);
        sf.link = &lan;
        face.scroll.set(240.0);
        face.draw(&mut cv, &sf);
        assert_eq!(face.scroll.offset(), face.most_scroll(&sf));
        face.scroll.set(180.0);
        let empty_fav = scene(&fav_view, &tracks, &[], None);
        face.draw(&mut cv, &empty_fav);
        assert_eq!(face.scroll.offset(), 0.0);
    }

    #[test]
    fn heart_toggle_on_rows_and_player() {
        use violet::faceplate::feel;
        let _look = crate::kit::tests::wearing();
        wear(settings_from(&[]));
        let mut tracks = library();
        tracks[1].favorite = true;
        let mut face = Music::new();
        let tap = |face: &mut Music, s: &Scene, x: i32, y: i32| {
            face.touch(TOUCH_DOWN, 2 * x, 2 * y, s);
            face.touch(TOUCH_UP, 2 * x, 2 * y, s)
        };
        let tape = View::Playlist(PlaylistKind::Tape("Lo-Fi Hip-Hop".into(), "Field tape".into()));
        let list = [0, 1, 2, 3];
        let s = scene(&tape, &tracks, &list, Some(&tracks[1]));

        feel::record(true);
        // Row body still plays the track (no haptic)
        assert_eq!(tap(&mut face, &s, 180, 250), [Action::PlayRow(1)]);
        assert!(feel::take().is_empty());
        // Row heart key toggles favorite on that specific track ID (with press haptic)
        assert_eq!(tap(&mut face, &s, 324, 250), [Action::ToggleFavorite(tracks[1].id.clone())]);
        assert_eq!(feel::take(), ["press"]);

        // Pocket-radio player top-right heart toggles current track favorite (top-left still closes)
        let np = View::NowPlaying;
        let sp = scene(&np, &tracks, &list, Some(&tracks[1]));
        assert_eq!(tap(&mut face, &sp, 332, 60), [Action::ToggleCurrentFavorite]);
        assert_eq!(feel::take(), ["press"]);
        assert_eq!(tap(&mut face, &sp, 28, 60), [Action::ClosePlayer]);
        assert_eq!(feel::take(), ["press"]);
        feel::record(false);

        // Smoke-render rows and player with both favorited and unfavorited current track
        let mut cv = Canvas::new(violet::W, violet::H);
        face.draw(&mut cv, &s);
        face.draw(&mut cv, &sp);
        let sp_unfav = scene(&np, &tracks, &list, Some(&tracks[0]));
        face.draw(&mut cv, &sp_unfav);
    }

    #[test]
    fn mac_status_pill_and_native_generate_view() {
        let _look = crate::kit::tests::wearing();
        wear(settings_from(&[]));
        let tracks = library();
        let mut face = Music::new();
        let tap = |face: &mut Music, s: &Scene, x: i32, y: i32| {
            face.touch(TOUCH_DOWN, 2 * x, 2 * y, s);
            face.touch(TOUCH_UP, 2 * x, 2 * y, s)
        };
        let gen_view = View::Generate;
        let lan = LinkMode::Lan;
        let mut s = scene(&gen_view, &tracks, &[], None);
        s.link = &lan;
        s.gen_mode = 1; // Batch
        s.gen_count = 5;

        let g = GenLayout::compute(&face.k.f, s.gen_mode);
        // Header: Back & Mac status pill
        assert_eq!(tap(&mut face, &s, 28, 60), [Action::Back]);
        assert_eq!(tap(&mut face, &s, 320, 60), [Action::RefreshLibrary]);
        // Segmented mode selector
        assert_eq!(tap(&mut face, &s, 60, (g.seg_y + 24.) as i32), [Action::GenMode(0)]);
        assert_eq!(tap(&mut face, &s, 180, (g.seg_y + 24.) as i32), [Action::GenMode(1)]);
        assert_eq!(tap(&mut face, &s, 300, (g.seg_y + 24.) as i32), [Action::GenMode(2)]);
        // Station & Length pickers
        assert_eq!(tap(&mut face, &s, 180, (g.list_y + 20.) as i32), [Action::GenOpenStationPicker]);
        assert_eq!(tap(&mut face, &s, 180, (g.list_y + g.row_h + 20.) as i32), [Action::GenOpenLengthPicker]);
        // Count stepper & presets
        assert_eq!(tap(&mut face, &s, 50, (g.stepper_y + 24.) as i32), [Action::GenCount(4)]);
        assert_eq!(tap(&mut face, &s, 300, (g.stepper_y + 24.) as i32), [Action::GenCount(6)]);
        assert_eq!(tap(&mut face, &s, 220, (g.presets_y + 20.) as i32), [Action::GenCount(10)]);
        // Stop & Submit
        assert_eq!(tap(&mut face, &s, 180, (g.stop_y + 24.) as i32), [Action::GenStop]);
        assert_eq!(tap(&mut face, &s, 180, (g.submit_y + 30.) as i32), [Action::GenStart]);

        // Station picker: row selects station, Back closes picker
        s.gen_picker = Some(Picker::Station);
        assert_eq!(tap(&mut face, &s, 180, 170), [Action::GenSelectStation(0)]);
        assert_eq!(tap(&mut face, &s, 28, 60), [Action::GenClosePicker]);

        // Smoke-render Single, Batch, Overnight, and Pickers in light and dark looks
        let mut cv = Canvas::new(violet::W, violet::H);
        for mode in [0, 1, 2] {
            s.gen_picker = None;
            s.gen_mode = mode;
            face.draw(&mut cv, &s);
        }
        s.gen_picker = Some(Picker::Station);
        face.draw(&mut cv, &s);
        s.gen_picker = Some(Picker::Length);
        face.draw(&mut cv, &s);
        wear(settings_from(&[("appearance", "dark")]));
        s.gen_picker = None;
        s.gen_mode = 1;
        face.draw(&mut cv, &s);
        wear(settings_from(&[]));
    }
}
