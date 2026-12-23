//! Notes (os/apps/notes.js). Two screens and nothing else: every note in a list, and one
//! note to write in. A note has no title field: its first line is its name. It is saved as
//! it is typed, and a note left empty is thrown away.
// (8 Dec) Studio's parts of the Store's first page (its search field, its dark key with a plus, the
// fade above the foot, a page's name), taken in here as they are.
#[allow(dead_code)]
#[path = "../../store/src/studio.rs"]
mod studio;

use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};
use std::{fs, io};

use violet::faceplate::{
    self as fp,
    parts::{self, Tone, FULL, H, TOP, W},
    spring::{rubberband, Glide, Tracker},
    swipe::SwipeRow,
    tokens::{self, gesture, layout, size, space},
    Style, Typography,
};
use violet::{
    device,
    keyboard::{self, Key, Keyboard},
    Canvas, Fonts, Rect, Screen,
};

/// When it was made, when it was last changed, what it says.
type Note = (i64, i64, String);
struct Book {
    revision: u64,
    notes: Vec<Note>,
}

/// What a first start shows: the notes of the reference (SEED in os/apps/notes.js), each
/// with its age in seconds: five hours, two days, six days.
const SAMPLE: [(i64, &str); 3] = [
    (5 * 3600, "Water\nPump behind the school works again. Bring the blue canister."),
    (2 * 86400, "Radio\nNews on 102.4 at seven and at nineteen."),
    (6 * 86400, "Tape for Sunday\nSide A, Grey room, Line out"),
];

impl Book {
    fn load(base: &str) -> io::Result<Self> {
        let mut best = None;
        let mut invalid = false;
        for slot in 0..2 {
            match fs::read(format!("{base}.{slot}")) {
                Ok(bytes) => match serde_json::from_slice::<(u64, Vec<Note>)>(&bytes) {
                    Ok((revision, notes))
                        if best.as_ref().is_none_or(|b: &Book| revision > b.revision) =>
                    {
                        best = Some(Book { revision, notes })
                    }
                    Ok(_) => {}
                    Err(_) => invalid = true,
                },
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
        if let Some(b) = best {
            return Ok(b);
        }
        if invalid {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Unable to read saved notes",
            ));
        }
        let now = violet::time::now_utc();
        let notes = SAMPLE.into_iter().map(|(age, s)| (now - age, now - age, s.to_owned())).collect();
        Ok(Self { revision: 0, notes })
    }
    fn save(&mut self, base: &str) -> io::Result<()> {
        let next = self.revision.checked_add(1).ok_or(io::ErrorKind::Other)?;
        let data = serde_json::to_vec(&(next, &self.notes))?;
        fs::write(format!("{base}.{}", next % 2), data)?;
        self.revision = next;
        Ok(())
    }
}

/// The day a note was made: today, yesterday, or the day and the month.
fn when(time: i64) -> String {
    let day = time.div_euclid(86400);
    match violet::time::now_utc().div_euclid(86400) - day {
        0 => "today".into(),
        1 => "yesterday".into(),
        _ => {
            let (_, m, d) = violet::time::civil(day);
            format!(
                "{d} {}",
                [
                    "january",
                    "february",
                    "march",
                    "april",
                    "may",
                    "june",
                    "july",
                    "august",
                    "september",
                    "october",
                    "november",
                    "december"
                ][(m - 1) as usize]
            )
        }
    }
}

// ---------------------------------------------------------------- measures

const BASE: &str = "/data/notes.faceplate";
const NOTE_MAX: usize = 65536;
const SEARCH_MAX: usize = 96;
/// A notice stays this long (`duration: 4000` of os.notify in the reference).
const NOTICE: Duration = Duration::from_millis(4000);
/// A bar shows this many lines of how its note goes on: one, cut with an ellipsis where it
/// runs out of room (os/apps/notes.js: `<span class="clip">`, white-space nowrap and
/// text-overflow ellipsis, since Faceplate 0.8), so every bar is the same height.
const MORE_LINES: usize = 1;

/// How much of the screen the keyboard takes when it is `up` (0 to 1): every layer ends
/// that far above the bottom.
fn keyboard_height(up: f32) -> f32 {
    keyboard::HEIGHT * up
}

/// The room under the screen's own parts: the bottom safe area, which closes to one small
/// step as the keyboard comes up (round 18).
fn foot_room(up: f32) -> f32 {
    keyboard::foot(up)
}

/// Where the parts of the first screen stand.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Frame {
    /// The top of the search field.
    search: f32,
    /// The window the list scrolls in: its top and its foot.
    window: (f32, f32),
    /// The large key: x, y, width, height.
    key: (f32, f32, f32, f32),
}

/// How high the large key at the foot is with the keyboard `up` (0 to 1): as high as the
/// look says at rest (lower when keys are compact), a control's height with the keyboard up,
/// and between the two by the keyboard's own place (round 18, corrected 2 December).
fn key_height(up: f32) -> f32 {
    keyboard::key_height(if studio_on() { studio::KEY_H } else { fp::look().key }, up)
}

/// (8 Dec) Studio is the design in use: the first page is drawn as owner-notes measures it.
fn studio_on() -> bool {
    fp::studio::on()
}

/// The search field's height.
fn field_h() -> f32 {
    if studio_on() { fp::studio::FIELD_H } else { size::CONTROL_MD }
}

/// A note's row in Studio (owner-notes): 86 high, its name and its day 22 down, how it goes on
/// 2 under them in the soft ink, all 32 in and 24 from the end.
const ROW_H: f32 = 86.0;
const ROW_IN: f32 = 32.0;
const ROW_END: f32 = 24.0;
/// (9 Dec, `.nt-none`) "No notes": 24 under the window's top, black at 56 % on the white.
const NONE_BELOW: f32 = 24.0;
const NONE_INK: violet::Color = 0xFF707070;
/// The day (13/20, black at 44 % on the tile) and how the note goes on (black at 56 %).
const DAY: violet::Color = 0xFF868686;
const ON: violet::Color = 0xFF6A6A6A;

/// The head is pinned (Round 23, the pattern's): the title, 8 under it the search field, 16
/// under that the window.
/// The deck is one module high at rest and rides on the keyboard, getting low with its key
/// (`81 − (81 − 48) · up`); the key, `high` now, stands in the middle of the row (as the
/// reference's pictures measure it: `notes-typing`, `home-compact-apps`).
fn frame(up: f32, high: f32) -> Frame {
    if studio_on() {
        // (owner-notes) the name, the field at 114, the rows from 182. (9 Dec, one rule for every
        // foot: faceplate 8f20295) the deck's row is as high as its key: the key 12 over the foot
        // (8 over the keyboard), not in the middle of a module; the list's window 4 over it
        let foot = fp::studio::FOOT_BOTTOM - (fp::studio::FOOT_BOTTOM - space::S8) * up.clamp(0.0, 1.0);
        let key_y = H - keyboard_height(up) - foot - high;
        return Frame { search: studio::FIELD_TOP, window: (studio::KINDS_TOP, key_y - studio::FADE_GAP), key: (studio::X, key_y, studio::W, high) };
    }
    let search = parts::head_follows(false);
    // (the row is as high as its key gets low: a key kept at its own height keeps its row)
    let module = tokens::module(W, layout::COLS_COMPACT);
    let module = if high < fp::look().key { keyboard::key_height(module, (fp::look().key - high) / (fp::look().key - size::CONTROL_MD)) } else { module };
    let deck = H - keyboard_height(up) - foot_room(up) - module;
    let high = high.min(module);
    Frame {
        search,
        window: (parts::head_foot(false, size::CONTROL_MD), deck - layout::SEAM),
        key: (layout::MARGIN, deck + (module - high) / 2.0, FULL, high),
    }
}

/// One note: where the day it was made and its text begin, and where the text ends.
fn page(up: f32) -> (f32, f32, f32) {
    // (a page without a title: 16 under the bar that holds the back key; notes-note measures 100)
    let day = parts::page_top();
    let text = day + fp::t().fine.line + layout::STACK_MD;
    (day, text, H - keyboard_height(up) - foot_room(up) - layout::STACK_LG)
}

/// The key at the top right of a note that deletes it: x, y, side.
fn trash_key() -> (f32, f32, f32) {
    (W - parts::BACK.0 - parts::BACK.2, parts::BACK.1, parts::BACK.2)
}

/// A touch counts on the key and on the minimum target round it, like the back key's.
fn trash_hit(x: f32, y: f32) -> bool {
    parts::back_hit(W - x, y)
}

/// Where `Typography::label` sets the baseline of a line, under the top of its line box.
/// The shared type does not say, so it is measured: a capital stands on the baseline.
fn baseline(fonts: &Typography, style: Style) -> f32 {
    let top = style.size.ceil();
    let (w, h) = (fp::px(style.size) + 2, fp::px(top + style.line.max(style.size) + style.size));
    let mut scratch = Canvas::new(w as usize, h as usize);
    let paper = scratch.get(0, 0);
    fonts.label(&mut scratch, style, "H", 0.0, top, !paper);
    let foot = (0..h).rev().find(|&y| (0..w).any(|x| scratch.get(x, y) != paper)).map_or(0, |y| y + 1);
    foot as f32 / fp::SCALE - top
}

/// Break a text into lines no wider than `width`, as a field that is typed in does: every
/// character is kept (spaces too, so the caret moves with each one), a line breaks after a
/// space, spaces at the end of a line hang over, and a word wider than a line breaks inside.
/// Returns the byte range of each line.
fn lay(fonts: &Typography, style: Style, text: &str, width: f32) -> Vec<(usize, usize)> {
    let mut lines = Vec::new();
    let mut base = 0;
    for para in text.split('\n') {
        let (mut start, mut at) = (0, 0);
        while at < para.len() {
            let rest = &para[at..];
            let word = rest.find(' ').unwrap_or(rest.len());
            let spaces = rest[word..].len() - rest[word..].trim_start_matches(' ').len();
            let end = at + word;
            if start < at && fonts.width(style, &para[start..end]) > width {
                lines.push((base + start, base + at));
                start = at;
            }
            while fonts.width(style, &para[start..end]) > width {
                let mut cut = start;
                for offset in violet::text::cluster_ends(&para[start..end]) {
                    let next = start + offset;
                    if cut > start && fonts.width(style, &para[start..next]) > width {
                        break;
                    }
                    cut = next;
                }
                if cut >= end {
                    break;
                }
                lines.push((base + start, base + cut));
                start = cut;
            }
            at = end + spaces;
        }
        lines.push((base + start, base + para.len()));
        base += para.len() + 1;
    }
    lines
}

/// Cut one corner of a rectangle round again, in the ground's tone: what moves inside a
/// swiped row is cut by the row's own rounded rectangle (a canvas clips to straight edges).
fn round_corner(cv: &mut Canvas, r: Rect, right: bool, bottom: bool) {
    let radius = fp::look().corner.key * fp::SCALE;
    let side = radius.ceil() as i32;
    let (x0, cx) = if right { (r.x1 - side, r.x1 as f32 - radius) } else { (r.x0, r.x0 as f32 + radius) };
    let (y0, cy) = if bottom { (r.y1 - side, r.y1 as f32 - radius) } else { (r.y0, r.y0 as f32 + radius) };
    let ground = fp::g().chassis;
    for y in y0..y0 + side {
        for x in x0..x0 + side {
            let far = ((x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - cy).powi(2)).sqrt() - radius;
            cv.blend(x, y, ground, (far + 0.5).clamp(0.0, 1.0));
        }
    }
}

// ---------------------------------------------------------------- the application

#[derive(Clone, Copy, PartialEq, Debug)]
enum Page {
    List,
    Edit(usize),
}

/// What a key of Notes is felt as on touch-down: New note is strong, Back and the bin are
/// square keys (fp-button's press); the rest give nothing.
fn key_feel(press: Option<Press>) -> Option<&'static str> {
    match press? {
        Press::New | Press::Back | Press::Trash => Some("press"),
        _ => None,
    }
}

/// What is under the finger and shows it.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Press {
    Bar(usize),
    New,
    Back,
    Trash,
    Undo,
}

/// What the notice says.
enum Said {
    /// A note was deleted: where it stood, and the note, so that it can come back.
    Deleted(usize, Note),
    Failed,
}

struct Notice {
    said: Said,
    since: Instant,
    /// How far it has dropped in: 0 above the screen, 1 in its place (on the glide of round
    /// 27, as everything that opens and closes).
    drop: Glide,
    leaving: bool,
}

/// One bar of the list, as it is drawn.
struct Bar {
    index: usize,
    first: String,
    day: String,
    more: Vec<String>,
    height: f32,
}

/// A finger that is down.
struct Down {
    x: f32,
    y: f32,
    scroll: f32,
    moved: bool,
    scrolling: bool,
    /// It came down on the strip at the left edge of a note, from which the note is drawn back.
    edge: bool,
}

/// Where a pane is going.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Way {
    /// A note was opened: it arrives, and then the keyboard comes.
    In,
    /// It was drawn back a little and let go: it returns to its place.
    Back,
    Out,
}

/// A note on its way in from the right, or out to it (os/pane.js), on the one movement of
/// round 27 (`spring::Glide`): opening in, closing out, a throw shortening it.
struct Pane {
    shot: Canvas,
    /// How far it is from its place, in logical pixels: 0 in, the screen's width out.
    at: Glide,
    way: Way,
    /// The finger holds it.
    held: bool,
    /// Where it stood when the finger took it, and the slop taken out once the drag was
    /// recognised (gesture.js drag: so it does not jump as the drag starts).
    start: f32,
    ox: Option<f32>,
    /// The finger's samples by the touch's own times (gesture.js Tracker).
    trail: Tracker,
}

impl Pane {
    fn new(shot: Canvas, at: Glide, way: Way) -> Self {
        Self { shot, at, way, held: false, start: 0.0, ox: None, trail: Tracker::default() }
    }
}

struct Notes {
    /// The touch being handled was sampled at this time (`Event::t_us`): for the list's speed.
    stamp: u64,
    fonts: Typography,
    legacy: Fonts,
    base: String,
    book: Book,
    page: Page,
    search: String,
    typing: bool,
    keys: Keyboard,
    /// The finger that is down came down on the keyboard.
    on_keys: bool,
    /// How far the list is scrolled, and how far the note in hand.
    scroll: f32,
    text_scroll: f32,
    hits: Vec<(usize, Rect)>,
    /// The lines of the note in hand, as byte ranges of its text.
    lines: Vec<(usize, usize)>,
    swipe: SwipeRow,
    /// The row the swipe was last given, to cut its corners round.
    swiped: Option<Rect>,
    notice: Option<Notice>,
    pressed: Option<Press>,
    /// How far each key that was touched has gone down: on the spring `press`, down under the
    /// finger and back after it (fp-button, gesture.js `pressable`), not in one frame.
    presses: parts::Presses,
    down: Option<Down>,
    pane: Option<Pane>,
    /// How high the large key is now: it moves to a control's height on the spring `move`
    /// while the keyboard is up, and back when the keyboard goes.
    /// The keyboard was asked up (it rises and falls by itself).
    kb_on: bool,
    /// Where the foot of the list or the note stood in the last frame drawn.
    drawn_foot: Option<f32>,
    /// The list, or a long note, as it moves on its own (fp::scroll: thrown, past an end and
    /// back, caught by a finger).
    flow: fp::scroll::Scroller,
    /// The note drawn ready for a back-swipe from the edge, on the touch-down in the strip
    /// (one canvas, kept between swipes).
    spare: Option<Canvas>,
    /// The spare shows the note as it stands for this touch (drawn on its touch-down); any
    /// other picture in it (a note that landed while the finger was down) is drawn again.
    spare_ready: bool,
}

impl Notes {
    fn new(book: Book, base: &str) -> Self {
        Self {
            fonts: Typography::load(),
            legacy: Fonts::faceplate(),
            base: base.into(),
            book,
            page: Page::List,
            search: String::new(),
            typing: false,
            keys: Keyboard::with_action("search"),
            on_keys: false,
            scroll: 0.0,
            text_scroll: 0.0,
            hits: Vec::new(),
            lines: Vec::new(),
            swipe: SwipeRow::default(),
            swiped: None,
            notice: None,
            pressed: None,
            presses: parts::Presses::default(),
            down: None,
            pane: None,
            kb_on: false,
            drawn_foot: None,
            stamp: 0,
            flow: fp::scroll::Scroller::new(1.0, 0.0),
            spare: None,
            spare_ready: false,
        }
    }

    /// How far a key stands down now, held or not (on the spring `press`).
    /// (9 Dec, item 38) How much of its pressed tone a key shows now (`Presses::tone`).
    fn tone(&self, key: Press) -> f32 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (key, "tone").hash(&mut h);
        self.presses.tone(h.finish(), self.pressed == Some(key))
    }

    fn travel(&self, key: Press) -> f32 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        key.hash(&mut h);
        self.presses.travel(h.finish(), self.pressed == Some(key))
    }

    /// How far the keyboard is up, 0 to 1, as it is drawn now.
    fn up(&self) -> f32 {
        if self.typing || self.keys.moving() { self.keys.up() } else { 0.0 }
    }

    /// Where the parts of the list stand on this frame. The large key follows the keyboard
    /// in the same frame: low while it is up on the list (in a note it keeps its height).
    fn frame(&self, _typing: bool) -> Frame {
        let up = self.up();
        let key = if self.page == Page::List && self.pane.is_none() { up } else { 0.0 };
        frame(up, key_height(key))
    }

    /// (Kept for the callers: the key has no movement of its own any more.)
    fn aim_key(&mut self) {}

    fn say(&mut self, said: Said) {
        let mut drop = Glide::at(0.0);
        drop.to(1.0, true, 0.0, Instant::now());
        self.notice = Some(Notice { said, since: Instant::now(), drop, leaving: false });
    }

    fn save(&mut self) {
        if self.book.save(&self.base).is_err() {
            self.say(Said::Failed);
        }
    }

    /// Delete a note. It can be had back for as long as the notice says so.
    fn erase(&mut self, i: usize) {
        if i < self.book.notes.len() {
            let note = self.book.notes.remove(i);
            self.save();
            self.say(Said::Deleted(i, note));
        }
    }

    fn undo(&mut self) {
        if let Some(Notice { said: Said::Deleted(at, note), .. }) = self.notice.take() {
            self.book.notes.insert(at.min(self.book.notes.len()), note);
            self.save();
        }
    }

    // ------------------------------------------------------------ the list

    /// The notes that are shown, newest first: those whose text holds what is searched.
    fn bars(&self) -> Vec<Bar> {
        let f = &self.fonts;
        let find = self.search.trim().to_lowercase();
        // (a note just begun is not in the list until it says something)
        let begun = match self.page {
            Page::Edit(i) if self.book.notes[i].2.is_empty() => Some(i),
            _ => None,
        };
        let mut order: Vec<usize> = (0..self.book.notes.len())
            .filter(|&i| Some(i) != begun && (find.is_empty() || self.book.notes[i].2.to_lowercase().contains(&find)))
            .collect();
        order.sort_by_key(|&i| std::cmp::Reverse(self.book.notes[i].1));
        let caption = parts::caption_style();
        let inner = FULL - 2.0 * layout::PAD_LG;
        let studio = studio_on();
        order
            .into_iter()
            .map(|index| {
                let (made, _, text) = &self.book.notes[index];
                let (first, rest) = text.split_once('\n').unwrap_or((text, ""));
                let rest = rest.split_whitespace().collect::<Vec<_>>().join(" ");
                if studio {
                    // one line under the name, cut with an ellipsis where it runs out of room
                    let room = studio::W - ROW_IN - ROW_END;
                    let more = if rest.is_empty() { Vec::new() } else { vec![f.fit(fp::studio::text_style(), &rest, room)] };
                    return Bar { index, first: if first.trim().is_empty() { "Empty".into() } else { first.to_string() }, day: when(*made), height: ROW_H, more };
                }
                let mut more = if rest.is_empty() { Vec::new() } else { parts::wrap(f, caption, &rest, inner) };
                if more.len() > MORE_LINES {
                    let tail = more.split_off(MORE_LINES - 1).join(" ");
                    more.push(f.fit(caption, &tail, inner));
                }
                let under = if more.is_empty() { 0.0 } else { space::S4 + more.len() as f32 * caption.line };
                Bar {
                    index,
                    first: if first.trim().is_empty() { "Empty".into() } else { first.to_string() },
                    day: when(*made),
                    height: 2.0 * layout::PAD + fp::t().heading.line + under,
                    more,
                }
            })
            .collect()
    }

    /// How high the list is with what stands under it in its window.
    fn list_height(bars: &[Bar]) -> f32 {
        let rows: f32 = bars.iter().map(|b| b.height).sum();
        rows + bars.len().saturating_sub(1) as f32 * layout::SEAM + space::S24 + layout::STACK_LG
    }

    /// How far the list can be scrolled, and how far the note in hand.
    fn most_scroll(&self) -> f32 {
        let (top, foot) = self.frame(self.typing && self.page == Page::List).window;
        (Self::list_height(&self.bars()) - (foot - top)).max(0.0)
    }

    /// The window of what scrolls on this page, and how far it scrolls at most.
    fn flow_range(&self) -> (f32, f32) {
        match self.page {
            Page::List => {
                let (top, foot) = self.frame(self.typing).window;
                (foot - top, self.most_scroll())
            }
            Page::Edit(_) => {
                let (_, top, foot) = page(self.up());
                (foot - top, self.most_text_scroll())
            }
        }
    }

    /// The page takes where the moving list stands now.
    fn take_flow(&mut self) {
        let at = self.flow.offset();
        match self.page {
            Page::List => self.scroll = at,
            Page::Edit(_) => self.text_scroll = at,
        }
    }

    fn most_text_scroll(&self) -> f32 {
        let (_, top, foot) = page(self.up());
        (self.lines.len() as f32 * fp::t().heading.line - (foot - top)).max(0.0)
    }

    fn draw_bar(&self, cv: &mut Canvas, bar: &Bar, y: f32) {
        if studio_on() {
            self.draw_studio_bar(cv, bar, y);
            return;
        }
        let (f, bx) = (&self.fonts, fp::b());
        let (heading, fine, caption) = (fp::t().heading, fp::t().fine, parts::caption_style());
        let held = self.pressed == Some(Press::Bar(bar.index));
        fp::plate(cv, fp::bounds(layout::MARGIN, y, FULL, bar.height), if held { bx.key_pressed } else { bx.key });
        let (left, right) = (layout::MARGIN + layout::PAD_LG, layout::MARGIN + FULL - layout::PAD_LG);
        let top = y + layout::PAD;
        // the first line is the note's name; beside it, on the same baseline, the day it was made
        let room = right - left - space::S12 - f.width(fine, &bar.day);
        f.label(cv, heading, &f.fit(heading, &bar.first, room), left, top, bx.ink_1);
        f.label_end(cv, fine, &bar.day, right, top + baseline(f, heading) - baseline(f, fine), bx.ink_2);
        // under them how the note goes on
        for (n, line) in bar.more.iter().enumerate() {
            f.label(cv, caption, line, left, top + heading.line + space::S4 + n as f32 * caption.line, bx.ink_2);
        }
    }

    /// A note's row in Studio: its name and, at its end, the day; under them how it goes on.
    fn draw_studio_bar(&self, cv: &mut Canvas, bar: &Bar, y: f32) {
        let f = &self.fonts;
        let held = self.pressed == Some(Press::Bar(bar.index));
        fp::studio::tile(cv, studio::X, y, studio::W, bar.height, if held { fp::studio::PRESSED } else { fp::studio::TILE });
        let (left, right) = (studio::X + ROW_IN, studio::X + studio::W - ROW_END);
        let lines = if bar.more.is_empty() { 1.0 } else { 2.0 };
        let top = y + ((bar.height - 20.0 * lines - 2.0 * (lines - 1.0)) / 2.0).floor();
        let name = studio::row_style();
        let day = Style { size: 13.0, ..name };
        let room = right - left - space::S12 - f.width(day, &bar.day) - 4.0;
        f.label(cv, name, &f.fit(name, &bar.first, room), left, top, studio::INK);
        // (Studio sets the day as it is written: the month with its capital)
        let mut written = bar.day.clone();
        if let Some(at) = written.find(|c: char| c.is_ascii_alphabetic()).filter(|_| written.starts_with(|c: char| c.is_ascii_digit())) {
            written[at..at + 1].make_ascii_uppercase();
        }
        f.label_end(cv, day, &written, right, top, DAY);
        for (n, line) in bar.more.iter().enumerate() {
            f.label(cv, fp::studio::text_style(), line, left, top + 22.0 + n as f32 * 20.0, ON);
        }
    }

    /// The first screen. `typing`: the search field has the caret and the keyboard is up.
    fn draw_list(&mut self, cv: &mut Canvas, typing: bool) {
        parts::ground(cv);
        self.hits.clear();
        let at = self.frame(typing);
        let studio = studio_on();
        if studio {
            fp::studio::page(cv);
            self.fonts.label_mid(cv, studio::name_style(), "Notes", 0.0, W, studio::NAME_TOP, studio::INK);
            studio::search(cv, &self.fonts, at.search, "Search notes", &self.search);
            if typing {
                studio::caret(cv, &self.fonts, at.search, &self.search);
            }
            if !self.search.is_empty() {
                studio::clear_disc(cv, at.search);
            }
        } else {
            parts::title(cv, &self.fonts, "Notes", false);
            parts::search(cv, &self.fonts, layout::MARGIN, at.search, FULL, "Search notes", &self.search, typing);
        }
        let (top, foot) = at.window;
        let window = fp::bounds(layout::MARGIN, top, FULL, foot - top);
        // (9 Dec, evening, the scroll edge: faceplate 3b48da0) in Studio what scrolls runs on under
        // New note to the screen's bottom edge (never under the keyboard); touches stay in the window
        let shown = if studio && !typing { fp::bounds(layout::MARGIN, top, FULL, H - top) } else { window };
        let clip = cv.clip();
        cv.set_clip(clip.intersect(shown));
        let bars = self.bars();
        // the list stands at its offset on whole device pixels, its words moved with it
        // (diag-look: they stepped a logical pixel at a time against their bars)
        let off = fp::snap(self.scroll);
        let mut y = top - off;
        cv.shifted(-fp::px(off), |cv| {
            for bar in &bars {
                let plate = fp::bounds(layout::MARGIN, y, FULL, bar.height);
                if plate.touches(shown) {
                    self.draw_bar(cv, bar, y);
                }
                if plate.touches(window) {
                    self.hits.push((bar.index, plate.intersect(window)));
                }
                y += bar.height + layout::SEAM;
            }
        });
        // (9 Dec, the owner: "searching shows the Write … offer; it should just say No notes";
        // faceplate aa0385b) a search that finds nothing, and a list with no notes, say so; the
        // agent is not offered here. In Studio one centred line in the soft ink, 24 under the
        // window's top (`.nt-none`)
        if bars.is_empty() && studio {
            let style = fp::studio::text_style();
            fp::parts::one_line_mid(cv, &self.fonts, style, "No notes", layout::MARGIN, layout::MARGIN + FULL, top + NONE_BELOW - off, NONE_INK);
        } else if bars.is_empty() {
            // nothing here: one line, on the ground (round 17)
            let words = "No notes";
            let style = fp::t().readout_sm;
            let mut line = top;
            for part in parts::wrap(&self.fonts, style, words, FULL - 2.0 * layout::PAD) {
                self.fonts.label(cv, style, &part, layout::MARGIN + layout::PAD, line, fp::g().ink_1);
                line += style.line;
            }
        }
        self.swipe.draw(cv);
        if let Some(row) = self.swiped.filter(|_| self.swipe.committed().is_none()) {
            // a row that has been moved is cut by its own rounded rectangle (once it is being
            // deleted the red box fills it, and the rows under it close up through its place)
            let ground = fp::g().chassis | 0xff00_0000;
            for (right, bottom) in [(false, false), (true, false), (false, true), (true, true)] {
                let (x, y) = (if right { row.x1 - 1 } else { row.x0 }, if bottom { row.y1 - 1 } else { row.y0 });
                if window.contains(x, y) && cv.get(x, y) | 0xff00_0000 != ground {
                    round_corner(cv, row, right, bottom);
                }
            }
        }
        if studio {
            // in Studio the ground comes in under the pinned head once the list is scrolled, and
            // over the last of what runs on under the key, each only while something is under it
            cv.set_clip(clip);
            let (head, low) = fp::studio::edges(off, self.most_scroll());
            fp::studio::head_edge_at(cv, top, head);
            fp::studio::foot_edge(cv, if typing { foot } else { at.key.1 }, low);
            let (kx, ky, kw, kh) = at.key;
            studio::plus_key(cv, &self.fonts, kx, ky, kw, kh, "New note", self.tone(Press::New));
            return;
        }
        // what scrolls is cut round where the window cuts it, and by nothing else (round 27:
        // no blurred edge inside an application)
        let half = (foot - top) / 2.0;
        if self.scroll > 0.0 {
            cv.set_clip(clip.intersect(fp::bounds(layout::MARGIN, top, FULL, half)));
            parts::round_window(cv, layout::MARGIN, top, FULL, foot - top);
        }
        if y - layout::SEAM > foot {
            cv.set_clip(clip.intersect(fp::bounds(layout::MARGIN, top + half, FULL, foot - top - half)));
            parts::round_window(cv, layout::MARGIN, top, FULL, foot - top);
        }
        cv.set_clip(clip);
        parts::large_key_moving(cv, &self.fonts, at.key, "New note", "plus", Tone::Strong, self.pressed == Some(Press::New), self.travel(Press::New));
    }

    // ------------------------------------------------------------ one note

    fn relay(&mut self) {
        self.lines = match self.page {
            Page::Edit(i) => lay(&self.fonts, fp::t().heading, &self.book.notes[i].2, W - 2.0 * layout::INSET),
            Page::List => Vec::new(),
        };
    }

    /// Keep the caret, which stands at the end of the text, in view.
    fn follow_caret(&mut self) {
        self.text_scroll = self.most_text_scroll();
    }

    fn draw_note(&self, cv: &mut Canvas, i: usize, typing: bool) {
        let f = &self.fonts;
        parts::ground(cv);
        parts::back_moving(cv, self.pressed == Some(Press::Back), self.travel(Press::Back));
        let (x, y, _) = trash_key();
        parts::square_key_moving(cv, x, y, "trash", self.pressed == Some(Press::Trash), self.travel(Press::Trash));
        let (made, _, text) = &self.book.notes[i];
        let (day, top, foot) = page(if typing || self.keys.moving() { self.up() } else { 0.0 });
        f.label(cv, fp::t().fine, &format!("made {}", when(*made)), layout::INSET, day, fp::g().ink_2);
        let heading = fp::t().heading;
        let clip = cv.clip();
        cv.set_clip(clip.intersect(fp::bounds(0.0, top, W, foot - top)));
        if text.is_empty() {
            f.label(cv, heading, "Write", layout::INSET, top, fp::g().ink_4);
        }
        let mut caret = (layout::INSET, top);
        // the text stands at its offset on whole device pixels, its lines moved with it
        let off = fp::snap(self.text_scroll);
        cv.shifted(-fp::px(off), |cv| {
            for (n, &(from, to)) in self.lines.iter().enumerate() {
                let line = top + n as f32 * heading.line - off;
                let shown = &text[from.min(text.len())..to.min(text.len())];
                if line + heading.line > top && line < foot {
                    f.label(cv, heading, shown, layout::INSET, line, fp::g().ink_1);
                }
                caret = ((layout::INSET + f.width(heading, shown)).min(W - layout::INSET), line);
            }
        });
        if typing {
            // no line round the field: the caret alone says where the text goes on
            cv.fill(fp::bounds(caret.0, caret.1, size::STROKE_HAIR, heading.line), fp::g().accent);
        }
        cv.set_clip(clip);
    }

    // ------------------------------------------------------------ the notice

    /// The notice (`parts::notice`, round 18): a box in the tone of a pressed box, the words,
    /// and a key when something can be had back. Returns the plate and the key, in logical
    /// pixels: (x, y, width, height) each.
    fn notice_boxes(&self) -> Option<((f32, f32, f32, f32), Option<(f32, f32, f32, f32)>)> {
        let notice = self.notice.as_ref()?;
        let (words, key) = self.notice_words()?;
        let rest = parts::NOTICE_TOP;
        // it drops in from above the screen and leaves the same way
        let y = rest - (1.0 - notice.drop.value) * (rest + parts::NOTICE_HIGH);
        Some(parts::notice_frames(&self.fonts, words, "", key, y))
    }

    fn notice_words(&self) -> Option<(&'static str, Option<&'static str>)> {
        Some(match self.notice.as_ref()?.said {
            Said::Deleted(..) => ("Note deleted", Some("Undo")),
            Said::Failed => ("Couldn’t save this change", None),
        })
    }

    fn draw_notice(&self, cv: &mut Canvas) {
        let (Some(((_, y, _, _), _)), Some((words, key))) = (self.notice_boxes(), self.notice_words()) else { return };
        parts::notice(cv, &self.fonts, words, "", key, self.pressed == Some(Press::Undo), y);
    }

    fn undo_hit(&self, x: f32, y: f32) -> bool {
        self.notice_boxes().and_then(|(plate, key)| key.map(|_| plate)).is_some_and(|(px, py, pw, ph)| {
            // the whole plate is the target of its one key
            x >= px && x < px + pw && y >= py && y < py + ph.max(size::TARGET)
        })
    }

    // ------------------------------------------------------------ drawing

    fn draw_page(&mut self, cv: &mut Canvas) {
        match self.page {
            Page::List => self.draw_list(cv, self.typing),
            Page::Edit(i) => self.draw_note(cv, i, self.typing),
        }
        if self.typing || self.keys.moving() {
            self.keys.draw(cv, &self.legacy);
        } else {
            fp::home_indicator(cv);
        }
    }

    /// Start the keyboard's rise or fall the moment the field is taken or left (also from
    /// draw, so the first frame never shows it standing before it rises).
    fn sync_keyboard(&mut self) -> bool {
        if self.typing == self.kb_on {
            return false;
        }
        if self.typing { self.keys.show() } else { self.keys.hide() }
        self.kb_on = self.typing;
        true
    }

    /// While only the keyboard moves (it rises or falls, and the key and the foot of the
    /// list or the note follow it), only the part of the screen from the highest foot of this
    /// frame and the last one down to the bottom changes: that part is drawn and shown, not
    /// the whole screen. None: draw everything.
    fn keyboard_damage(&mut self) -> Option<violet::Rect> {
        let foot = match self.page {
            Page::List => self.frame(self.typing).window.1,
            Page::Edit(_) => page(self.up()).2,
        };
        let was = self.drawn_foot.replace(foot);
        let alone = self.keys.moving() && self.pane.is_none() && self.notice.is_none() && !self.swipe.animating() && !self.flow.moving() && self.down.is_none() && !self.presses.moving();
        let was = was.filter(|_| alone)?;
        // (from a little above, for the caret and the last line's descenders)
        let top = fp::px(was.min(foot) - fp::t().heading.line).max(0);
        Some(violet::Rect::new(0, top, violet::W as i32, violet::H as i32))
    }

    fn draw(&mut self, cv: &mut Canvas) {
        self.sync_keyboard();
        self.aim_key();
        if self.pressed.is_none() {
            // a key let go on a screen that has gone (New note, Back, Trash) comes back there
            // too, so it is not still down when that screen is seen again
            self.presses.let_go();
        }
        if let Some(pane) = self.pane.take() {
            // the list, and over it the note as far as it has come in from the right
            self.draw_list(cv, false);
            fp::home_indicator(cv);
            let off = (fp::px(pane.at.value).max(0) as usize).min(cv.w);
            // what lies under gives way: it moves the other way by 0.3 of the note's travel
            // (round 21's push)
            let shift = ((cv.w - off) as f32 * fp::interactions::push::UNDER).round() as usize;
            // (9 Dec) dimmed, with the note's shadow, as iOS (fp::back::Shade): the list is
            // drawn anew each frame, so it is shaded once
            let shade = fp::back::Shade::new(off, cv.w);
            for row in 0..cv.h.min(pane.shot.h) {
                let (to, from) = (row * cv.w, row * pane.shot.w);
                if shift > 0 {
                    cv.px.copy_within(to + shift..to + shift + off, to);
                }
                shade.row(&mut cv.px[to..to + off]);
                cv.px[to + off..to + cv.w].copy_from_slice(&pane.shot.px[from..from + cv.w - off]);
            }
            self.pane = Some(pane);
        } else {
            self.draw_page(cv);
        }
        self.draw_notice(cv);
    }

    /// The note as it stands, for the pane that carries it.
    fn shot(&self, i: usize, typing: bool) -> Canvas {
        let mut shot = Canvas::new(violet::W, violet::H);
        self.shot_into(&mut shot, i, typing);
        shot
    }

    /// The same, into a canvas already made (the edge's spare, so the first frame of a
    /// back-swipe neither allocates nor draws the note).
    fn shot_into(&self, shot: &mut Canvas, i: usize, typing: bool) {
        self.draw_note(shot, i, typing);
        if typing {
            self.keys.draw(shot, &self.legacy);
        } else {
            fp::home_indicator(shot);
        }
    }

    // ------------------------------------------------------------ moving between the two

    /// Open a note: it arrives from the right; the keyboard comes once it is there.
    fn open(&mut self, i: usize) {
        self.page = Page::Edit(i);
        self.typing = false;
        self.pressed = None;
        self.text_scroll = 0.0;
        self.swipe.clear();
        self.swiped = None;
        self.keys = Keyboard::with_action("return");
        self.relay();
        let mut shot = self.spare.take().unwrap_or_else(|| Canvas::new(violet::W, violet::H));
        self.shot_into(&mut shot, i, false);
        let mut at = Glide::at(W);
        at.to(0.0, true, 0.0, Instant::now());
        self.pane = Some(Pane::new(shot, at, Way::In));
    }

    fn write_new(&mut self) {
        let now = violet::time::now_utc();
        self.book.notes.push((now, now, String::new()));
        self.search.clear();
        self.open(self.book.notes.len() - 1);
    }

    /// Leave the note for the list, with the speed of the finger that drew it back if one
    /// did. It leaves to the right. A note left empty is thrown away.
    fn close(&mut self, velocity: f32) {
        let Page::Edit(i) = self.page else { return };
        let mut pane = self.pane.take().unwrap_or_else(|| {
            let shot = self.shot(i, self.typing);
            Pane::new(shot, Glide::at(0.0), Way::Out)
        });
        pane.way = Way::Out;
        pane.held = false;
        pane.at.to(W, false, velocity, Instant::now());
        if self.book.notes[i].2.trim().is_empty() {
            self.book.notes.remove(i);
        }
        self.save();
        self.page = Page::List;
        self.typing = false;
        self.pressed = None;
        self.text_scroll = 0.0;
        self.keys = Keyboard::with_action("search");
        self.relay();
        self.scroll = self.scroll.min(self.most_scroll());
        self.pane = Some(pane);
    }

    /// The delete key of a note: the note leaves, is deleted, and can be had back.
    fn delete_open(&mut self) {
        let Page::Edit(i) = self.page else { return };
        let empty = self.book.notes[i].2.trim().is_empty();
        self.close(0.0);
        if !empty {
            self.erase(i);
        }
    }

    // ------------------------------------------------------------ time

    /// Move what is moving. True when the screen needs drawing.
    fn step(&mut self) -> bool {
        // everything is brought to the instant of the frame to be drawn, on the panel's grid
        // (diag-perf M1), not to the moment the loop woke
        let now = violet::frame::time();
        let mut dirty = false;
        if self.swipe.animating() {
            if let Some(i) = self.swipe.advance() {
                self.swiped = None;
                self.erase(i);
            }
            dirty = true;
        }
        let mut landed = None;
        if let Some(pane) = self.pane.as_mut().filter(|p| !p.held) {
            pane.at.advance(now);
            dirty = true;
            if !pane.at.moving() {
                landed = Some(pane.way);
            }
        }
        if let Some(way) = landed {
            if let Some(pane) = self.pane.take() {
                self.spare = Some(pane.shot);
            }
            if way == Way::In {
                // the field takes the caret and the keyboard comes up
                self.typing = true;
                self.follow_caret();
            }
        }
        // the keyboard rises and falls by itself; the key and the layers that end at it follow
        dirty |= self.sync_keyboard();
        if self.flow.moving() && self.down.is_none() {
            self.flow.step(now);
            self.take_flow();
            dirty = true;
        }
        if self.keys.moving() {
            self.keys.advance(now);
            dirty = true;
        }
        if let Some(notice) = self.notice.as_mut() {
            if !notice.leaving && notice.since.elapsed() >= NOTICE {
                notice.leaving = true;
                notice.drop.to(0.0, false, 0.0, now);
            }
            if notice.drop.moving() {
                notice.drop.advance(now);
                dirty = true;
            }
            if notice.leaving && !notice.drop.moving() {
                self.notice = None;
                dirty = true;
            }
        }
        if self.typing {
            let (keys, redraw) = self.keys.tick();
            dirty |= redraw || !keys.is_empty();
            for key in keys {
                self.input(key);
            }
        }
        // a key on its way down or back (drawn where its spring has it)
        dirty |= self.presses.moving();
        dirty
    }

    /// How long nothing needs doing. None: until something is touched. Zero while something
    /// moves: the loop then draws when the next frame is due (`frame::due`, asked once a frame).
    fn wait(&self) -> Option<Duration> {
        let moving = self.swipe.animating()
            || self.keys.moving()
            || self.flow.moving()
            || self.typing != self.kb_on
            || self.pane.as_ref().is_some_and(|p| !p.held)
            || self.notice.as_ref().is_some_and(|n| n.drop.moving())
            || self.presses.moving();
        if moving {
            return Some(Duration::ZERO);
        }
        let now = Instant::now();
        let notice = self.notice.as_ref().filter(|n| !n.leaving).map(|n| (n.since + NOTICE).saturating_duration_since(now));
        let keys = self.keys.next_tick().filter(|_| self.typing).map(|at| at.saturating_duration_since(now));
        [notice, keys].into_iter().flatten().min()
    }

    // ------------------------------------------------------------ keys

    fn input(&mut self, k: Key) {
        if self.keys.emoji_search_input(k) { return; }
        match self.page {
            Page::Edit(i) => {
                let note = &mut self.book.notes[i];
                if k == Key::Go {
                    if note.2.len() >= NOTE_MAX {
                        return;
                    }
                    note.2.push('\n');
                } else if !self.keys.press(k, &mut note.2, NOTE_MAX) {
                    return;
                }
                note.1 = violet::time::now_utc();
                self.save();
                self.relay();
                self.follow_caret();
            }
            Page::List => {
                if k == Key::Go {
                    self.typing = false
                } else {
                    self.keys.press(k, &mut self.search, SEARCH_MAX);
                }
                self.scroll = 0.0;
            }
        }
    }

    // ------------------------------------------------------------ touch

    fn press_at(&self, x: f32, y: f32) -> Option<Press> {
        if self.undo_hit(x, y) {
            return Some(Press::Undo);
        }
        match self.page {
            Page::List => {
                let (kx, ky, kw, kh) = self.frame(self.typing).key;
                if x >= kx && x < kx + kw && y >= ky && y < ky + kh {
                    return Some(Press::New);
                }
                self.hits.iter().find(|(_, r)| r.contains(fp::px(x), fp::px(y))).map(|(i, _)| Press::Bar(*i))
            }
            Page::Edit(_) if parts::back_hit(x, y) => Some(Press::Back),
            Page::Edit(_) if trash_hit(x, y) => Some(Press::Trash),
            Page::Edit(_) => None,
        }
    }

    /// A touch that stayed where it fell: `what` was under it when it came down.
    fn tap(&mut self, what: Option<Press>, x: f32, y: f32) {
        match what {
            Some(Press::Undo) => self.undo(),
            Some(Press::New) => {
                // notes.js: a new note is felt as it is made
                fp::feel::haptic("press");
                self.write_new()
            }
            Some(Press::Bar(i)) => self.open(i),
            Some(Press::Back) => self.close(0.0),
            Some(Press::Trash) => self.delete_open(),
            None if self.page == Page::List => {
                let field = self.frame(self.typing).search;
                if y >= field && y < field + field_h() {
                    let clear = if studio_on() { x >= studio::X + studio::W - 48.0 } else { parts::search_clear_hit(x, layout::MARGIN, FULL) };
                    if !self.search.is_empty() && clear {
                        self.search.clear();
                    }
                    if !self.typing {
                        self.keys = Keyboard::with_action("search");
                    }
                    self.typing = true;
                } else {
                    // a touch beside the field takes the caret out of it
                    self.typing = false;
                }
                self.scroll = self.scroll.min(self.most_scroll());
            }
            // a touch on the note puts the caret in it
            None => {
                self.typing = true;
                self.follow_caret();
            }
        }
    }


    /// A touch. True when the screen needs drawing.
    fn touch(&mut self, kind: u16, px: i32, py: i32) -> bool {
        use device::{TOUCH_DOWN, TOUCH_MOVE, TOUCH_UP};
        // A note on its way is never landed by a touch (os/pane.js): it glides on, and the
        // touch is answered by the page it is going to. A finger on its grip, the strip at its
        // left edge (a tenth of the width, 36 px: fp::back::edge), catches it where it is; the
        // finger then carries it, and lets it go with its own speed. (Only a note arriving or coming back: one leaving is the list's.)
        let stamp = fp::scroll::stamp(self.stamp, Instant::now());
        if kind == TOUCH_DOWN {
            self.spare_ready = false;
            let (x, y) = (px as f32 / fp::SCALE, py as f32 / fp::SCALE);
            if let (Some(pane), Page::Edit(_)) = (self.pane.as_mut(), self.page) {
                if !pane.held && pane.way != Way::Out && y >= TOP && x >= pane.at.value && x < pane.at.value + fp::back::edge() {
                    pane.at.set(pane.at.value);
                    pane.held = true;
                    pane.start = pane.at.value;
                    pane.ox = None;
                    pane.trail.start(stamp, x, y);
                    self.pressed = None;
                    self.down = Some(Down { x, y, scroll: self.text_scroll, moved: false, scrolling: false, edge: true });
                    return true;
                }
            }
        }
        if !self.typing {
            self.on_keys = false;
        }
        // a touch that begins on the keyboard is the keyboard's until it lifts
        if self.typing && self.pane.is_none() && (self.on_keys || (kind == TOUCH_DOWN && py >= keyboard::TOP)) {
            self.on_keys = kind != TOUCH_UP;
            let context = match self.page {
                Page::Edit(i) => self.book.notes[i].2.clone(),
                Page::List => self.search.clone(),
            };
            for key in self.keys.touch(kind, px, py, &context) {
                self.input(key);
            }
            return true;
        }
        let (x, y) = (px as f32 / fp::SCALE, py as f32 / fp::SCALE);
        match kind {
            TOUCH_DOWN => {
                self.pressed = self.press_at(x, y);
                let edge = matches!(self.page, Page::Edit(_)) && x < fp::back::edge() && y >= TOP;
                let scroll = if self.page == Page::List { self.scroll } else { self.text_scroll };
                // a list that is still moving is caught where it is; that touch presses nothing
                let (view, most) = self.flow_range();
                self.flow.resize(view, most);
                if !self.flow.moving() {
                    self.flow.set(scroll);
                }
                let caught = self.flow.down(y, fp::scroll::stamp(self.stamp, Instant::now()), Instant::now());
                self.down = Some(Down { x, y, scroll, moved: caught, scrolling: false, edge });
                if caught {
                    self.pressed = None;
                    self.swiped = None;
                    return true;
                }
                // New note (strong) and the square keys of a note are felt as they go down
                if let Some(feel) = key_feel(self.pressed) {
                    fp::feel::haptic(feel);
                }
                if self.page == Page::List && self.pressed != Some(Press::Undo) {
                    let (top, foot) = self.frame(self.typing).window;
                    let target = self.hits.iter().copied().find(|(_, r)| y >= top && y < foot && r.contains(px, py));
                    self.swiped = target.map(|(_, r)| r);
                    self.swipe.begin(target, px, py, stamp);
                }
                if let (true, Page::Edit(i), None) = (edge, self.page, self.pane.as_ref()) {
                    // the note the edge may draw back is drawn now, while nothing moves, as it
                    // will look once the drag takes the press away
                    let mut spare = self.spare.take().unwrap_or_else(|| Canvas::new(violet::W, violet::H));
                    let pressed = self.pressed.take();
                    self.shot_into(&mut spare, i, self.typing);
                    self.pressed = pressed;
                    self.spare = Some(spare);
                    self.spare_ready = true;
                }
                true
            }
            TOUCH_MOVE => {
                let Some(down) = self.down.as_mut() else { return false };
                let (dx, dy) = (x - down.x, y - down.y);
                if !down.moved && dx.hypot(dy) > gesture::SLOP {
                    down.moved = true;
                    self.pressed = None;
                }
                let (moved, edge, scrolling, began, from) = (down.moved, down.edge, down.scrolling, down.y, down.scroll);
                if let Some(pane) = self.pane.as_mut().filter(|p| p.held) {
                    // drawn back by the finger one to one from where it was taken, the slop
                    // taken out; the wrong way it resists
                    pane.trail.add(stamp, x, y);
                    if !moved {
                        return true;
                    }
                    let ox = *pane.ox.get_or_insert(dx.signum() * gesture::SLOP.min(dx.abs()));
                    let v = pane.start + dx - ox;
                    pane.at.set(if v < 0.0 { rubberband(v, W) } else { v });
                    return true;
                }
                if let (true, true, Page::Edit(i), true) = (edge, moved && dx > 0.0 && dx.abs() > dy.abs(), self.page, self.pane.is_none()) {
                    let shot = match (self.spare.take(), std::mem::take(&mut self.spare_ready)) {
                        // drawn on the touch-down: the first frame is only put together
                        (Some(shot), true) => shot,
                        // (a picture from before, a note that landed under the finger: drawn
                        // again as the note stands now)
                        (Some(mut shot), false) => {
                            self.shot_into(&mut shot, i, self.typing);
                            shot
                        }
                        (None, _) => self.shot(i, self.typing),
                    };
                    let ox = gesture::SLOP.min(dx);
                    let mut pane = Pane::new(shot, Glide::at(dx - ox), Way::Back);
                    pane.held = true;
                    pane.ox = Some(ox);
                    pane.trail.start(stamp, x, y);
                    self.pane = Some(pane);
                    return true;
                }
                if self.page == Page::List && self.swipe.follow(px, py, stamp) {
                    self.pressed = None;
                    return true;
                }
                if moved && (scrolling || dy.abs() > dx.abs()) {
                    // the list under its pinned head, or a long note, follows the finger
                    let within = match self.page {
                        Page::List => {
                            let (top, foot) = self.frame(self.typing).window;
                            began >= top && began < foot
                        }
                        Page::Edit(_) => began >= page(self.up()).1,
                    };
                    if within {
                        if let Some(down) = self.down.as_mut() {
                            down.scrolling = true;
                        }
                        self.swiped = None;
                        let _ = (from, dy);
                        self.flow.moved(y, fp::scroll::stamp(self.stamp, Instant::now()));
                        self.take_flow();
                    }
                }
                true
            }
            TOUCH_UP => {
                let Some(down) = self.down.take() else { return false };
                let held = self.pressed.take();
                if down.scrolling {
                    // let go: the list goes on, or springs back from past an end
                    self.flow.up(fp::scroll::stamp(self.stamp, Instant::now()), Instant::now());
                    self.take_flow();
                }
                if let Some(pane) = self.pane.as_mut().filter(|p| p.held) {
                    pane.held = false;
                    if !down.moved {
                        // caught and let go without moving it: it goes on to its place
                        pane.at.to(0.0, pane.way == Way::In, 0.0, Instant::now());
                        return true;
                    }
                    // (9 Dec) iOS's rule decides (faceplate interactions.swipeBack, fp::back):
                    // where it is + 0.35 s of its speed and acceleration past half the width
                    pane.trail.add(stamp, x, y);
                    let (leaves, speed) = fp::back::release(&pane.trail, pane.at.value / W, W);
                    if leaves {
                        // let go far enough: the page goes (pane.js)
                        fp::feel::haptic("tick");
                        self.close(speed);
                    } else {
                        pane.way = Way::Back;
                        pane.at.to(0.0, true, speed, Instant::now());
                    }
                    return true;
                }
                let swiped = self.page == Page::List && self.swipe.release(px, py, stamp);
                if !swiped && !down.moved {
                    self.tap(held, x, y);
                }
                true
            }
            _ => false,
        }
    }

    /// The application left the front in the middle of something: let go of it.
    fn let_go(&mut self) {
        self.down = None;
        self.pressed = None;
        // (a key held as it went is at rest when the screen is seen again, not springing up)
        self.presses.clear();
        self.on_keys = false;
        self.keys.cancel_emoji_touch();
        if let Some(i) = self.swipe.committed() {
            self.erase(i);
        }
        self.swipe.clear();
        self.swiped = None;
        if let Some(pane) = self.pane.as_mut().filter(|p| p.held) {
            pane.held = false;
            pane.at.to(0.0, true, 0.0, Instant::now());
        }
    }
}

fn main() {
    let mut screen = Screen::open().expect("display");
    let mut cv = screen.canvas();
    let input = violet::events().expect("input");
    let mut notes = match Book::load(BASE) {
        Ok(book) => Notes::new(book, BASE),
        Err(_) => {
            parts::ground(&mut cv);
            Typography::load().label(&mut cv, fp::t().body, "Unable to read saved notes", layout::INSET, parts::title_top(false), fp::g().ink_1);
            screen.show_all(&cv);
            for _ in input {}
            return;
        }
    };
    notes.draw(&mut cv);
    screen.show_all(&cv);
    println!("notes: ready");
    // a frame that is wanted before it is due waits for it: frames are drawn on the panel's
    // grid, once a frame, however fast the events come (perf-4's pattern)
    let mut pending: Option<Duration> = None;
    loop {
        let mut next = match pending.or_else(|| notes.wait()) {
            Some(timeout) => match input.recv_timeout(timeout) {
                Ok(e) => Some(e),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return,
            },
            None => match input.recv() {
                Ok(e) => Some(e),
                Err(_) => return,
            },
        };
        let mut dirty = notes.step() || pending.is_some();
        pending = None;
        // handle everything that queued up, then draw once
        while let Some(e) = next {
            if e.kind == device::LIFECYCLE {
                notes.let_go();
                if e.focus_gained() {
                    // a setting of Appearance may have changed while another application was in front
                    if fp::refresh() {
                        notes.relay();
                        notes.scroll = notes.scroll.min(notes.most_scroll());
                        notes.text_scroll = notes.text_scroll.min(notes.most_text_scroll());
                        if let (Some(_), Page::Edit(i)) = (notes.pane.as_ref(), notes.page) {
                            let shot = notes.shot(i, false);
                            if let Some(pane) = notes.pane.as_mut() {
                                pane.shot = shot;
                            }
                        }
                    }
                    dirty = true;
                }
            } else if matches!(e.kind, device::TOUCH_DOWN | device::TOUCH_MOVE | device::TOUCH_UP) {
                notes.stamp = e.t_us;
                dirty |= notes.touch(e.kind, e.x, e.y);
            } else if let Some(k) = keyboard::from_event(&e) {
                if notes.typing {
                    notes.input(k);
                    dirty = true;
                }
            }
            next = input.try_recv().ok();
        }
        if dirty {
            let due = violet::frame::due();
            if !due.is_zero() {
                pending = Some(due);
                continue;
            }
            match notes.keyboard_damage() {
                Some(r) => {
                    let clip = cv.clip();
                    cv.set_clip(r);
                    notes.draw(&mut cv);
                    cv.set_clip(clip);
                    screen.show(&cv, r);
                }
                None => {
                    notes.draw(&mut cv);
                    screen.show_all(&cv);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Mutex, MutexGuard};
    use violet::faceplate::look::{settings_from, wear};

    /// The look is one for the whole process: a test that wears one holds this meanwhile.
    static LOOK: Mutex<()> = Mutex::new(());
    fn dressed(pairs: &[(&str, &str)]) -> MutexGuard<'static, ()> {
        let guard = LOOK.lock().unwrap_or_else(|e| e.into_inner());
        wear(settings_from(pairs));
        guard
    }

    /// Notes on a first start, saving into a folder of their own that goes with them.
    struct Fresh(Notes, std::path::PathBuf);
    impl std::ops::Deref for Fresh {
        type Target = Notes;
        fn deref(&self) -> &Notes {
            &self.0
        }
    }
    impl std::ops::DerefMut for Fresh {
        fn deref_mut(&mut self) -> &mut Notes {
            &mut self.0
        }
    }
    impl Drop for Fresh {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.1);
        }
    }

    fn fresh(name: &str) -> Fresh {
        let dir = std::env::temp_dir().join(format!("faceplate-notes-test-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let base = dir.join("notes").to_string_lossy().into_owned();
        Fresh(Notes::new(Book::load(&base).unwrap(), &base), dir)
    }

    #[test]
    fn a_first_start_shows_the_notes_of_the_reference() {
        let _look = dressed(&[]);
        let notes = fresh("sample");
        let bars = notes.bars();
        let firsts: Vec<&str> = bars.iter().map(|b| b.first.as_str()).collect();
        assert_eq!(firsts, ["Water", "Radio", "Tape for Sunday"]);
        // one line of how it goes on, cut where it runs out of room (notes.js `.clip`)
        assert_eq!(bars[0].more.len(), 1);
        assert!(bars[0].more[0].starts_with("Pump behind the school works again. Bring the bl") && bars[0].more[0].ends_with('\u{2026}'), "{:?}", bars[0].more);
        assert_eq!(bars[1].more, ["News on 102.4 at seven and at nineteen."]);
        assert_eq!(bars[2].more, ["Side A, Grey room, Line out"]);
        // five hours, two days and six days old, as the reference seeds them
        let now = violet::time::now_utc();
        let ages: Vec<i64> = notes.book.notes.iter().map(|n| (now - n.0 + 30) / 60).collect();
        assert_eq!(ages, [300, 2880, 8640]);
        assert_eq!(bars[1].day, when(now - 2 * 86400));
    }

    /// handoff/screens/notes.json (Round 23): the head is pinned, the bars follow in the window.
    #[test]
    fn the_first_screen_measures_as_the_reference_does() {
        // (the system's own form; Studio's is `studio_s_first_page_stands_where_owner_notes_measures_it`)
        let _look = dressed(&[("form", "faceplate"), ("look", "Faceplate"), ("theme", "ivory")]);
        let notes = fresh("measures");
        let at = frame(0.0, key_height(0.0));
        assert_eq!(at, Frame { search: 98.0, window: (162.0, 703.0), key: (12.0, 707.0, 336.0, 81.0) });
        // every bar 66, a note that goes on for long one line too (notes.json: 162, 232, 302)
        let heights: Vec<f32> = notes.bars().iter().map(|b| b.height).collect();
        assert_eq!(heights, [66.0, 66.0, 66.0]);
        // the day stands on the baseline of the first line: 7 lower in small type (8 Dec: Inter's)
        let f = &notes.fonts;
        assert_eq!(baseline(f, fp::t().heading) - baseline(f, fp::t().fine), 7.0);
        // one note: its day 16 under the bar of the back key, its text 16 under that
        assert_eq!(page(0.0), (100.0, 128.0, 764.0));
        assert_eq!(trash_key(), (316.0, 44.0, 32.0));
        assert!(trash_hit(330.0, 60.0) && !trash_hit(180.0, 60.0) && !trash_hit(330.0, 120.0));
    }

    /// New note is a strong key: felt as it goes down (fp-button), and again as the note is
    /// made (notes.js); the bars of the list are not keys and give nothing.
    #[test]
    fn new_note_is_felt_as_it_goes_down_and_as_the_note_is_made() {
        let _look = dressed(&[]);
        let mut notes = fresh("feel");
        let (kx, ky, kw, kh) = frame(0.0, key_height(0.0)).key;
        let (x, y) = (fp::px(kx + kw / 2.0), fp::px(ky + kh / 2.0));
        fp::feel::record(true);
        notes.touch(device::TOUCH_DOWN, x, y);
        assert_eq!(notes.pressed, Some(Press::New), "pressed on the frame it goes down");
        assert_eq!(fp::feel::take(), ["press"]);
        notes.touch(device::TOUCH_UP, x, y);
        assert_eq!(fp::feel::take(), ["press"]);
        assert_eq!(key_feel(Some(Press::Bar(0))), None);
        assert_eq!(key_feel(Some(Press::Trash)), Some("press"));
        fp::feel::record(false);
    }

    /// A key goes down on the spring `press` (not 2 px in one frame), frames run while it moves,
    /// and once it is back at rest the screen asks for none.
    #[test]
    fn a_key_goes_down_and_back_on_its_spring_and_then_the_screen_rests() {
        let _look = dressed(&[]);
        let mut notes = fresh("press");
        let mut cv = Canvas::new(violet::W, violet::H);
        notes.draw(&mut cv);
        notes.step();
        assert_eq!(notes.wait(), None, "nothing moves before the touch");
        let (kx, ky, kw, kh) = frame(0.0, key_height(0.0)).key;
        let (x, y) = (fp::px(kx + kw / 2.0), fp::px(ky + kh / 2.0));
        notes.touch(device::TOUCH_DOWN, x, y);
        notes.draw(&mut cv);
        assert!(notes.presses.moving() && notes.wait().is_some(), "frames run while it goes down");
        std::thread::sleep(Duration::from_millis(30));
        let part = notes.travel(Press::New);
        assert!(part > 0.0 && part < tokens::press::TRAVEL, "part of the way down: {part}");
        std::thread::sleep(Duration::from_millis(300));
        assert!((notes.travel(Press::New) - tokens::press::TRAVEL).abs() < 0.05);
        // the finger slides off: no tap, and the key comes back on its spring
        let off = y - fp::px(gesture::SLOP * 3.0);
        notes.touch(device::TOUCH_MOVE, x, off);
        assert_eq!(notes.pressed, None);
        notes.draw(&mut cv);
        assert!(notes.step() && notes.wait().is_some(), "frames run while it comes back");
        std::thread::sleep(Duration::from_millis(400));
        notes.touch(device::TOUCH_UP, x, off);
        assert!(!notes.step() && notes.wait().is_none(), "at rest it asks for no frames");
        assert_eq!(notes.travel(Press::New), 0.0);
    }

    /// New note held all the way down and let go opens a note: the list it stood on is no
    /// longer drawn, and it comes back all the same (it is not found still down, springing up,
    /// when the list is seen again). A key held as the application goes behind is at rest.
    #[test]
    fn a_key_let_go_as_its_screen_goes_is_not_found_down_on_the_way_back() {
        let _look = dressed(&[]);
        let mut notes = fresh("press-gone");
        let mut cv = Canvas::new(violet::W, violet::H);
        notes.draw(&mut cv);
        let (kx, ky, kw, kh) = frame(0.0, key_height(0.0)).key;
        let (x, y) = (fp::px(kx + kw / 2.0), fp::px(ky + kh / 2.0));
        notes.touch(device::TOUCH_DOWN, x, y);
        notes.draw(&mut cv);
        std::thread::sleep(Duration::from_millis(300));
        assert!(!notes.presses.moving(), "held all the way down");
        notes.touch(device::TOUCH_UP, x, y);
        assert!(matches!(notes.page, Page::Edit(_)), "a new note");
        notes.draw(&mut cv);
        assert!(notes.presses.moving() && notes.wait().is_some(), "New note comes back, unseen");
        std::thread::sleep(Duration::from_millis(400));
        assert!(!notes.presses.moving());
        assert_eq!(notes.travel(Press::New), 0.0, "at rest, not down");
        // the application goes behind with a finger on a key: at rest when it is seen again
        notes.touch(device::TOUCH_DOWN, fp::px(parts::BACK.0 + 8.0), fp::px(parts::BACK.1 + 8.0));
        assert_eq!(notes.pressed, Some(Press::Back));
        notes.draw(&mut cv);
        std::thread::sleep(Duration::from_millis(300));
        notes.let_go();
        assert!(!notes.presses.moving() && notes.travel(Press::Back) == 0.0);
    }

    #[test]
    fn losing_focus_cancels_a_held_emoji_delete() {
        let _look = dressed(&[]);
        let mut notes = fresh("emoji-delete-focus");
        let mut text = "Draft❤️".to_string();
        notes.keys.press(Key::Page(keyboard::Page::Emoji), &mut text, NOTE_MAX);
        let x = fp::px(343.0);
        let y = fp::px(H - fp::tokens::device::HANDSET.safe_bottom - 20.0);
        assert_eq!(notes.keys.touch(device::TOUCH_DOWN, x, y, &text), vec![Key::Back]);
        assert!(notes.keys.next_tick().is_some());

        notes.let_go();
        assert!(notes.keys.next_tick().is_none());
        assert!(notes.keys.tick().0.is_empty());
        assert!(notes.keys.touch(device::TOUCH_UP, x, y, &text).is_empty());
    }

    #[test]
    fn the_deck_rides_on_the_keyboard_and_a_compact_key_is_lower() {
        {
            let _look = dressed(&[]);
            let typing = frame(1.0, key_height(1.0));
            // the row gets low with its key: the key ends 8 above the keyboard (design, 2 December)
            assert_eq!(typing.key.1 + typing.key.3, H - keyboard::HEIGHT - 8.0);
            assert_eq!(typing.window.1, H - keyboard::HEIGHT - 8.0 - size::CONTROL_MD - layout::SEAM);
            assert_eq!(page(1.0).2, H - keyboard::HEIGHT - 8.0 - layout::STACK_LG);
            // half way up: the key's height and its place by the keyboard's own place, nothing else
            let half = frame(0.5, key_height(0.5));
            assert_eq!(half.key.3, 81.0 - (81.0 - 48.0) * 0.5);
            assert_eq!(half.key.1 + half.key.3, H - keyboard::HEIGHT * 0.5 - keyboard::foot(0.5));
        }
        // handoff/screens/home-compact-apps.json: 56 high, in the middle of its module
        let _look = dressed(&[("density", "compact")]);
        assert_eq!(frame(0.0, key_height(0.0)).key, (12.0, 719.5, 336.0, 56.0));
        assert_eq!(frame(0.0, key_height(0.0)).window, (162.0, 703.0));
    }

    /// Round 17, handoff/screens/notes-typing.json: over the keyboard the key is a control high.
    #[test]
    fn over_the_keyboard_the_large_key_is_a_control_high() {
        let _look = dressed(&[]);
        let mut notes = fresh("typing");
        // (handoff/screens/notes-typing.json, 2 December: the key 8 above the keyboard, at 512 then;
        // 9 Dec, the iPhone's keyboard (studio-port 5c9579f1) is lower, and the key with it)
        let over = H - keyboard::HEIGHT - 8.0 - 48.0;
        assert_eq!(frame(1.0, key_height(1.0)).key, (12.0, over, 336.0, 48.0));
        notes.typing = true;
        notes.keys.stand();
        assert_eq!(notes.frame(true).key, (12.0, over, 336.0, 48.0));
        // in a note the keyboard is up too, but the key is the list's: it keeps its own height
        notes.typing = false;
        notes.open(0);
        notes.pane = None;
        notes.typing = true;
        notes.keys.stand();
        assert_eq!(notes.frame(true).key.3, fp::look().key);
    }

    #[test]
    fn an_empty_list_says_so_in_one_line() {
        let _look = dressed(&[]);
        let mut notes = fresh("empty");
        let lines = |notes: &mut Notes| {
            let mut cv = Canvas::new(violet::W, violet::H);
            notes.draw(&mut cv);
            // rows of the window that carry print, counted in lines of the style
            let (top, foot) = notes.frame(false).window;
            let ground = fp::g().chassis | 0xff00_0000;
            let inked: Vec<i32> = (fp::px(top)..fp::px(foot)).filter(|&y| (0..violet::W as i32).any(|x| cv.get(x, y) | 0xff00_0000 != ground)).collect();
            (inked.len(), inked.last().map_or(0.0, |y| *y as f32 / fp::SCALE - top))
        };
        // (9 Dec, the owner) a search that finds nothing says so in the same one line, and offers
        // nothing: no bar that hands the words to the agent, nothing under a touch
        notes.search = "zz".into();
        let (rows, reach) = lines(&mut notes);
        assert!(rows > 0 && reach <= fp::t().readout_sm.line, "one line only: {reach}");
        assert_eq!(notes.press_at(180.0, notes.frame(false).window.0 + 10.0), None);
        notes.search.clear();
        notes.book.notes.clear();
        let (rows, reach) = lines(&mut notes);
        assert!(rows > 0 && reach <= fp::t().readout_sm.line, "one line only: {reach}");
    }

    /// (9 Dec, the owner: "searching shows the Write … offer; it should just say No notes";
    /// owner-notes-none) In Studio a search that finds nothing says "No notes", one line in the
    /// soft ink centred on the page, 24 under the window's top; nothing moves by itself.
    #[test]
    fn studio_s_search_that_finds_nothing_says_no_notes_centred() {
        let _look = dressed(&[("form", "studio"), ("look", "Studio"), ("theme", "studio")]);
        let mut notes = fresh("none");
        notes.search = "zebra".into();
        let mut cv = Canvas::new(violet::W, violet::H);
        notes.draw(&mut cv);
        let (top, foot) = notes.frame(false).window;
        let inked = |cv: &Canvas, x: i32, y: i32| cv.get(x, y) | 0xff00_0000 != 0xffff_ffff;
        let rows: Vec<i32> = (fp::px(top)..fp::px(foot)).filter(|&y| (0..violet::W as i32).any(|x| inked(&cv, x, y))).collect();
        let (first, last) = (rows[0] as f32 / fp::SCALE, *rows.last().unwrap() as f32 / fp::SCALE);
        assert!(first >= top + NONE_BELOW && last < top + NONE_BELOW + 20.0, "one line 24 under the top: {first}..{last}");
        let cols: Vec<i32> = (0..violet::W as i32).filter(|&x| rows.iter().any(|&y| inked(&cv, x, y))).collect();
        let (left, right) = (cols[0] as f32 / fp::SCALE, (*cols.last().unwrap() + 1) as f32 / fp::SCALE);
        assert!(((left + right) / 2.0 - 180.0).abs() < 1.5, "centred: {left}..{right}");
        let darkest = rows.iter().flat_map(|&y| cols.iter().map(move |&x| (x, y))).map(|(x, y)| cv.get(x, y) & 0xff).min().unwrap();
        assert_eq!(darkest, NONE_INK & 0xff, "in the soft ink");
        assert_eq!(notes.press_at(180.0, top + 30.0), None, "nothing to touch");
        assert_eq!(notes.wait(), None, "and nothing moves");
    }

    /// (8 Dec) Studio's first page (owner-notes): the field at 114, the rows 86 high from 182, the
    /// dark key 63 high, 12 over the foot (725: the one rule of every foot, 9 Dec).
    #[test]
    fn studio_s_first_page_stands_where_owner_notes_measures_it() {
        let _look = dressed(&[("form", "studio"), ("look", "Studio"), ("theme", "studio")]);
        let notes = fresh("studio");
        let at = frame(0.0, key_height(0.0));
        assert_eq!((at.search, at.window.0), (114.0, 182.0));
        assert_eq!(at.key, (12.0, 725.0, 336.0, 63.0));
        assert_eq!(at.window.1, 721.0, "the list ends 4 over the key");
        let heights: Vec<f32> = notes.bars().iter().map(|b| b.height).collect();
        assert_eq!(heights, [86.0, 86.0, 86.0]);
        // over the keyboard the key is a control high and the list still ends over it
        let up = frame(1.0, key_height(1.0));
        assert_eq!(up.key.3, size::CONTROL_MD);
        assert!(up.window.1 < up.key.1);
    }

    #[test]
    fn large_type_moves_the_head_and_raises_the_bars() {
        // handoff/screens/look-large-type-notes.json (Round 23): the field 108, the first bar 172
        let _look = dressed(&[("typeScale", "large"), ("form", "faceplate"), ("look", "Faceplate"), ("theme", "ivory")]);
        let notes = fresh("large");
        assert_eq!(frame(0.0, key_height(0.0)).search, 108.0);
        assert_eq!(frame(0.0, key_height(0.0)).window.0, 172.0);
        let heights: Vec<f32> = notes.bars().iter().map(|b| b.height).collect();
        assert_eq!(heights, [68.0, 68.0, 68.0]);
        // (8 Dec: 9 in Inter)
        assert_eq!(baseline(&notes.fonts, fp::t().heading) - baseline(&notes.fonts, fp::t().fine), 9.0);
    }

    #[test]
    fn a_note_is_laid_out_as_it_is_typed() {
        let _look = dressed(&[]);
        let f = Typography::load();
        let style = fp::t().heading;
        let text = "Water\nPump behind the school works again. Bring the blue canister.";
        let lines: Vec<&str> = lay(&f, style, text, 312.0).iter().map(|&(a, b)| &text[a..b]).collect();
        assert_eq!(lines, ["Water", "Pump behind the school works again. ", "Bring the blue canister."]);
        // every character is kept: a space at the end moves the caret, an empty line is a line
        let spaced = "a  b \n\nc";
        let lines: Vec<&str> = lay(&f, style, spaced, 312.0).iter().map(|&(a, b)| &spaced[a..b]).collect();
        assert_eq!(lines, ["a  b ", "", "c"]);
        assert_eq!(lay(&f, style, "", 312.0), [(0, 0)]);
        // a word wider than the line breaks inside it, and nothing is lost
        let long = "m".repeat(80);
        let parts = lay(&f, style, &long, 312.0);
        assert!(parts.len() > 1 && parts.iter().all(|&(a, b)| f.width(style, &long[a..b]) <= 312.0));
        assert_eq!(parts.iter().map(|&(a, b)| b - a).sum::<usize>(), long.len());
        let family = "👨‍👩‍👧‍👦";
        let emojis = family.repeat(4);
        let parts = lay(&f, style, &emojis, f.width(style, family) + 0.1);
        assert_eq!(parts.iter().map(|&(a, b)| &emojis[a..b]).collect::<Vec<_>>(), [family; 4]);
    }

    #[test]
    fn a_deleted_note_comes_back_where_it_stood() {
        let _look = dressed(&[]);
        let mut notes = fresh("undo");
        let before: Vec<String> = notes.book.notes.iter().map(|n| n.2.clone()).collect();
        notes.erase(1);
        assert_eq!(notes.book.notes.len(), 2);
        assert!(matches!(notes.notice.as_ref().map(|n| &n.said), Some(Said::Deleted(1, _))));
        // once it has dropped in it stands 12 under the band (round 18), in the middle, with its key
        notes.notice.as_mut().unwrap().drop.set(1.0);
        let ((x, y, w, _), key) = notes.notice_boxes().unwrap();
        assert!(key.is_some());
        assert_eq!(y, TOP + space::S12);
        assert!((x + w / 2.0 - W / 2.0).abs() < 0.01);
        assert!(notes.undo_hit(W / 2.0, y + 8.0));
        notes.undo();
        let after: Vec<String> = notes.book.notes.iter().map(|n| n.2.clone()).collect();
        assert_eq!(after, before);
        assert!(notes.notice.is_none());
        // and it was saved: a new start reads the same three notes
        assert_eq!(Book::load(&notes.base).unwrap().notes.len(), 3);
    }

    #[test]
    fn a_search_narrows_the_list_and_an_empty_note_is_thrown_away() {
        let _look = dressed(&[]);
        let mut notes = fresh("search");
        notes.search = "RADIO ".into();
        assert_eq!(notes.bars().iter().map(|b| b.index).collect::<Vec<_>>(), [1]);
        notes.search = "nothing says this".into();
        assert!(notes.bars().is_empty());
        notes.search.clear();
        // a new note is opened to be written in; left empty, it is gone again
        notes.write_new();
        assert_eq!((notes.page, notes.book.notes.len()), (Page::Edit(3), 4));
        assert_eq!(notes.bars().len(), 3, "a note just begun is not in the list yet");
        notes.pane = None;
        notes.typing = true;
        for ch in "Hi".chars() {
            notes.input(Key::Typed(ch));
        }
        notes.input(Key::Go);
        assert_eq!(notes.book.notes[3].2, "Hi\n");
        assert_eq!(notes.lines.len(), 2);
        for _ in 0..3 {
            notes.input(Key::Back);
        }
        notes.close(0.0);
        assert_eq!((notes.page, notes.book.notes.len(), notes.typing), (Page::List, 3, false));
    }

    #[test]
    fn the_delete_key_of_a_note_leaves_it_and_offers_it_back() {
        let _look = dressed(&[]);
        let mut notes = fresh("trash");
        notes.open(0);
        notes.pane = None;
        notes.delete_open();
        assert_eq!((notes.page, notes.book.notes.len()), (Page::List, 2));
        assert!(matches!(notes.notice.as_ref().map(|n| &n.said), Some(Said::Deleted(0, _))));
        assert!(notes.pane.as_ref().is_some_and(|p| p.way == Way::Out));
    }

    /// A note on its way is never landed by a touch: a tap elsewhere lets it glide on, a
    /// finger on its left edge catches it where it is and carries it from there (the slop
    /// taken out), and a still release lets it go on to its place.
    #[test]
    fn a_note_on_its_way_is_caught_by_its_edge_and_never_landed() {
        let _look = dressed(&[]);
        let mut notes = fresh("catch");
        notes.open(0);
        let t0 = Instant::now();
        let mid = notes.pane.as_mut().unwrap().at.advance(t0 + Duration::from_millis(120));
        assert!(mid > 40.0 && mid < W - 40.0, "{mid}");
        let d = |v: f32| (v * fp::SCALE) as i32;
        // a touch on the note, away from its edge: it is not landed
        notes.stamp = 1_000;
        notes.touch(device::TOUCH_DOWN, d(mid + 100.0), d(400.0));
        let pane = notes.pane.as_ref().expect("still on its way");
        assert!(!pane.held && pane.at.moving() && pane.at.value == mid);
        notes.touch(device::TOUCH_UP, d(mid + 100.0), d(400.0));
        // a finger on its edge catches it where it is
        notes.stamp = 200_000;
        notes.touch(device::TOUCH_DOWN, d(mid + 5.0), d(400.0));
        let pane = notes.pane.as_ref().unwrap();
        assert!(pane.held && !pane.at.moving() && pane.at.value == mid);
        // under the slop it stays; past it, it follows from where it was, without the slop
        notes.stamp = 216_000;
        notes.touch(device::TOUCH_MOVE, d(mid + 5.0 + 6.0), d(400.0));
        assert_eq!(notes.pane.as_ref().unwrap().at.value, mid);
        notes.stamp = 232_000;
        notes.touch(device::TOUCH_MOVE, d(mid + 5.0 + 30.0), d(400.0));
        let v = notes.pane.as_ref().unwrap().at.value;
        assert!((v - (mid + 20.0)).abs() < 1.0, "{v} {mid}");
        // let go still where it was caught: it goes on in
        let mut notes = fresh("catch-still");
        notes.open(0);
        let mid = notes.pane.as_mut().unwrap().at.advance(Instant::now() + Duration::from_millis(120));
        notes.stamp = 1_000;
        notes.touch(device::TOUCH_DOWN, d(mid + 5.0), d(400.0));
        notes.stamp = 60_000;
        notes.touch(device::TOUCH_UP, d(mid + 5.0), d(400.0));
        let pane = notes.pane.as_ref().unwrap();
        assert!(!pane.held && pane.at.moving() && pane.at.target == 0.0 && pane.way == Way::In);
    }

    /// The note drawn back by its edge is the note as it stands: a picture left over from a
    /// note that landed while the finger was down is drawn again, never shown stale.
    #[test]
    fn a_back_swipe_never_shows_a_stale_picture_of_the_note() {
        let _look = dressed(&[]);
        let mut notes = fresh("stale");
        notes.open(0);
        let d = |v: f32| (v * fp::SCALE) as i32;
        // a finger in the strip while the note is still on its way (far from its edge)
        notes.stamp = 1_000;
        notes.touch(device::TOUCH_DOWN, d(5.0), d(400.0));
        assert!(notes.pane.as_ref().is_some_and(|p| !p.held));
        // the note lands under the finger: its picture is kept as the spare
        notes.pane.as_mut().unwrap().at.set(0.0);
        notes.step();
        assert!(notes.pane.is_none() && notes.spare.is_some());
        // and what it shows changes (without its keyboard here, so the picture holds still)
        notes.typing = false;
        notes.keys = Keyboard::with_action("return");
        notes.book.notes[0].2 = "Something else entirely".into();
        notes.stamp = 20_000;
        notes.touch(device::TOUCH_MOVE, d(40.0), d(402.0));
        let pane = notes.pane.as_ref().expect("drawn back by the edge");
        assert!(pane.held);
        assert!(pane.shot.px[..] == notes.shot(0, false).px[..], "the picture is the note as it stands");
    }

    #[test]
    fn a_note_and_the_notice_open_and_close_on_the_glide() {
        let _look = dressed(&[]);
        let mut notes = fresh("glide");
        notes.open(0);
        let t0 = Instant::now();
        // in from the right: never past its place, and at rest in the end (at its very start a
        // rounding may put it a hundred thousandth of a point back)
        let pane = notes.pane.as_mut().unwrap();
        let mut last = W;
        for ms in (0..1200).step_by(8) {
            let at = pane.at.advance(t0 + Duration::from_millis(ms));
            assert!(at >= 0.0 && at <= last + 1e-3, "{at} after {last}");
            last = at;
        }
        assert!(!pane.at.moving());
        // drawn back and thrown out: it goes on at the hand's speed, further on after 100 ms
        // than one let go still, and never past its place (the pane at rest is taken as it is,
        // so it sets off at once)
        let before = Instant::now();
        let mut still = Glide::at(0.0);
        still.to(W, false, 0.0, before);
        notes.close(8000.0);
        let pane = notes.pane.as_mut().unwrap();
        assert_eq!(pane.at.target, W);
        let at = before + Duration::from_millis(100);
        assert!(pane.at.advance(at) > still.advance(at), "{} {}", pane.at.value, still.value);
        let mut most: f32 = 0.0;
        for ms in (0..1000).step_by(8) {
            most = most.max(pane.at.advance(before + Duration::from_millis(ms)));
        }
        assert!(most <= W && pane.at.value == W && !pane.at.moving());
        // the notice drops in on the opening glide, from rest: under a tenth of the way at the
        // first frame, nine tenths or more after one response
        notes.pane = None;
        let before = Instant::now();
        notes.say(Said::Failed);
        let t1 = Instant::now();
        let mut drop = notes.notice.as_ref().unwrap().drop;
        assert!(drop.target == 1.0 && drop.moving());
        assert!(drop.advance(before + Duration::from_millis(16)) < 0.1);
        assert!(drop.advance(t1 + Duration::from_secs_f32(fp::spring::GLIDE_OPEN)) >= 0.9);
    }

    #[test]
    fn a_bar_is_drawn_in_the_roles_of_a_box_on_the_ground_of_the_look() {
        // handoff/screens/colours-graphite-notes.json (Round 23): ground 800, boxes 700; the
        // first bar at 162, the search field at 98 in its own tone, `key-field`: under dark
        // boxes the well's step, here stone 800 (#353431), the ground's
        let _look = dressed(&[("ground", "800"), ("box", "700")]);
        let mut notes = fresh("graphite");
        let mut cv = Canvas::new(violet::W, violet::H);
        notes.draw(&mut cv);
        let rgb = |x: f32, y: f32| cv.get(fp::px(x), fp::px(y)) & 0x00ff_ffff;
        assert_eq!(rgb(6.0, 400.0), 0x353431);
        assert_eq!(rgb(180.0, 176.0), 0x4B4A46);
        // (the reference draws the field in the ground's own tone here, #353431; the owner asked
        // that it always stand a little apart, so where the rule gives the ground the port takes
        // the pressed step: parts::field_tone)
        assert_eq!(rgb(180.0, 112.0), fp::parts::field_tone() & 0x00ff_ffff);
        assert_ne!(rgb(180.0, 112.0), 0x353431, "the field stands apart from the ground");
        // the large key is the black key of the boxes: on a dark box it is light
        assert_eq!(rgb(20.0, 715.0), 0xBEBDB4);
        assert_eq!(notes.hits.len(), 3);
    }
}
