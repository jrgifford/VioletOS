//! The system's parts, as the reference draws them (src/components/*.js, src/patterns/screen.js).
//! Every measure is a token or follows from the look in use; positions are logical pixels.
//! A part that is a box (a list, a key, a field, a slider, a switch) is drawn in the roles of
//! the boxes (`b()`); print that stands on the ground although its part is a box (the label
//! over a list, the note under a choice) is printed in the ground's ink (`g()`).
use super::tokens::{device::HANDSET, layout, size, space};
use super::{art, b, bounds, g, icon, look, picture, plate, px, t, Hold, Roles, Style, Typography, SCALE};
use crate::{Canvas, Color, Rect};

pub const W: f32 = HANDSET.width;
pub const H: f32 = HANDSET.height;
/// Where a screen's own drawing begins: under the band.
pub const TOP: f32 = HANDSET.safe_top;
/// A part that spans the screen: the margin at either side.
pub const FULL: f32 = W - 2.0 * layout::MARGIN;

/// Break a text into lines no wider than `width`.
pub fn wrap(f: &Typography, style: Style, text: &str, width: f32) -> Vec<String> {
    let mut lines = Vec::new();
    for paragraph in text.split('\n') {
        let mut line = String::new();
        for word in paragraph.split_whitespace() {
            let trial = if line.is_empty() { word.to_string() } else { format!("{line} {word}") };
            if !line.is_empty() && f.width(style, &trial) > width {
                lines.push(std::mem::take(&mut line));
                line = word.to_string();
            } else {
                line = trial;
            }
        }
        lines.push(line);
    }
    lines
}

/// A caption as the screens set it: the caption style with the tracking it inherits from the
/// screen's own text (label), which is what the reference measures (−0.112 px at 12 px).
pub fn caption_style() -> Style {
    let (caption, label) = (t().caption, t().label);
    Style { tracking_em: label.tracking_em * label.size / caption.size, ..caption }
}

/// The colour of a well: what `recess` means on the surface a control sits on. In a box it
/// is the box's well, on the ground the recess of the boxes' dress (`ctx('recess')` in the
/// reference is the part's own, a box's): with a chosen dark dress the ground's recess was the
/// tone of the box key, and the thumb of a segmented control or a switch's knob vanished in it.
pub fn well(on_box: bool) -> Color {
    if on_box { b().key_well } else { b().recess }
}

/// The fill of a key in the well tone (Calculator's AC, ± and %): the boxes' recess, unless
/// that is the ground itself (the darkest pair: the key would vanish), then the ground's.
pub fn well_key() -> Color {
    if b().recess != g().chassis { b().recess } else { g().recess }
}

/// A key in a well, pressed: it sinks into the recess. Where the dress has no step between
/// the two (the darkest pair, 950 and 900: the well is the recess) it takes the pressed tone
/// of a key instead, so the press still shows.
pub fn sunk() -> Color {
    let bx = b();
    if bx.recess != bx.key_well { bx.recess } else { bx.key_pressed }
}

// ---------------------------------------------------------------- the screen

pub fn ground(cv: &mut Canvas) {
    cv.fill(cv.bounds(), g().chassis);
}

/// The square key at the top left that goes back: 32 by 32, 8 under the band.
pub const BACK: (f32, f32, f32) = (layout::MARGIN, TOP + space::S8, size::CONTROL_SM);

pub fn back(cv: &mut Canvas, pressed: bool) {
    square_key(cv, BACK.0, BACK.1, "chevron-left", pressed);
}

/// The back key gone down `travel` (from `Presses::travel`: on the spring `press`).
pub fn back_moving(cv: &mut Canvas, pressed: bool, travel: f32) {
    square_key_moving(cv, BACK.0, BACK.1, "chevron-left", pressed, travel);
}

/// How far each key that was touched has gone down: it goes down under the finger and comes
/// back on its own spring, `press` (0.16 s, 0.9; gesture.js `pressable`), by
/// `press::TRAVEL` (2 px) on each edge, not in one frame. A key is named by an id of the
/// caller's choosing. Asked for while drawing; `moving` says when frames are still needed.
#[derive(Default, Debug)]
pub struct Presses {
    keys: std::cell::RefCell<Vec<(u64, super::spring::Motion)>>,
    /// (9 Dec, item 38) each key's pressed tone: held (None), or let go at that instant
    tones: std::cell::RefCell<Vec<(u64, Option<std::time::Instant>)>>,
}

/// (9 Dec, item 38; the owner: "add to buttons a nice physical feel when you press them, like
/// Apple's iOS buttons"; faceplate 3b48da0 interactions.press) How much of its pressed tone a key
/// let go `since` ago still shows: UIButton's release, 0.25 s on ease-in-out (iOS 27.0 UIKitCore:
/// -[UIButtonConfigurationVisualProvider _animateContentIfNeededWithBlock:], never on touch-down).
pub fn released(since: std::time::Duration) -> f32 {
    use super::interactions::press::{CURVE, UP};
    1.0 - super::spring::bezier(CURVE, since.as_secs_f32() / UP)
}

/// (9 Dec, item 38) The press of a screen that keeps the key under the finger as
/// `pressed: Option<H>` (Studio's pages): shown its key each time it draws (`see`), it gives each
/// key its tone (`tone`: 1 held, fading back over `press::UP` once let go, as `Presses::tone`), and
/// asks for frames while one fades (`moving`).
pub struct Fading<H> {
    held: std::cell::Cell<Option<H>>,
    gone: std::cell::Cell<Option<(H, std::time::Instant)>>,
}

impl<H: Copy + std::fmt::Debug> std::fmt::Debug for Fading<H> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Fading").field("held", &self.held.get()).field("gone", &self.gone.get()).finish()
    }
}

impl<H: Copy> Default for Fading<H> {
    fn default() -> Self {
        Fading { held: std::cell::Cell::new(None), gone: std::cell::Cell::new(None) }
    }
}

impl<H: Copy + PartialEq> Fading<H> {
    /// The key held now (None: no finger on a key). A key let go since the last time begins to
    /// fade from this frame.
    pub fn see(&self, held: Option<H>) {
        let was = self.held.get();
        if was != held {
            if let Some(was) = was {
                self.gone.set(Some((was, crate::frame::time())));
            }
            self.held.set(held);
        }
    }

    /// How much of its pressed tone key `h` shows now, 0 to 1.
    pub fn tone(&self, h: H) -> f32 {
        if self.held.get() == Some(h) {
            return 1.0;
        }
        match self.gone.get() {
            Some((g, at)) if g == h => released(crate::frame::time().saturating_duration_since(at)).max(0.0),
            _ => 0.0,
        }
    }

    /// A key is still fading back.
    pub fn moving(&self) -> bool {
        self.gone.get().is_some_and(|(_, at)| released(crate::frame::time().saturating_duration_since(at)) > 0.0)
    }

    /// Nothing fades (the screen went, or was entered anew).
    pub fn clear(&self) {
        self.held.set(None);
        self.gone.set(None);
    }
}

/// A colour `tone` of the way from `rest` to `pressed` (a key's fill as its press fades).
pub fn toned(rest: Color, pressed: Color, tone: f32) -> Color {
    if tone <= 0.0 {
        rest
    } else if tone >= 1.0 {
        pressed
    } else {
        crate::mix(rest, pressed, tone)
    }
}

impl Presses {
    /// How far key `id` stands down now (logical px, 0 to `press::TRAVEL`), held or not.
    pub fn travel(&self, id: u64, held: bool) -> f32 {
        use super::tokens::{press, spring};
        let to = if held { 1.0 } else { 0.0 };
        // (the frame being drawn: keys move on the same clock as everything else)
        let now = crate::frame::time();
        let mut keys = self.keys.borrow_mut();
        let at = match keys.iter_mut().find(|(k, _)| *k == id) {
            Some((_, m)) => {
                // (where it has got to by now first, then turned with the speed it has there)
                m.advance(now, &spring::PRESS, 0.001);
                if m.target != to {
                    let v = m.velocity;
                    m.to(to, v);
                }
                m.value
            }
            None if held => {
                let mut m = super::spring::Motion::at(0.0);
                m.to(1.0, 0.0);
                keys.push((id, m));
                0.0
            }
            None => 0.0,
        };
        // a key back at rest is forgotten
        keys.retain(|(_, m)| m.moving() || m.value != 0.0);
        press::TRAVEL * at.clamp(0.0, 1.2)
    }

    /// How much of its pressed tone key `id` shows now, 0 to 1 (its fill is `toned(rest,
    /// pressed, tone)`): all of it at once while held (no fade on the way down: the finger must
    /// see it under it); let go, it fades back over `press::UP` on `press::CURVE`, as UIButton's.
    /// Asked for while drawing, with `travel`; `moving` asks for frames while it fades.
    pub fn tone(&self, id: u64, held: bool) -> f32 {
        let now = crate::frame::time();
        let mut tones = self.tones.borrow_mut();
        let at = tones.iter().position(|(k, _)| *k == id);
        match (held, at) {
            (true, Some(i)) => {
                tones[i].1 = None;
                1.0
            }
            (true, None) => {
                tones.push((id, None));
                1.0
            }
            (false, Some(i)) => {
                let since = now.saturating_duration_since(*tones[i].1.get_or_insert(now));
                let v = released(since);
                if v <= 0.0 {
                    tones.remove(i);
                }
                v.max(0.0)
            }
            (false, None) => 0.0,
        }
    }

    /// A key is still on its way down or back. Each is stepped here too, so a key that is no
    /// longer drawn (its page went while it moved) still comes to rest and stops asking for
    /// frames.
    pub fn moving(&self) -> bool {
        use super::tokens::spring;
        // (the frame being drawn: keys move on the same clock as everything else)
        let now = crate::frame::time();
        let mut keys = self.keys.borrow_mut();
        for (_, m) in keys.iter_mut() {
            m.advance(now, &spring::PRESS, 0.001);
        }
        keys.retain(|(_, m)| m.moving() || m.value != 0.0);
        // (a tone fading back asks for frames until it is gone)
        let mut tones = self.tones.borrow_mut();
        tones.retain(|(_, at)| at.is_none_or(|at| released(now.saturating_duration_since(at)) > 0.0));
        keys.iter().any(|(_, m)| m.moving()) || tones.iter().any(|(_, at)| at.is_some())
    }

    /// No finger holds a key: every key still down, drawn or not, comes back from where it is
    /// with the speed it has there. (`travel` turns a key back only when it is drawn; a key
    /// whose screen went while it was held would stay down and spring up when that screen is
    /// seen again. A screen calls this as it draws with nothing held.)
    pub fn let_go(&self) {
        use super::tokens::spring;
        // (the frame being drawn: keys move on the same clock as everything else)
        let now = crate::frame::time();
        let mut keys = self.keys.borrow_mut();
        for (_, m) in keys.iter_mut() {
            m.advance(now, &spring::PRESS, 0.001);
            if m.target != 0.0 {
                let v = m.velocity;
                m.to(0.0, v);
            }
        }
        keys.retain(|(_, m)| m.moving() || m.value != 0.0);
        // every tone still held fades back from now
        for (_, at) in self.tones.borrow_mut().iter_mut() {
            at.get_or_insert(now);
        }
    }

    /// Every key at rest at once: for keys no one will see come back (the application went
    /// behind another, a screen entered anew), or a press a gesture took away whose picture
    /// already shows the key at rest.
    pub fn clear(&self) {
        self.keys.borrow_mut().clear();
        self.tones.borrow_mut().clear();
    }

    /// Each key still on its way down or back, by its id (for a screen that draws only what
    /// changed); call after `moving`.
    pub fn each_moving(&self, mut f: impl FnMut(u64)) {
        for (id, m) in self.keys.borrow().iter() {
            if m.moving() {
                f(*id);
            }
        }
    }
}

/// A touch counts on the key and on the minimum target round it.
pub fn back_hit(x: f32, y: f32) -> bool {
    let grow = (size::TARGET - BACK.2) / 2.0;
    x >= BACK.0 - grow && x < BACK.0 + BACK.2 + grow + space::S16 && y >= TOP && y < BACK.1 + BACK.2 + grow
}

/// A small square key (32) with a 16 px icon: back, close, delete, more. Pressed it travels
/// 2 px per edge (fp-button shape="square" travels as every key does) and its icon shrinks
/// with it round the same middle (as `key`; the owner, 3 December).
pub fn square_key(cv: &mut Canvas, x: f32, y: f32, name: &str, pressed: bool) {
    square_key_moving(cv, x, y, name, pressed, if pressed { super::tokens::press::TRAVEL } else { 0.0 });
}

/// The same key gone down `travel` (from `Presses::travel`: on the spring `press`).
pub fn square_key_moving(cv: &mut Canvas, x: f32, y: f32, name: &str, pressed: impl Into<f32>, travel: f32) {
    let side = size::CONTROL_SM;
    super::plate(cv, bounds(x + travel, y + travel, side - 2.0 * travel, side - 2.0 * travel), toned(b().key, b().key_pressed, pressed.into()));
    let small = size::ICON_XS * (side - 2.0 * travel) / side;
    icon(cv, name, x + (side - small) / 2.0, y + (side - small) / 2.0, small, b().ink_1);
}

/// Where the name of a screen stands: on a first screen 16 under the band, on a page 16 under
/// the back key (the references since round 25 measure the title's line at 52 and at 92:
/// about, applications, bluetooth-devices, date-time, phone-link, settings-display,
/// settings-wifi, updates, wifi-details, community-list).
pub fn title_top(page: bool) -> f32 {
    if page { BACK.1 + BACK.2 + layout::STACK_MD } else { TOP + layout::STACK_MD }
}

/// Where a page without a title begins: 16 under the bar of 48 that holds the back key (a
/// note's day, a recording's heading: notes-note and recorder-detail measure 100).
pub fn page_top() -> f32 {
    TOP + size::CONTROL_MD + layout::STACK_MD
}

/// The name of an application's screen, alone (`fp-heading kind="title"`). Returns its foot.
pub fn title(cv: &mut Canvas, f: &Typography, text: &str, page: bool) -> f32 {
    let (style, top) = (t().readout_md, title_top(page));
    f.label(cv, style, text, layout::INSET, top, g().ink_1);
    top + style.line
}

/// The head of a screen with a pinned title (Round 23, src/patterns/screen.js): the title, 8
/// (`stack-sm`), what follows it in the head (a search field, the words for the agent), then
/// 16 (`stack-md`) to what scrolls. "There should be a universal padding": every application's.
/// Where what follows the title stands.
pub fn head_follows(page: bool) -> f32 {
    title_top(page) + t().readout_md.line + layout::STACK_SM
}

/// Where what scrolls begins under the head: 16 under what follows the title, `follows` high
/// (a search field: `size::CONTROL_MD`). With nothing after the title (0), 16 under the title.
pub fn head_foot(page: bool, follows: f32) -> f32 {
    if follows > 0.0 {
        head_follows(page) + follows + layout::STACK_MD
    } else {
        title_top(page) + t().readout_md.line + layout::STACK_MD
    }
}

/// A head with its search field: the title, 8, the field across the screen. Returns where
/// what scrolls begins (16 under the field).
#[allow(clippy::too_many_arguments)]
pub fn head_search(cv: &mut Canvas, f: &Typography, name: &str, page: bool, placeholder: &str, text: &str, caret: bool) -> f32 {
    title(cv, f, name, page);
    search(cv, f, layout::MARGIN, head_follows(page), FULL, placeholder, text, caret);
    head_foot(page, size::CONTROL_MD)
}

/// What scrolls, cut round by the window's corners and by nothing else (round 27: the soft
/// edge of round 23, `interactions.windowEdge`, is withdrawn; the one blur of the system is
/// Home's). Call it after the content is drawn; `scroll` (the list's offset) no longer
/// changes anything.
pub fn scroll_window(cv: &mut Canvas, x: f32, y: f32, w: f32, h: f32, _scroll: f32) {
    round_window(cv, x, y, w, h);
}

/// What scrolls is cut round: paint the four corners of a window back in the ground's tone
/// after its content is drawn (a canvas clips to straight edges only).
pub fn round_window(cv: &mut Canvas, x: f32, y: f32, w: f32, h: f32) {
    let r = look().corner.plate * SCALE;
    let frame = bounds(x, y, w, h).intersect(cv.bounds());
    let ri = r.ceil() as i32;
    let ground = g().chassis;
    for (cx, cy, x0, y0) in [
        (frame.x0 as f32 + r, frame.y0 as f32 + r, frame.x0, frame.y0),
        (frame.x1 as f32 - r, frame.y0 as f32 + r, frame.x1 - ri, frame.y0),
        (frame.x0 as f32 + r, frame.y1 as f32 - r, frame.x0, frame.y1 - ri),
        (frame.x1 as f32 - r, frame.y1 as f32 - r, frame.x1 - ri, frame.y1 - ri),
    ] {
        for py in y0..y0 + ri {
            for qx in x0..x0 + ri {
                let d = ((qx as f32 + 0.5 - cx).powi(2) + (py as f32 + 0.5 - cy).powi(2)).sqrt() - r;
                let outside = (d + 0.5).clamp(0.0, 1.0);
                if outside > 0.0 {
                    cv.blend(qx, py, ground, outside);
                }
            }
        }
    }
}

/// A hairline between two rows of one plate.
pub fn hairline(cv: &mut Canvas, x: f32, y: f32, w: f32, roles: &Roles) {
    let tone = roles.line;
    cv.round_rect_alpha(bounds(x, y - size::STROKE_HAIR, w, size::STROKE_HAIR), 0.0, tone, (tone >> 24) as f32 / 255.0);
}

// ---------------------------------------------------------------- rows and lists

/// How much further in a value ends when nothing follows it in its row: 16 + 12 = 28 from
/// the plate's edge.
const VALUE_END: f32 = space::S12;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Trail {
    None,
    /// Opens a page.
    Chevron,
    /// The switch, with how far it is on (0 to 1).
    Switch(f32),
    /// One of several: the check, shown on the chosen one, its place kept on the others.
    Check(bool),
}

#[derive(Clone, Debug)]
pub struct Row {
    pub label: String,
    pub icon: Option<&'static str>,
    pub caption: Option<String>,
    pub value: Option<String>,
    pub trail: Trail,
    /// A low row (44): one of several options.
    pub small: bool,
    pub disabled: bool,
    /// How far the knob of its switch is stretched toward its travel while held, 0 at rest to
    /// 1 (× `press::STRETCH` of the travel; switch.js), on the spring `press`.
    pub held: f32,
}

impl Row {
    pub fn new(label: impl Into<String>) -> Self {
        Self { label: label.into(), icon: None, caption: None, value: None, trail: Trail::None, small: false, disabled: false, held: 0.0 }
    }
    pub fn icon(mut self, name: &'static str) -> Self {
        self.icon = Some(name);
        self
    }
    pub fn caption(mut self, text: impl Into<String>) -> Self {
        self.caption = Some(text.into());
        self
    }
    pub fn value(mut self, text: impl Into<String>) -> Self {
        let text = text.into();
        self.value = (!text.is_empty()).then_some(text);
        self
    }
    pub fn trail(mut self, trail: Trail) -> Self {
        self.trail = trail;
        self
    }
    pub fn small(mut self) -> Self {
        self.small = true;
        self
    }

    /// What is left for label and caption in a list `w` wide.
    fn text_width(&self, f: &Typography, w: f32) -> f32 {
        let mut width = w - 2.0 * layout::PAD_LG;
        if self.icon.is_some() {
            width -= size::ICON_MD + space::S12;
        }
        if let Some(value) = &self.value {
            width -= f.width(t().label, value).min(w / 2.0) + space::S12;
        }
        width -= match self.trail {
            Trail::None if self.value.is_some() => VALUE_END,
            Trail::None => 0.0,
            Trail::Chevron => size::ICON_XS + space::S12,
            Trail::Check(_) => size::ICON_SM + space::S12,
            Trail::Switch(_) => switch_size().0 + space::S12,
        };
        width
    }

    pub fn height(&self, f: &Typography, w: f32) -> f32 {
        let (min, pad) = if self.small { (size::ROW_SM, space::S4) } else { (look().row, space::S8) };
        let caption = self.caption.as_ref().map_or(0.0, |c| wrap(f, t().caption, c, self.text_width(f, w)).len() as f32 * t().caption.line);
        min.max(2.0 * pad + t().label.line + caption)
    }
}

/// The height of a list of rows.
pub fn list_height(f: &Typography, rows: &[Row], w: f32) -> f32 {
    rows.iter().map(|r| r.height(f, w)).sum()
}

/// A list: one plate, its rows divided by hairlines. `pressed` is the row under the finger.
/// Returns the top of each row and the foot of the list.
pub fn list(cv: &mut Canvas, f: &Typography, x: f32, y: f32, w: f32, rows: &[Row], pressed: Option<usize>) -> Vec<f32> {
    let bx = b();
    let total = list_height(f, rows, w);
    super::tile(cv, bounds(x, y, w, total), bx.key);
    let mut tops = Vec::with_capacity(rows.len() + 1);
    let mut top = y;
    for (i, row) in rows.iter().enumerate() {
        let h = row.height(f, w);
        tops.push(top);
        if pressed == Some(i) {
            // a pressed row takes the pressed tone inside the plate's own corners
            let clip = cv.clip();
            cv.set_clip(clip.intersect(bounds(x, top, w, h)));
            super::tile(cv, bounds(x, y, w, total), bx.key_pressed);
            cv.set_clip(clip);
        }
        let ink = if row.disabled { bx.ink_4 } else { bx.ink_1 };
        let mut left = x + layout::PAD_LG;
        if let Some(name) = row.icon {
            icon(cv, name, left, top + (h - size::ICON_MD) / 2.0, size::ICON_MD, ink);
            left += size::ICON_MD + space::S12;
        }
        let caption_lines = row.caption.as_ref().map(|c| wrap(f, t().caption, c, row.text_width(f, w))).unwrap_or_default();
        let block = t().label.line + caption_lines.len() as f32 * t().caption.line;
        let text_top = top + (h - block) / 2.0;
        f.label(cv, t().label, &row.label, left, text_top, ink);
        for (n, line) in caption_lines.iter().enumerate() {
            f.label(cv, t().caption, line, left, text_top + t().label.line + n as f32 * t().caption.line, if row.disabled { bx.ink_4 } else { bx.ink_2 });
        }
        let mut right = x + w - layout::PAD_LG;
        match row.trail {
            // a value with nothing after it ends where a chevron's would begin: 28 in from the
            // plate's edge (round 25 references: about, applications, date-time)
            Trail::None => {
                if row.value.is_some() {
                    right -= VALUE_END;
                }
            }
            Trail::Chevron => {
                icon(cv, "chevron-right", right - size::ICON_XS, top + (h - size::ICON_XS) / 2.0, size::ICON_XS, bx.ink_3);
                right -= size::ICON_XS + space::S12;
            }
            Trail::Check(shown) => {
                if shown {
                    icon(cv, "check", right - size::ICON_SM, top + (h - size::ICON_SM) / 2.0, size::ICON_SM, bx.ink_1);
                }
                right -= size::ICON_SM + space::S12;
            }
            Trail::Switch(on) => {
                let (sw, sh) = switch_size();
                switch(cv, right - sw, top + (h - sh) / 2.0, on, row.held, true);
                right -= sw + space::S12;
            }
        }
        if let Some(value) = &row.value {
            f.label_end(cv, t().label, value, right, top + (h - t().label.line) / 2.0, if row.disabled { bx.ink_4 } else { bx.ink_2 });
        }
        top += h;
        if i + 1 < rows.len() {
            hairline(cv, x + layout::PAD_LG, top, w - 2.0 * layout::PAD_LG, bx);
        }
    }
    tops.push(top);
    tops
}

/// The label over a list or a choice, or a note under one: a caption, 12 in from the part,
/// printed in the ground's second ink. Returns its height.
pub fn note(cv: &mut Canvas, f: &Typography, text: &str, x: f32, y: f32, w: f32) -> f32 {
    let style = caption_style();
    let lines = wrap(f, style, text, w - 2.0 * layout::PAD);
    for (i, line) in lines.iter().enumerate() {
        f.label(cv, style, line, x + layout::PAD, y + i as f32 * style.line, g().ink_2);
    }
    lines.len() as f32 * style.line
}

pub fn note_height(f: &Typography, text: &str, w: f32) -> f32 {
    wrap(f, caption_style(), text, w - 2.0 * layout::PAD).len() as f32 * caption_style().line
}

/// How far apart two groups an application labels itself stand (`.app-group`, Round 23).
pub const GROUP_GAP: f32 = space::S24;

/// The label over a group an application sets itself (Round 23, `.app-cap` in os/os.css): the
/// list's own rule, one for every application. `caption` with its own tracking, the ground's
/// second ink, as far in as a box's content (12), 8 over its group; groups are `GROUP_GAP`
/// apart. `x` and `w` are the group's. Returns where the group begins.
pub fn group_label(cv: &mut Canvas, f: &Typography, text: &str, x: f32, y: f32, w: f32) -> f32 {
    let style = t().caption;
    let lines = wrap(f, style, text, w - 2.0 * layout::PAD);
    for (i, line) in lines.iter().enumerate() {
        f.label(cv, style, line, x + layout::PAD, y + i as f32 * style.line, g().ink_2);
    }
    y + group_label_height(f, text, w)
}

/// The room a group's label takes, the 8 under it included.
pub fn group_label_height(f: &Typography, text: &str, w: f32) -> f32 {
    let style = t().caption;
    wrap(f, style, text, w - 2.0 * layout::PAD).len() as f32 * style.line + space::S8
}

/// (9 Dec, the owner: "long names: instead of wrapping and the pill getting larger, add … at the
/// end, so we don't need text wraps on pills") The one rule for words in a pill, a row, a key or a
/// place: one line, never wrapped, never growing what holds it. Line breaks and runs of spaces
/// become one space; a line wider than `w` is cut and ends in "…". Returns the line as set.
pub fn one_line_text(f: &Typography, style: Style, text: &str, w: f32) -> String {
    let line: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    f.fit(style, &line, w.max(0.0))
}

/// `one_line_text` drawn: its left at `x`, its line box's top at `top`, no wider than `w`.
/// Returns the width it took.
#[allow(clippy::too_many_arguments)]
pub fn one_line(cv: &mut Canvas, f: &Typography, style: Style, text: &str, x: f32, top: f32, w: f32, ink: Color) -> f32 {
    let line = one_line_text(f, style, text, w);
    f.label(cv, style, &line, x, top, ink);
    f.width(style, &line)
}

/// The same, ending at `right` (a value at the right of its row).
#[allow(clippy::too_many_arguments)]
pub fn one_line_end(cv: &mut Canvas, f: &Typography, style: Style, text: &str, right: f32, top: f32, w: f32, ink: Color) -> f32 {
    let line = one_line_text(f, style, text, w);
    let lw = f.width(style, &line);
    f.label(cv, style, &line, right - lw, top, ink);
    lw
}

/// The same, centred between `left` and `right` (a key's word, a place's name).
#[allow(clippy::too_many_arguments)]
pub fn one_line_mid(cv: &mut Canvas, f: &Typography, style: Style, text: &str, left: f32, right: f32, top: f32, ink: Color) -> f32 {
    let line = one_line_text(f, style, text, right - left);
    let lw = f.width(style, &line);
    f.label(cv, style, &line, ((left + right - lw) / 2.0).round(), top, ink);
    lw
}

/// A name on one line (Round 23, `.clip`): `one_line` under its first name.
#[allow(clippy::too_many_arguments)]
pub fn clip(cv: &mut Canvas, f: &Typography, style: Style, text: &str, x: f32, top: f32, w: f32, ink: Color) {
    one_line(cv, f, style, text, x, top, w, ink);
}

// ---------------------------------------------------------------- the switch (HANDOFF 5.6)

/// The cut of the ink switch: thumb width, thumb height, the air round it, its travel, and
/// the slot's corner as a share of a key's (src/components/switch.js).
fn switch_cut() -> (f32, f32, f32, f32, f32) {
    match look().settings.get("switchStyle") {
        "tight" => (space::S20 + space::S2, space::S20 + space::S2, size::STROKE_BOLD, space::S20 + space::S2, 0.5),
        "slim" => (space::S20 + space::S2, space::S16 + space::S2, size::STROKE_BOLD, space::S20, 0.625),
        "soft" => (space::S20, space::S20, space::S4, space::S20, 1.5),
        _ => (space::S24, space::S20, space::S4, space::S20, 0.75),
    }
}

pub fn switch_size() -> (f32, f32) {
    let (tw, thumb, inset, travel, _) = switch_cut();
    (tw + travel + 2.0 * inset, thumb + 2.0 * inset)
}

/// A slot that turns black when on, with a light knob in it. `on` runs from 0 to 1 with the
/// knob; `held` how far the knob is stretched toward its travel, 0 at rest to 1 (switch.js: it
/// widens by `press::STRETCH` of the travel while a finger holds it, its far end where it
/// will be, and takes the pressed tone); `on_box` says whether it sits in a box (a row) or on
/// the ground.
pub fn switch(cv: &mut Canvas, x: f32, y: f32, on: f32, held: f32, on_box: bool) {
    let (tw, thumb, inset, travel, share) = switch_cut();
    let (w, h) = switch_size();
    let r = look().corner.key * share;
    let bx = b();
    let slot = bounds(x, y, w, h);
    cv.round_rect(slot, r * SCALE, well(on_box));
    cv.round_rect_alpha(slot, r * SCALE, bx.strong, on.clamp(0.0, 1.0));
    let grow = knob_stretch(held, travel);
    let knob = bounds(x + inset + on.clamp(0.0, 1.0) * (travel - grow), y + inset, tw + grow, thumb);
    cv.round_rect(knob, (r - inset).max(size::STROKE_HAIR) * SCALE, if held > 0.5 { bx.key_pressed } else { bx.key });
}

/// How much wider a switch's knob is, held `held` (0 to 1, a little over while its spring
/// overshoots), for a travel of `travel`: `press::STRETCH` of the travel at most.
pub fn knob_stretch(held: f32, travel: f32) -> f32 {
    held.clamp(0.0, 1.2) * super::tokens::press::STRETCH * travel
}

// ---------------------------------------------------------------- one of a few (fp-segmented)

/// A trough with one thumb. `at` is where the thumb stands, in segments (it glides between
/// two when the choice changes); `chosen` whose word is printed in the first ink.
#[allow(clippy::too_many_arguments)]
pub fn segmented(cv: &mut Canvas, f: &Typography, x: f32, y: f32, w: f32, options: &[&str], at: f32, chosen: usize, on_box: bool) {
    let (h, inset) = (size::CONTROL_MD, space::S4);
    let bx = b();
    super::plate(cv, bounds(x, y, w, h), well(on_box));
    let cell = (w - 2.0 * inset) / options.len() as f32;
    super::inner(cv, bounds(x + inset + at * cell, y + inset, cell, h - 2.0 * inset), if on_box { bx.key } else { bx.key });
    // the words not chosen stand in the trough, a box's tone: the boxes' second ink, on a box
    // or on the ground (round 25)
    let (ink_on, ink_off) = (bx.ink_1, bx.ink_2);
    for (i, option) in options.iter().enumerate() {
        let left = x + inset + i as f32 * cell;
        f.label_mid(cv, t().label, option, left, left + cell, y + (h - t().label.line) / 2.0, if i == chosen { ink_on } else { ink_off });
    }
}

pub fn segment_at(x: f32, left: f32, w: f32, count: usize) -> usize {
    (((x - left - space::S4) / ((w - 2.0 * space::S4) / count as f32)).floor().max(0.0) as usize).min(count - 1)
}

// ---------------------------------------------------------------- fields

/// The tone of a field that is searched or asked in (Round 23, `--fp-key-field`): a shade off
/// the boxes it stands among, so it is found at a glance and never shouts. Stone 50 where a box
/// is #F3F2ED; with chosen colours the pressed step under light boxes, the well's under dark
/// ones (os/colours.js). A field set into a box that has its own context (the map's tray)
/// keeps that context's tone instead, and is not drawn with this.
pub fn field_tone() -> Color {
    // the owner (round 23): "the search bar should always have a bit more contrast compared to
    // the other widgets ... very, very subtle". Where the rule gives the ground itself (the
    // darkest pair, 950 and 900) the field takes the pressed step instead, so it never vanishes
    let field = b().key_field;
    if field == g().chassis { b().key_pressed } else { field }
}

/// A search field: 48 high, no icon; the placeholder says what it searches. With the caret
/// in it the accent caret stands after what is typed. Its plate is `field_tone`.
#[allow(clippy::too_many_arguments)]
pub fn search(cv: &mut Canvas, f: &Typography, x: f32, y: f32, w: f32, placeholder: &str, text: &str, caret: bool) {
    let bx = b();
    let h = size::CONTROL_MD;
    super::plate(cv, bounds(x, y, w, h), field_tone());
    let top = y + (h - t().label.line) / 2.0;
    let left = x + space::S16;
    if text.is_empty() {
        // (round 24: the words that say what is searched are the third ink; the fourth was too
        // faint on the field's own tone)
        f.label(cv, t().label, placeholder, left, top, bx.ink_3);
    } else {
        f.label(cv, t().label, &f.fit(t().label, text, w - space::S16 - size::CONTROL_MD), left, top, bx.ink_1);
        // the key that clears the field, always in its box (round 24, fp-button variant
        // "well"): a square of 32 in the well's tone, 8 from the field's right, top and bottom
        // edges, the cross in it
        let key = bounds(x + w - space::S8 - size::CONTROL_SM, y + space::S8, size::CONTROL_SM, size::CONTROL_SM);
        super::plate(cv, key, well(true));
        icon(cv, "close", x + w - space::S8 - size::CONTROL_SM + (size::CONTROL_SM - size::ICON_XS) / 2.0, y + (h - size::ICON_XS) / 2.0, size::ICON_XS, bx.ink_1);
    }
    if caret {
        let at = left + if text.is_empty() { 0.0 } else { f.width(t().label, text).min(w - space::S16 - size::CONTROL_MD) };
        cv.fill(bounds(at, y + (h - t().label.line) / 2.0 - 1.0, size::STROKE_MARK / 2.0 + 0.5, t().label.line + 2.0), bx.accent);
    }
}

/// Is a touch on the clear key of a search field that holds text.
pub fn search_clear_hit(x: f32, field_x: f32, w: f32) -> bool {
    x >= field_x + w - size::TARGET
}

// ---------------------------------------------------------------- the notice (os/isle.js)

/// The tone of what comes out of the top edge (a notice, the agent's island): a box of the
/// screen it stands on, one small step off (round 18). On a light screen the tone a box has
/// while pressed; on a dark one darker than a box, 42 % of the box's tone and 58 % of the
/// ground's.
pub fn raised() -> Color {
    if look().dark { crate::mix(g().chassis, b().key, 0.42) } else { b().key_pressed }
}

/// Where a notice stands at rest. The reference sets it 12 under the top edge (round 18);
/// on the handset the top 36 are the band, which Display draws over every application, so
/// here it stands 12 under the band.
pub const NOTICE_TOP: f32 = TOP + space::S12;
pub const NOTICE_HIGH: f32 = space::S40;

/// A notice's way in and out (os/system.js notify, as Settings, Notes and the Arcade bring
/// theirs): it drops in from above the screen on the opening glide, stands for its time, and
/// goes back up on the closing one. A new one while one stands is taken over from where it is.
#[derive(Clone, Copy, Debug)]
pub struct Dropping {
    since: std::time::Instant,
    stay: std::time::Duration,
    /// How far it has come out: 0 above the screen, 1 in its place.
    drop: super::spring::Glide,
    leaving: bool,
}

impl Dropping {
    pub fn new(stay: std::time::Duration, was: Option<Dropping>, now: std::time::Instant) -> Self {
        let mut drop = was.map_or(super::spring::Glide::at(0.0), |n| n.drop);
        drop.to(1.0, true, 0.0, now);
        Self { since: now, stay, drop, leaving: false }
    }

    /// Its top now (logical px).
    pub fn top(&self) -> f32 {
        NOTICE_TOP - (1.0 - self.drop.value) * (NOTICE_TOP + NOTICE_HIGH)
    }

    /// On its way in or out: a frame for each frame (standing, it needs none).
    pub fn moving(&self) -> bool {
        self.drop.moving()
    }

    /// It has gone back up.
    pub fn gone(&self) -> bool {
        self.leaving && !self.drop.moving()
    }

    /// One step of its time; `stay` false keeps it where it is (a picture held for a scene).
    pub fn step(&mut self, now: std::time::Instant, stay: bool) {
        if !self.leaving && !stay && now.saturating_duration_since(self.since) >= self.stay {
            self.leaving = true;
            self.drop.to(0.0, false, 0.0, now);
        }
        if self.drop.moving() {
            self.drop.advance(now);
        }
    }

    /// Sent away before its time (touched): it goes back up from where it is.
    pub fn leave(&mut self, now: std::time::Instant) {
        if !self.leaving {
            self.leaving = true;
            self.drop.to(0.0, false, 0.0, now);
        }
    }

    /// While it stands: how long until it leaves.
    pub fn due(&self, now: std::time::Instant) -> Option<std::time::Duration> {
        (!self.leaving && !self.drop.moving()).then(|| (self.since + self.stay).saturating_duration_since(now))
    }
}

/// The frames of a notice whose top is at `y`: its plate and its key, if it has one (logical
/// pixels, (x, y, width, height)). One line and, when something can be taken back, one key.
pub fn notice_frames(f: &Typography, heading: &str, message: &str, action: Option<&str>, y: f32) -> ((f32, f32, f32, f32), Option<(f32, f32, f32, f32)>) {
    let style = t().label;
    let pad = space::S16;
    let key_w = action.map(|word| f.width(style, word) + 2.0 * space::S12);
    let trail = key_w.map_or(pad, |w| space::S16 + w + space::S4);
    let said = f.width(style, &f.fit(style, heading, FULL - pad - trail));
    let text_w = if message.is_empty() { said } else { (said + f.width(style, " ") + f.width(style, message)).min(FULL - pad - trail) };
    // (the plate is its content rounded up, and one more at each side, as the reference measures it)
    let w = ((pad + text_w + trail).ceil() + 2.0).min(FULL);
    let x = (W - w) / 2.0;
    let key = key_w.map(|kw| (x + w - 1.0 - space::S4 - kw, y + (NOTICE_HIGH - size::CONTROL_SM) / 2.0, kw, size::CONTROL_SM));
    ((x, y, w, NOTICE_HIGH), key)
}

/// Draw a notice with its top at `y` (`NOTICE_TOP` at rest; less while it comes in or goes).
/// Returns its key's frame. Print `ink-1` and `ink-2` of the box, the key `level-soft`.
#[allow(clippy::too_many_arguments)]
pub fn notice(cv: &mut Canvas, f: &Typography, heading: &str, message: &str, action: Option<&str>, pressed: bool, y: f32) -> Option<(f32, f32, f32, f32)> {
    let ((x, y, w, h), key) = notice_frames(f, heading, message, action, y);
    let style = t().label;
    let bx = b();
    cv.round_rect(bounds(x, y, w, h), space::S12 * SCALE, raised());
    let pad = space::S16;
    let room = w - 2.0 - pad - key.map_or(pad, |(_, _, kw, _)| space::S16 + kw + space::S4);
    let heading = f.fit(style, heading, room);
    let top = y + (h - style.line) / 2.0;
    let left = x + 1.0 + pad;
    f.label(cv, style, &heading, left, top, bx.ink_1);
    let said = f.width(style, &heading) + f.width(style, " ");
    if !message.is_empty() && room - said > 0.0 {
        f.label(cv, style, &f.fit(style, message, room - said), left + said, top, bx.ink_2);
    }
    if let (Some((kx, ky, kw, kh)), Some(word)) = (key, action) {
        cv.round_rect(bounds(kx, ky, kw, kh), (space::S12 - space::S4) * SCALE, if pressed { bx.level } else { bx.level_soft });
        f.label_mid(cv, style, word, kx, kx + kw, ky + (kh - style.line) / 2.0, bx.ink_1);
    }
    key
}

// ---------------------------------------------------------------- keys (fp-button)

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Tone {
    Key,
    Well,
    Strong,
    Accent,
    Fault,
    Quiet,
}

/// The fill and the print of a key in a tone.
pub fn key_tones(tone: Tone, pressed: impl Into<f32>) -> (Option<Color>, Color) {
    // (9 Dec, item 38) `pressed` held or not, or how much of the press still shows as it fades
    // back (`Presses::tone`): the fill on the way between the two
    let p: f32 = pressed.into();
    let (rest, down) = (key_tones_at(tone, false), key_tones_at(tone, true));
    let fill = match (rest.0, down.0) {
        (Some(a), Some(b)) => Some(toned(a, b, p)),
        (None, Some(b)) if p > 0.0 => Some(toned(g().chassis, b, p)),
        (a, _) => a,
    };
    (fill, if p >= 0.5 { down.1 } else { rest.1 })
}

fn key_tones_at(tone: Tone, pressed: bool) -> (Option<Color>, Color) {
    let bx = b();
    match (tone, pressed) {
        (Tone::Key, false) => (Some(bx.key), bx.ink_1),
        (Tone::Key, true) => (Some(bx.key_pressed), bx.ink_1),
        (Tone::Well, false) => (Some(well_key()), bx.ink_1),
        (Tone::Well, true) => (Some(crate::mix(well_key(), bx.ink_1, 0.3)), bx.ink_1),
        (Tone::Strong, false) => (Some(bx.strong), bx.on_strong),
        (Tone::Strong, true) => (Some(bx.strong_pressed), bx.on_strong),
        (Tone::Accent, false) => (Some(bx.accent), bx.on_accent),
        (Tone::Accent, true) => (Some(bx.accent_pressed), bx.on_accent),
        (Tone::Fault, false) => (Some(bx.fault), bx.on_fault),
        (Tone::Fault, true) => (Some(bx.fault_pressed), bx.on_fault),
        (Tone::Quiet, false) => (None, g().ink_1),
        (Tone::Quiet, true) => (Some(g().line), g().ink_1),
    }
}

// ---------------------------------------------------------------- the accent key (round 25)
//
// os/os.css at a4d9ef6, `accentKey`: plain is the accent, flat. grain (in use) is the accent
// lit from its top left corner, a gradient at 135° (the accent mixed 18 % with white, itself at
// 40 %, mixed 10 % with black at the bottom right), with one tile of grey noise laid over it in
// soft light (`feTurbulence fractalNoise`, base frequency 1.1, two octaves, stitched, turned
// grey by `feColorMatrix`). live: the tile steps to another place eight times a second. On
// every accent key and on the key of the bar that offers the agent: the one place in the
// system with a gradient and a texture.

/// The side of the tile of grain, in logical pixels (`background-size: 96px`).
pub const GRAIN_TILE: f32 = 96.0;
/// The noise: `baseFrequency`, per logical pixel, and `numOctaves`.
const GRAIN_FREQUENCY: f64 = 1.1;
const GRAIN_OCTAVES: usize = 2;
/// The noise made grey: each of red, green and blue becomes 1.5 × (r + g + b) − 1.75.
const GRAIN_GAIN: f32 = 1.5;
const GRAIN_BIAS: f32 = -1.75;
/// The light: the accent mixed with white at the top left, where the accent itself stands
/// along the way, and the accent mixed with black at the bottom right.
const GRAIN_LIGHT: f32 = 0.18;
const GRAIN_MIDDLE: f32 = 0.40;
const GRAIN_DEEP: f32 = 0.10;
/// live (`@keyframes os-grain`, 0.5 s in four steps): where the tile stands, in logical pixels,
/// and how long it stands there.
pub const GRAIN_PLACES: [(f32, f32); 4] = [(0.0, 0.0), (37.0, 11.0), (13.0, 43.0), (51.0, 29.0)];
pub const GRAIN_STEP_MS: u64 = 125;

/// The noise of `feTurbulence` as the SVG specification gives it in code (Filter Effects,
/// "feTurbulence"): seed 0, stitched to a tile. Deterministic, so every key has the same grain.
struct Turbulence {
    lattice: [usize; 2 * 256 + 2],
    gradient: [[[f64; 2]; 2 * 256 + 2]; 4],
}

impl Turbulence {
    fn new(seed: i64) -> Self {
        const M: i64 = 2147483647;
        let random = |s: i64| {
            let r = 16807 * (s % 127773) - 2836 * (s / 127773);
            if r <= 0 { r + M } else { r }
        };
        let mut seed = if seed <= 0 { -(seed % (M - 1)) + 1 } else { seed };
        if seed > M - 1 {
            seed = M - 1;
        }
        let mut t = Self { lattice: [0; 514], gradient: [[[0.0; 2]; 514]; 4] };
        for k in 0..4 {
            for i in 0..256 {
                t.lattice[i] = i;
                for j in 0..2 {
                    seed = random(seed);
                    t.gradient[k][i][j] = ((seed % 512) - 256) as f64 / 256.0;
                }
                let s = (t.gradient[k][i][0].powi(2) + t.gradient[k][i][1].powi(2)).sqrt();
                t.gradient[k][i][0] /= s;
                t.gradient[k][i][1] /= s;
            }
        }
        for i in (1..256).rev() {
            seed = random(seed);
            let j = (seed % 256) as usize;
            t.lattice.swap(i, j);
        }
        for i in 0..258 {
            t.lattice[256 + i] = t.lattice[i];
            for k in 0..4 {
                t.gradient[k][256 + i] = t.gradient[k][i];
            }
        }
        t
    }

    /// `noise2`, stitched: the lattice wraps after `size` cells, which it reaches at `wrap`
    /// (both counted from the specification's offset of 4096).
    fn noise(&self, channel: usize, x: f64, y: f64, size: i64, wrap: i64) -> f64 {
        let (tx, ty) = (x + PERLIN_N, y + PERLIN_N);
        let lattice = |t: f64| {
            let (mut b0, mut b1) = (t as i64, t as i64 + 1);
            // (wrapped before the lattice is masked, as browsers do it: the specification's
            // own code masks first and so never stitches)
            if b0 >= wrap {
                b0 -= size;
            }
            if b1 >= wrap {
                b1 -= size;
            }
            ((b0 & 255) as usize, (b1 & 255) as usize)
        };
        let ((bx0, bx1), (by0, by1)) = (lattice(tx), lattice(ty));
        let (rx0, ry0) = (tx - tx.trunc(), ty - ty.trunc());
        let (rx1, ry1) = (rx0 - 1.0, ry0 - 1.0);
        let (i, j) = (self.lattice[bx0], self.lattice[bx1]);
        let (b00, b10, b01, b11) = (self.lattice[i + by0], self.lattice[j + by0], self.lattice[i + by1], self.lattice[j + by1]);
        let curve = |t: f64| t * t * (3.0 - 2.0 * t);
        let lerp = |t: f64, a: f64, b: f64| a + t * (b - a);
        let (sx, sy) = (curve(rx0), curve(ry0));
        let g = &self.gradient[channel];
        let a = lerp(sx, rx0 * g[b00][0] + ry0 * g[b00][1], rx1 * g[b10][0] + ry0 * g[b10][1]);
        let b = lerp(sx, rx0 * g[b01][0] + ry1 * g[b01][1], rx1 * g[b11][0] + ry1 * g[b11][1]);
        lerp(sy, a, b)
    }

    /// `turbulence` as fractal noise over a square tile `side` wide, at a point of it.
    fn fractal(&self, channel: usize, x: f64, y: f64, side: f64) -> f64 {
        // the frequency is moved to the nearer one that fits the tile a whole number of times
        let (lo, hi) = ((side * GRAIN_FREQUENCY).floor() / side, (side * GRAIN_FREQUENCY).ceil() / side);
        let frequency = if GRAIN_FREQUENCY / lo < hi / GRAIN_FREQUENCY { lo } else { hi };
        let mut size = (side * frequency + 0.5) as i64;
        let mut wrap = PERLIN_N as i64 + size;
        let (mut vx, mut vy, mut ratio, mut sum) = (x * frequency, y * frequency, 1.0, 0.0);
        for _ in 0..GRAIN_OCTAVES {
            sum += self.noise(channel, vx, vy, size, wrap) / ratio;
            vx *= 2.0;
            vy *= 2.0;
            ratio *= 2.0;
            size *= 2;
            wrap = 2 * wrap - PERLIN_N as i64;
        }
        sum
    }
}

const PERLIN_N: f64 = 4096.0;

/// The tile of grain in device pixels: one grey value (0 to 255) a pixel, row by row. Made
/// once, the first time an accent key is drawn.
fn grain_tile() -> &'static (usize, Vec<u8>) {
    static TILE: std::sync::OnceLock<(usize, Vec<u8>)> = std::sync::OnceLock::new();
    TILE.get_or_init(|| {
        let noise = Turbulence::new(0);
        let n = px(GRAIN_TILE) as usize;
        let side = GRAIN_TILE as f64;
        let mut tile = Vec::with_capacity(n * n);
        for y in 0..n {
            for x in 0..n {
                // the middle of the device pixel, in the tile's own (logical) units
                let (ux, uy) = ((x as f64 + 0.5) / SCALE as f64, (y as f64 + 0.5) / SCALE as f64);
                let sum: f32 = (0..3).map(|c| (((noise.fractal(c, ux, uy, side) + 1.0) / 2.0) as f32).clamp(0.0, 1.0)).sum();
                tile.push(((GRAIN_GAIN * sum + GRAIN_BIAS).clamp(0.0, 1.0) * 255.0).round() as u8);
            }
        }
        (n, tile)
    })
}

/// `soft-light` (Compositing and Blending): the backdrop `b` under the source `s`, both 0 to 255.
/// A grey of one half leaves the backdrop as it is; lighter lightens it, darker darkens it.
fn soft_light(s: f32, b: f32) -> f32 {
    if s <= 0.5 {
        b - (1.0 - 2.0 * s) * b * (1.0 - b)
    } else {
        let d = if b <= 0.25 { ((16.0 * b - 12.0) * b + 4.0) * b } else { b.sqrt() };
        b + (2.0 * s - 1.0) * (d - b)
    }
}

/// Every pair of a grain value and a channel of the gradient, blended: 256 × 256, made once.
fn soft_light_table() -> &'static [u8] {
    static TABLE: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    TABLE.get_or_init(|| {
        let mut table = Vec::with_capacity(256 * 256);
        for s in 0..256 {
            for b in 0..256 {
                table.push((soft_light(s as f32 / 255.0, b as f32 / 255.0) * 255.0).round().clamp(0.0, 255.0) as u8);
            }
        }
        table
    })
}

/// Is the accent key grained in the look in use (grain or live). Never in `internet`
/// (round 28): its accent is white, and a white key shaded and grained reads as a grey one.
pub fn grained() -> bool {
    // round 29 and the owner on the phone, 3 December: "remove the grain and noise from the
    // buttons ... it looks awful": an accent key is the accent, flat; nothing has a texture
    false
}

/// Does the grain move now (live, and motion not reduced): an application that shows an
/// accent key then draws it again at every step (`grain_wait`, `grain_step`).
pub fn grain_live() -> bool {
    // (no grain is drawn since round 29: a live one would only ask six applications for eight
    // frames a second in which nothing changes, perf-11)
    grained() && look().is("accentKey", "live") && !look().is("reduce", "on")
}

/// The clock of the live grain, in milliseconds since an accent key first asked for it.
fn grain_clock() -> u64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64
}

/// Which of `GRAIN_PLACES` the tile stands at now: always the first unless the grain is live.
pub fn grain_step() -> usize {
    if !grain_live() {
        return 0;
    }
    ((grain_clock() / GRAIN_STEP_MS) % GRAIN_PLACES.len() as u64) as usize
}

/// How long until the live grain steps to its next place (None when it is still): an
/// application that shows an accent key waits at most this long for its next event, then draws
/// the key again if `grain_step` has changed. Steps keep to the clock, eight a second, however
/// late an event wakes the application.
pub fn grain_wait() -> Option<std::time::Duration> {
    grain_live().then(|| std::time::Duration::from_millis(GRAIN_STEP_MS - grain_clock() % GRAIN_STEP_MS))
}

/// The three stops of the light along the key's diagonal: (where, red, green, blue).
fn grain_stops(accent: Color) -> [(f32, [f32; 3]); 3] {
    let ch = |c: Color, at: u32| ((c >> at) & 0xff) as f32;
    let rgb = |f: &dyn Fn(f32) -> f32| [f(ch(accent, 16)), f(ch(accent, 8)), f(ch(accent, 0))];
    [
        (0.0, rgb(&|v| v * (1.0 - GRAIN_LIGHT) + 255.0 * GRAIN_LIGHT)),
        (GRAIN_MIDDLE, rgb(&|v| v)),
        (1.0, rgb(&|v| v * (1.0 - GRAIN_DEEP))),
    ]
}

/// The surface of an accent key in `frame` (device pixels) with corners of `radius` (device
/// pixels), as the look has it: flat in the accent when plain, lit and grained otherwise, the
/// grain's tile at `step` of `GRAIN_PLACES` (from `grain_step`). The corners are those of
/// `Canvas::round_rect`.
pub fn accent_surface(cv: &mut Canvas, frame: Rect, radius: f32, step: usize) {
    grain_surface(cv, frame, radius, b().accent, step);
}

/// `accent_surface` in an accent of another dress (the agent's window, whose roles are the
/// look's `opposite`): the same light and grain over `accent`.
pub fn grain_surface(cv: &mut Canvas, frame: Rect, radius: f32, accent: Color, step: usize) {
    if !grained() {
        cv.round_rect(frame, radius, accent);
        return;
    }
    let area = frame.intersect(cv.clip());
    if area.is_empty() {
        return;
    }
    // the light runs at 135°: it depends on x + y only, so it is worked out once per diagonal,
    // into a buffer kept from one key to the next (no allocation while a key is redrawn)
    thread_local! {
        static LIGHT: std::cell::RefCell<Vec<[u8; 3]>> = const { std::cell::RefCell::new(Vec::new()) };
    }
    let (w, h) = (frame.width(), frame.height());
    let stops = grain_stops(accent);
    LIGHT.with_borrow_mut(|light| {
        light.clear();
        light.extend((0..(w + h).max(1)).map(|d| {
            // a pixel's middle, from the middle of the frame, along the gradient's line
            let t = (0.5 + (d as f32 + 1.0 - (w + h) as f32 / 2.0) / (w + h) as f32).clamp(0.0, 1.0);
            let ((t0, c0), (t1, c1)) = if t <= stops[1].0 { (stops[0], stops[1]) } else { (stops[1], stops[2]) };
            let k = (t - t0) / (t1 - t0);
            [0, 1, 2].map(|i| (c0[i] + (c1[i] - c0[i]) * k).round().clamp(0.0, 255.0) as u8)
        }));
        let (n, tile) = grain_tile();
        let n = *n;
        let table = soft_light_table();
        let (ox, oy) = GRAIN_PLACES[step % GRAIN_PLACES.len()];
        let (ox, oy) = (px(ox), px(oy));
        // the corners, as `Canvas::round_rect` cuts them
        let ri = (radius.ceil() as i32).min(w / 2).min(h / 2).max(0);
        let radius = radius.min(ri as f32);
        for y in area.y0..area.y1 {
            let row = &tile[(y - frame.y0 - oy).rem_euclid(n as i32) as usize * n..][..n];
            let corner_y = if y < frame.y0 + ri { Some(frame.y0 as f32 + radius) } else if y >= frame.y1 - ri { Some(frame.y1 as f32 - radius) } else { None };
            // the tile's column and the diagonal of the first pixel, then one step at a time
            let mut tx = (area.x0 - frame.x0 - ox).rem_euclid(n as i32) as usize;
            let mut d = ((area.x0 - frame.x0) + (y - frame.y0)) as usize;
            let line = y as usize * cv.w;
            for x in area.x0..area.x1 {
                let s = row[tx] as usize * 256;
                let c = light[d];
                let colour = 0xff00_0000 | (table[s + c[0] as usize] as u32) << 16 | (table[s + c[1] as usize] as u32) << 8 | table[s + c[2] as usize] as u32;
                let corner_x = if x < frame.x0 + ri { Some(frame.x0 as f32 + radius) } else if x >= frame.x1 - ri { Some(frame.x1 as f32 - radius) } else { None };
                match (corner_x, corner_y) {
                    (Some(cx), Some(cy)) => {
                        let e = ((x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - cy).powi(2)).sqrt() - radius;
                        cv.blend(x, y, colour, (0.5 - e).clamp(0.0, 1.0));
                    }
                    _ => cv.px[line + x as usize] = colour,
                }
                tx += 1;
                if tx == n {
                    tx = 0;
                }
                d += 1;
            }
        }
    });
}

/// The plate of a key in a tone, as `key` draws it (the travel of a pressed key is the
/// caller's): for every tone but the accent a plate in its fill; the accent key is
/// `accent_surface`, pressed or not (in the reference the grain lies over the pressed tone too:
/// a pressed accent key shows its travel). An application that draws its own key with
/// `key_tones` takes its plate from here.
pub fn key_plate(cv: &mut Canvas, frame: Rect, tone: Tone, pressed: impl Into<f32>) {
    let (fill, _) = key_tones(tone, pressed);
    match (tone, fill) {
        (Tone::Accent, _) if grained() => accent_surface(cv, frame, look().corner.key * SCALE, grain_step()),
        (_, Some(fill)) => super::plate(cv, frame, fill),
        _ => {}
    }
}

/// A key with a word, an icon, or both. A key one module high (a large key) sets its word in
/// `title` (in `heading` when keys are compact); with `keys: split` the word stands at the
/// left and the icon, a little smaller, at the right. A pressed key travels 2 px per edge,
/// and what is on it goes with it: its word and its icon shrink by the same ratio round the
/// same middle (the owner, 3 December: the press "doesn't apply to icon and text inside").
#[allow(clippy::too_many_arguments)]
pub fn key(cv: &mut Canvas, f: &Typography, x: f32, y: f32, w: f32, h: f32, word: &str, glyph: Option<&str>, tone: Tone, pressed: bool) {
    key_moving(cv, f, x, y, w, h, word, glyph, tone, pressed, if pressed { super::tokens::press::TRAVEL } else { 0.0 })
}

/// The same key gone down `travel` (from `Presses::travel`: on the spring `press`), what is
/// on it shrinking with it.
#[allow(clippy::too_many_arguments)]
pub fn key_moving(cv: &mut Canvas, f: &Typography, x: f32, y: f32, w: f32, h: f32, word: &str, glyph: Option<&str>, tone: Tone, pressed: impl Into<f32>, travel: f32) {
    let pressed: f32 = pressed.into();
    let ink = key_tones(tone, pressed).1;
    key_plate(cv, bounds(x + travel, y + travel, w - 2.0 * travel, h - 2.0 * travel), tone, pressed);
    // what the key is (its style, its icon's size) is decided at rest; pressed, all of it is
    // drawn `k` the size round the key's middle
    let large = h > size::CONTROL_LG || (h >= look().key && word.len() > 0 && h >= super::looks::COMPACT_KEY);
    let style = if h <= size::CONTROL_SM { t().caption } else if large { look().key_text() } else { t().label };
    let (pad, gap) = if h <= size::CONTROL_SM { (space::S12, space::S4) } else if h >= size::CONTROL_LG { (space::S24, space::S8) } else { (space::S20, space::S8) };
    // the icon by the key's size, as the reference measures it: 32 in a large key, 24 in a
    // 64 key, 20 in a 48 key, 16 in a small one
    let side = if h <= size::CONTROL_SM { size::ICON_XS } else if large { size::ICON_LG } else if h >= size::CONTROL_LG { size::ICON_MD } else { size::ICON_SM };
    // (with the travel as its spring has it: the glyph cache keeps sizes by the quarter
    // point, so the few between are all it ever holds for a key)
    let k = (h - 2.0 * travel) / h;
    let (x, y, w, h) = (x + w * (1.0 - k) / 2.0, y + h * (1.0 - k) / 2.0, w * k, h * k);
    let style = Style { size: style.size * k, line: style.line * k, ..style };
    let (pad, gap, side) = (pad * k, gap * k, side * k);
    if word.is_empty() {
        if let Some(name) = glyph {
            icon(cv, name, x + (w - side) / 2.0, y + (h - side) / 2.0, side, ink);
        }
        return;
    }
    let text_w = f.width(style, word);
    let top = y + (h - style.line) / 2.0;
    match glyph {
        None => f.label(cv, style, word, x + (w - text_w) / 2.0, top, ink),
        Some(name) if look().is("keys", "split") && w > 2.0 * h => {
            let small = side * look().key_icon_scale;
            f.label(cv, style, word, x + pad, top, ink);
            let right = x + w - pad - side;
            icon(cv, name, right + (side - small) / 2.0, y + (h - small) / 2.0, small, ink);
        }
        Some(name) => {
            let left = x + (w - side - gap - text_w) / 2.0;
            icon(cv, name, left, y + (h - side) / 2.0, side, ink);
            f.label(cv, style, word, left + side + gap, top, ink);
        }
    }
}

/// The large key of a deck, with its picture and its word (`fp-button size="key"`): the
/// plate, its tone and its travel are the shared key's. It keeps the large picture and the
/// word of a large key at any height (over the keyboard it is a control high, and the shared
/// key would then set it as a small one), and the word keeps the tracking of `title` at
/// whatever size the look gives it, as in the reference. Centred, or with `keys: split` the
/// word at the left and the picture, a little smaller, at the right.
#[allow(clippy::too_many_arguments)]
pub fn large_key(cv: &mut Canvas, f: &Typography, frame: (f32, f32, f32, f32), word: &str, glyph: &str, tone: Tone, pressed: bool) {
    large_key_moving(cv, f, frame, word, glyph, tone, pressed, if pressed { super::tokens::press::TRAVEL } else { 0.0 })
}

/// The same large key gone down `travel` (from `Presses::travel`: on the spring `press`), its
/// picture and its word shrinking with it; the tone is the pressed one at once.
#[allow(clippy::too_many_arguments)]
pub fn large_key_moving(cv: &mut Canvas, f: &Typography, (x, y, w, h): (f32, f32, f32, f32), word: &str, glyph: &str, tone: Tone, pressed: impl Into<f32>, travel: f32) {
    let pressed: f32 = pressed.into();
    key_moving(cv, f, x, y, w, h, "", None, tone, pressed, travel);
    let ink = key_tones(tone, pressed).1;
    let look = look();
    // pressed, the picture and the word go with the plate (as in `key`)
    let k = (h - 2.0 * travel) / h;
    let (x, y, w, h) = (x + w * (1.0 - k) / 2.0, y + h * (1.0 - k) / 2.0, w * k, h * k);
    let base = look.key_text();
    let style = Style { tracking_em: t().title.tracking_em, size: base.size * k, line: base.line * k, ..base };
    let (side, gap, pad) = (size::ICON_LG * k, space::S8 * k, space::S24 * k);
    let top = y + (h - style.line) / 2.0;
    if look.is("keys", "split") {
        let small = side * look.key_icon_scale;
        f.label(cv, style, word, x + pad, top, ink);
        icon(cv, glyph, x + w - pad - side + (side - small) / 2.0, y + (h - small) / 2.0, small, ink);
    } else {
        let left = x + (w - side - gap - f.width(style, word)) / 2.0;
        icon(cv, glyph, left, y + (h - side) / 2.0, side, ink);
        f.label(cv, style, word, left + side + gap, top, ink);
    }
}

// ---------------------------------------------------------------- the bar that hands a search to the agent (os.offer)

/// A dot of the build picture is as large as it is surrounded: by none, one … four lit
/// neighbours (`soft` in src/components/dots.js).
const SOFT: [f32; 5] = [0.5, 0.64, 0.8, 0.96, 1.1];

/// The build picture, playing: the film on nine dots, every dot as large as it is surrounded.
/// The shared pictures have no such dot, so the round shapes are drawn here; any other shape
/// of dot is left to the shared picture.
fn build_picture(cv: &mut Canvas, frame: usize, x: f32, y: f32, side: f32, color: Color) {
    let share = match look().settings.get("dots") {
        "round" => art::DOT_ROUND,
        "bold" => art::DOT_BOLD,
        "fine" => art::DOT_FINE,
        _ => 0.0,
    };
    let Some((_, frames)) = art::small_film("build").filter(|_| share > 0.0) else {
        picture(cv, "build", frame, x, y, side, (Hold::Grid, Hold::Grid), color, None);
        return;
    };
    let rows = &frames[frame % frames.len()];
    let lit = |cx: i32, cy: i32| (0..9).contains(&cx) && (0..9).contains(&cy) && rows[cy as usize] >> cx & 1 == 1;
    let pitch = side / 9.0;
    for cy in 0..9 {
        for cx in 0..9 {
            if !lit(cx, cy) {
                continue;
            }
            let near = [(-1, 0), (1, 0), (0, -1), (0, 1)].iter().filter(|(dx, dy)| lit(cx + dx, cy + dy)).count();
            let r = share * pitch / 2.0 * SOFT[near];
            cv.circle((x + (cx as f32 + 0.5) * pitch) * SCALE, (y + (cy as f32 + 0.5) * pitch) * SCALE, r * SCALE, color);
        }
    }
}

/// How high the bar is: the look's large control (64; 52 when compact).
pub fn offer_height() -> f32 {
    look().control_lg
}

/// The frame of the build film `elapsed_ms` after the bar appeared (`fp-dots playing`): frame 0
/// first, then 1 … n − 1 looped at the film's 12 a second.
pub fn offer_frame(elapsed_ms: f64) -> usize {
    let Some((fps, frames)) = art::small_film("build") else { return 0 };
    let n = frames.len();
    if n < 2 || elapsed_ms < 0.0 {
        return 0;
    }
    let i = (elapsed_ms * fps / 1000.0) as usize;
    if i == 0 {
        0
    } else {
        1 + (i - 1) % (n - 1)
    }
}

/// What a search that found nothing offers instead (os.offer in os/shell.js, .os-offer in
/// os/os.css), in every application: one bar that hands the words to the agent, the whole of
/// it the key. At the left the build picture playing, then the verb in ink-2 and the words in
/// quotation marks in ink-1, at the right the accent key with the arrow (round 25: whatever
/// leads to the agent is in the accent). `in_tray`: set into a box (Maps' tray), the bar is
/// key-well. `pressed`: the small key takes the pressed accent; the bar does not move.
#[allow(clippy::too_many_arguments)]
pub fn offer(cv: &mut Canvas, f: &Typography, x: f32, y: f32, w: f32, verb: &str, words: &str, frame: usize, in_tray: bool, pressed: bool) {
    let bx = b();
    let h = offer_height();
    let (square, gap, side) = (space::S40, space::S12, size::ICON_LG);
    plate(cv, bounds(x, y, w, h), if in_tray { bx.key_well } else { bx.key });
    build_picture(cv, frame, x + gap + (square - side) / 2.0, y + (h - side) / 2.0, side, bx.ink_1);
    let heading = t().heading;
    let (text_x, room, top) = (x + gap + square + gap, w - 2.0 * (gap + square + gap), y + (h - heading.line) / 2.0);
    f.label(cv, heading, verb, text_x, top, bx.ink_2);
    let lead = f.width(heading, &format!("{verb} "));
    f.label(cv, heading, &f.fit(heading, &format!("\u{201c}{words}\u{201d}"), room - lead), text_x + lead, top, bx.ink_1);
    let (kx, ky) = (x + w - gap - square, y + (h - square) / 2.0);
    offer_key(cv, bounds(kx, ky, square, square), pressed);
    let glyph = size::ICON_SM;
    icon(cv, "arrow-right", kx + (square - glyph) / 2.0, ky + (square - glyph) / 2.0, glyph, bx.on_accent);
}

/// The bar's own key, which leads to the agent: in the accent, in every application and every
/// theme, and grained as an accent key is (round 25, `.os-offer-key`); pressed it is the
/// pressed accent, flat (`.os-offer:active .os-offer-key` sets the background whole).
fn offer_key(cv: &mut Canvas, frame: Rect, pressed: bool) {
    if pressed {
        plate(cv, frame, b().accent_pressed);
    } else {
        accent_surface(cv, frame, look().corner.key * SCALE, grain_step());
    }
}

/// The whole bar is its key.
pub fn offer_hit(x: f32, y: f32, bar_x: f32, bar_y: f32, w: f32) -> bool {
    x >= bar_x && x < bar_x + w && y >= bar_y && y < bar_y + offer_height()
}

/// Where the bar's film stands in a bar whose top left is (x, y): the only part of the bar
/// that moves by itself (device px). An application redraws and shows only this square when
/// the film steps (perf-8).
pub fn offer_film(x: f32, y: f32) -> Rect {
    let (square, gap, side) = (space::S40, space::S12, size::ICON_LG);
    bounds(x + gap + (square - side) / 2.0, y + (offer_height() - side) / 2.0, side, side)
}

/// The bar's film: started when the bar appears, and again whenever its words change (the
/// reference draws the bar anew on every input; fp-dots then starts at frame 0). It plays at
/// the film's own 12 frames a second: an application waits for `next_change` and draws again
/// when `changed`, not at every frame of the panel (perf-8).
#[derive(Default, Debug)]
pub struct OfferClock(Option<(std::time::Instant, String)>, std::cell::Cell<Option<usize>>, std::cell::Cell<Option<usize>>);

impl OfferClock {
    /// `Some(words)` while the bar is shown, `None` when it is not. True while it plays.
    pub fn track(&mut self, words: Option<&str>) -> bool {
        self.0 = match (words, self.0.take()) {
            (Some(w), Some((at, old))) if old == w => Some((at, old)),
            (Some(w), _) => {
                self.1.set(None);
                self.2.set(None);
                Some((std::time::Instant::now(), w.to_string()))
            }
            (None, _) => {
                self.1.set(None);
                self.2.set(None);
                None
            }
        };
        self.0.is_some()
    }

    /// The frame of the film now, for drawing it (it is remembered as the one drawn).
    pub fn frame(&self) -> usize {
        let frame = self.now();
        self.1.set(Some(frame));
        frame
    }

    fn now(&self) -> usize {
        self.0.as_ref().map_or(0, |(at, _)| offer_frame(offer_held().unwrap_or_else(|| at.elapsed().as_secs_f64() * 1000.0)))
    }

    /// The film is shown and moves (it needs a frame now and then: see `next_change`).
    pub fn playing(&self) -> bool {
        self.0.is_some() && offer_held().is_none()
    }

    /// The film shows another frame than the one last drawn (`frame`).
    pub fn changed(&self) -> bool {
        self.playing() && self.1.get() != Some(self.now())
    }

    /// How long until the film steps to its next frame, or None when it is not shown or held
    /// still: an application with nothing else moving waits this long for its next event.
    /// A frame not drawn yet is asked for at once, once: a bar scrolled out of sight, whose
    /// frame is never drawn, does not keep its application awake.
    pub fn next_change(&self) -> Option<std::time::Duration> {
        let (at, _) = self.0.as_ref().filter(|_| self.playing())?;
        let (fps, _) = art::small_film("build")?;
        if self.changed() && self.2.replace(Some(self.now())) != Some(self.now()) {
            return Some(std::time::Duration::ZERO);
        }
        let ms = at.elapsed().as_secs_f64() * 1000.0;
        let step = 1000.0 / fps;
        let next = ((ms / step).floor() + 1.0) * step;
        // (a hair past the step, so the frame it wakes for has changed)
        Some(std::time::Duration::from_secs_f64((next - ms) / 1000.0 + 0.0002))
    }
}

/// For the pictures of the reference's scenes on the Mac: the film held at one moment
/// (`VIOLET_OFFER_HOLD_MS`), so that the same frame is drawn every time and nothing moves.
#[cfg(target_os = "macos")]
fn offer_held() -> Option<f64> {
    static HELD: std::sync::OnceLock<Option<f64>> = std::sync::OnceLock::new();
    *HELD.get_or_init(|| std::env::var("VIOLET_OFFER_HOLD_MS").ok().and_then(|v| v.parse().ok()))
}

#[cfg(not(target_os = "macos"))]
fn offer_held() -> Option<f64> {
    None
}

// ---------------------------------------------------------------- how much (fp-slider, bar)

/// The icon of a slider that follows its value (HANDOFF 4.4).
pub fn following(name: &'static str, share: f32) -> &'static str {
    let forms: &[&str] = match name {
        "sun" => &["moon", "sun-dim", "sun-half", "sun"],
        "volume" => &["volume-off", "volume-low", "volume"],
        _ => return name,
    };
    if share <= 0.0 {
        return forms[0];
    }
    let n = forms.len();
    forms[(1 + (share * (n as f32 - 1.0) - 0.000001).floor() as usize).min(n - 1)]
}

/// A bar that fills from the left: the value at the left, the icon at the right.
#[allow(clippy::too_many_arguments)]
pub fn slider(cv: &mut Canvas, f: &Typography, x: f32, y: f32, w: f32, share: f32, value: &str, unit: &str, glyph: &'static str) {
    let bx = b();
    let h = size::CONTROL_LG;
    let frame = bounds(x, y, w, h);
    super::tile(cv, frame, bx.key);
    let clip = cv.clip();
    cv.set_clip(clip.intersect(Rect::new(frame.x0, frame.y0, px(x + w * share.clamp(0.0, 1.0)), frame.y1)));
    super::tile(cv, frame, bx.level);
    cv.set_clip(clip);
    let top = y + (h - t().readout_sm.line) / 2.0;
    f.label(cv, t().readout_sm, value, x + layout::PAD, top, bx.ink_1);
    // the unit shares the figure's baseline
    let unit_top = top + (t().readout_sm.line - t().micro.line) / 2.0 + (t().readout_sm.size - t().micro.size) * 0.36;
    f.label(cv, t().micro, unit, x + layout::PAD + f.width(t().readout_sm, value) + space::S2, unit_top, bx.ink_1);
    icon(cv, following(glyph, share), x + w - layout::PAD_LG - size::ICON_MD, y + (h - size::ICON_MD) / 2.0, size::ICON_MD, bx.ink_1);
}

// ---------------------------------------------------------------- small things

/// A status dot.
pub fn lamp(cv: &mut Canvas, cx: f32, cy: f32, side: f32, tone: Color) {
    cv.circle(cx * SCALE, cy * SCALE, side / 2.0 * SCALE, tone);
}

#[cfg(test)]
mod tests {

    /// A key goes down on the spring `press` and comes back on it, not in one frame.
    #[test]
    fn a_key_goes_down_and_comes_back_on_the_press_spring() {
        use super::Presses;
        use crate::faceplate::tokens::press::TRAVEL;
        let p = Presses::default();
        assert_eq!(p.travel(7, true), 0.0, "the first frame it has not moved yet");
        assert!(p.moving());
        std::thread::sleep(std::time::Duration::from_millis(30));
        let part = p.travel(7, true);
        assert!(part > 0.0 && part < TRAVEL * 1.05, "{part}");
        std::thread::sleep(std::time::Duration::from_millis(300));
        let down = p.travel(7, true);
        assert!((down - TRAVEL).abs() < 0.05 && !p.moving(), "{down}");
        // let go: it comes back over frames
        let first = p.travel(7, false);
        assert!(first > TRAVEL * 0.9 && p.moving(), "{first}");
        std::thread::sleep(std::time::Duration::from_millis(400));
        assert_eq!(p.travel(7, false), 0.0);
        assert!(!p.moving());
        // a key never touched stands still
        assert_eq!(p.travel(9, false), 0.0);
        // a key let go and then no longer drawn (its page went) still comes to rest: the
        // screen is not kept drawing for it
        let first = p.travel(9, true);
        std::thread::sleep(std::time::Duration::from_millis(40));
        p.travel(9, false);
        assert!(first == 0.0 && p.moving());
        std::thread::sleep(std::time::Duration::from_millis(400));
        assert!(!p.moving(), "it settled without being drawn");
    }

    /// A key held as its screen went is not drawn again, so `travel` never turns it back:
    /// `let_go` does, from where it is and with its speed (no jump), and `clear` sets every key
    /// at rest at once.
    #[test]
    fn a_key_held_as_its_screen_went_comes_back_when_let_go_or_is_set_at_rest() {
        use super::Presses;
        use crate::faceplate::tokens::press::TRAVEL;
        use std::time::Duration;
        let p = Presses::default();
        p.travel(3, true);
        std::thread::sleep(Duration::from_millis(300));
        assert!(!p.moving(), "held down, at rest");
        // its screen is gone: nothing draws it with the finger off
        p.let_go();
        assert!(p.moving(), "it comes back without being drawn");
        let first = p.travel(3, false);
        assert!(first > TRAVEL * 0.9, "from where it was: {first}");
        std::thread::sleep(Duration::from_millis(400));
        assert!(!p.moving() && p.travel(3, false) == 0.0);
        // part of the way down and let go: it turns where it is
        p.travel(4, true);
        std::thread::sleep(Duration::from_millis(40));
        let part = p.travel(4, true);
        p.let_go();
        let then = p.travel(4, false);
        assert!(then > 0.0 && (then - part).abs() < TRAVEL * 0.5, "{part} {then}");
        // let go twice changes nothing; clear sets it at rest at once
        p.let_go();
        assert!(p.moving());
        p.clear();
        assert!(!p.moving() && p.travel(4, false) == 0.0);
    }

    /// A notice drops in on the opening glide from above the screen, stands for its time
    /// without asking for frames, and goes back up on the closing glide.
    #[test]
    fn a_notice_drops_in_stands_and_goes_back_up() {
        use super::{Dropping, NOTICE_HIGH, NOTICE_TOP};
        use std::time::{Duration, Instant};
        let t0 = Instant::now();
        let mut n = Dropping::new(Duration::from_millis(1800), None, t0);
        assert!(n.moving() && (n.top() + NOTICE_HIGH).abs() < 1e-3, "it starts above the screen");
        n.step(t0 + Duration::from_millis(16), false);
        assert!(n.top() > -NOTICE_HIGH && n.top() < NOTICE_TOP);
        n.step(t0 + Duration::from_millis(1500), false);
        assert!(!n.moving() && n.top() == NOTICE_TOP);
        assert_eq!(n.due(t0 + Duration::from_millis(1500)), Some(Duration::from_millis(300)));
        n.step(t0 + Duration::from_millis(1800), false);
        assert!(n.moving() && !n.gone());
        n.step(t0 + Duration::from_millis(3800), false);
        assert!(n.gone());
        // held for a picture, it stays
        let mut n = Dropping::new(Duration::from_millis(1800), None, t0);
        n.step(t0 + Duration::from_secs(9), true);
        assert!(!n.gone() && n.top() == NOTICE_TOP);
    }

    #[test]
    fn the_offer_film_shows_its_rest_pose_first_then_loops_past_it() {
        // 49 frames at 12 a second: frame 0 first, then 1 … 48 and round again, never 0
        assert_eq!(offer_frame(0.0), 0);
        assert_eq!(offer_frame(84.0), 1);
        assert_eq!(offer_frame(4001.0), 48);
        assert_eq!(offer_frame(4085.0), 1);
        assert!((84..8000).all(|ms| (1..49).contains(&offer_frame(ms as f64))));
    }

    #[test]
    fn the_offer_clock_starts_again_when_the_words_change() {
        let mut c = OfferClock::default();
        assert!(!c.playing());
        assert!(c.track(Some("tides")));
        let first = c.0.as_ref().unwrap().0;
        std::thread::sleep(std::time::Duration::from_millis(2));
        c.track(Some("tides"));
        assert_eq!(c.0.as_ref().unwrap().0, first, "the same words: the film goes on");
        c.track(Some("tide"));
        assert!(c.0.as_ref().unwrap().0 > first, "other words: it starts again");
        assert!(!c.track(None) && !c.playing());
    }

    /// perf-8: the film steps 12 times a second, so an application waits for its next step
    /// (83.3 ms apart), never for every frame of the panel, and draws again only when it has
    /// stepped.
    #[test]
    fn the_offer_film_asks_for_a_frame_only_when_it_steps() {
        use std::time::{Duration, Instant};
        let mut c = OfferClock::default();
        assert_eq!(c.next_change(), None, "not shown: nothing to wait for");
        c.track(Some("tides"));
        assert!(c.changed(), "never drawn: it wants drawing");
        assert_eq!(c.next_change(), Some(Duration::ZERO));
        let first = c.frame();
        assert!(!c.changed(), "drawn: nothing until it steps");
        let wait = c.next_change().unwrap();
        assert!(wait > Duration::ZERO && wait <= Duration::from_micros(83_600), "{wait:?}");
        // at that moment the frame has changed
        std::thread::sleep(wait);
        assert!(c.changed());
        assert_ne!(c.frame(), first);
        // and the steps after it are a twelfth of a second apart
        let t0 = Instant::now();
        let wait = c.next_change().unwrap();
        assert!(wait >= Duration::from_millis(40) && wait <= Duration::from_micros(83_600), "{wait:?}");
        assert!(t0.elapsed() < Duration::from_millis(20));
        // gone: nothing to draw, nothing to wait for
        c.track(None);
        assert!(!c.changed() && c.next_change().is_none());
        // a frame that is never drawn (the bar out of sight) is asked for once, not again and
        // again: the loop then waits for the step after it
        c.track(Some("tides"));
        assert_eq!(c.next_change(), Some(Duration::ZERO));
        assert!(c.changed());
        assert!(c.next_change().unwrap() > Duration::from_millis(40));
    }

    use super::*;
    // (the look is one for the whole process: a test that wears one holds the shared lock,
    // `look::hold_look`, so a test in another module does not change it under it)
    use crate::faceplate::look::{hold_look, settings_from, wear};

    #[test]
    fn a_notice_measures_as_the_reference_and_takes_the_tone_of_a_pressed_box() {
        let _look = hold_look();
        crate::faceplate::look::wear(crate::faceplate::look::settings_from(&[]));
        let f = Typography::load();
        // handoff/screens/notice.json at 0.19: the plate 184 wide, the key 59.13 wide and 4 in
        let ((x, _, w, h), key) = notice_frames(&f, "Note deleted", "", Some("Undo"), NOTICE_TOP);
        let (kx, ky, kw, kh) = key.unwrap();
        // (within 2: the type was set again for Studio, 8 Dec, and the words measure a little narrower)
        assert!((w - 184.0).abs() <= 2.0 && (x - 88.0).abs() <= 1.0 && h == 40.0, "{x} {w}");
        assert!((kw - 59.13).abs() < 0.3 && (kx - 207.75).abs() < 1.0 && kh == 32.0, "{kx} {kw}");
        assert_eq!(ky - NOTICE_TOP, 4.0);
        assert_eq!(raised(), b().key_pressed);
        crate::faceplate::look::wear(crate::faceplate::look::settings_from(&[("ground", "850"), ("box", "700")]));
        assert_eq!(raised(), crate::mix(g().chassis, b().key, 0.42));
        crate::faceplate::look::wear(crate::faceplate::look::settings_from(&[]));
    }

    #[test]
    fn the_head_is_title_8_field_16_as_the_reference_measures_it() {
        let _look = hold_look();
        wear(settings_from(&[]));
        // handoff/screens/settings.json at f0176a7: the field at 98, the first plate at 162
        assert_eq!(head_follows(false), 98.0);
        assert_eq!(head_foot(false, size::CONTROL_MD), 162.0);
        // with nothing after the title, 16 under it (a page's head)
        assert_eq!(head_foot(true, 0.0), title_top(true) + t().readout_md.line + layout::STACK_MD);
    }

    #[test]
    fn a_pages_title_stands_16_under_the_back_key() {
        let _look = hold_look();
        wear(settings_from(&[]));
        // about.json, settings-wifi.json … at a445383: the title's line at 92 under the back
        // key, at 52 on a first screen; the plate 16 under the title (146)
        assert_eq!((title_top(false), title_top(true)), (52.0, 92.0));
        assert_eq!(head_foot(true, 0.0), 146.0);
        // what has no title stands 16 under the bar (notes-note, recorder-detail: 100)
        assert_eq!(page_top(), 100.0);
    }

    /// The device pixels where something other than `under` begins and ends in a row.
    fn ink_span(cv: &Canvas, y: f32, x0: f32, x1: f32, under: Color) -> Option<(f32, f32)> {
        let row = (y * SCALE) as usize * cv.w;
        let hits: Vec<usize> = (px(x0) as usize..px(x1) as usize).filter(|&x| cv.px[row + x] & 0x00ff_ffff != under & 0x00ff_ffff).collect();
        Some((*hits.first()? as f32 / SCALE, (*hits.last()? + 1) as f32 / SCALE))
    }

    #[test]
    fn a_value_with_nothing_after_it_ends_28_from_the_plate() {
        let _look = hold_look();
        wear(settings_from(&[]));
        let f = Typography::load();
        let mut cv = Canvas::new(720, 400);
        // about.json: "VioletOS" ends at 320 in a plate from 12 to 348
        let tops = list(&mut cv, &f, layout::MARGIN, 10.0, FULL, &[Row::new("System").value("VioletOS"), Row::new("Wi-Fi").value("Studio").trail(Trail::Chevron)], None);
        let middle = |i: usize| (tops[i] + tops[i + 1]) / 2.0;
        let (_, end) = ink_span(&cv, middle(0), 200.0, 347.0, b().key).unwrap();
        assert!((end - 320.0).abs() <= 2.0, "{end}"); // (within 2: the type set again for Studio, 8 Dec)
        // with a chevron the chevron's box ends 16 from the edge, as before (its stroke a
        // little inside it), and the value 12 before the box
        let (_, end) = ink_span(&cv, middle(1), 200.0, 347.0, b().key).unwrap();
        assert!((324.0..=332.0).contains(&end), "{end}");
        let (_, end) = ink_span(&cv, middle(1), 200.0, 314.0, b().key).unwrap();
        assert!((end - 304.0).abs() <= 1.0, "{end}");
    }

    #[test]
    fn the_words_not_chosen_are_in_the_boxes_second_ink_on_the_ground_too() {
        let _look = hold_look();
        // a dark ground with light boxes: the ground's second ink would be light on light
        wear(settings_from(&[("ground", "850"), ("box", "100")]));
        let f = Typography::load();
        let mut cv = Canvas::new(720, 200);
        segmented(&mut cv, &f, layout::MARGIN, 10.0, FULL, &["One", "Two"], 0.0, 0, false);
        let y = ((10.0 + size::CONTROL_MD / 2.0) * SCALE) as usize;
        let row = &cv.px[y * 720 + px(200.0) as usize..y * 720 + px(340.0) as usize];
        let darkest = row.iter().map(|p| crate::faceplate::colours::luminance(*p)).fold(1.0, f64::min);
        assert!((darkest - crate::faceplate::colours::luminance(b().ink_2)).abs() < 0.05, "{darkest}");
        wear(settings_from(&[]));
    }

    #[test]
    fn a_window_is_cut_by_its_corners_and_nothing_else() {
        let _look = hold_look();
        wear(settings_from(&[]));
        // round 27: scrolled or not, the inside of a window is left as it is drawn
        let mut cv = Canvas::new(720, 400);
        for (k, p) in cv.px.iter_mut().enumerate() {
            *p = if (k % 720) / 20 % 2 == 0 { 0xffff_ffff } else { 0xff00_0000 };
        }
        let before: Vec<u32> = cv.px.to_vec();
        scroll_window(&mut cv, layout::MARGIN, 20.0, FULL, 160.0, 80.0);
        let changed: Vec<usize> = (0..cv.px.len()).filter(|&i| cv.px[i] != before[i]).collect();
        // only the four corners (8 round) were painted back
        assert!(!changed.is_empty());
        assert!(changed.iter().all(|&i| {
            let (x, y) = ((i % 720) as f32 / SCALE, (i / 720) as f32 / SCALE);
            let near = |a: f32, b: f32| (a - b).abs() <= look().corner.plate + 0.5;
            (near(x, layout::MARGIN) || near(x, layout::MARGIN + FULL)) && (near(y, 20.0) || near(y, 180.0))
        }));
    }

    #[test]
    fn a_group_label_is_a_caption_8_over_its_group() {
        let _look = hold_look();
        wear(settings_from(&[]));
        let f = Typography::load();
        // handoff/screens/icons.json at f0176a7: "Applications" at 162, 16 high, its group at 186
        let mut cv = Canvas::new(720, 400);
        assert_eq!(group_label(&mut cv, &f, "Applications", layout::MARGIN, 162.0, FULL), 186.0);
        assert_eq!(GROUP_GAP, 24.0);
    }

    #[test]
    fn the_search_field_is_a_shade_off_the_boxes() {
        let _look = hold_look();
        // the light default: stone 50 where a box is #F3F2ED; the dark: stone 850 where a box is 800
        wear(settings_from(&[]));
        assert_eq!(field_tone(), b().key_pressed);
        assert_ne!(field_tone(), b().key);
        wear(settings_from(&[("appearance", "dark")]));
        assert_eq!(field_tone(), b().key_well);
        assert_ne!(field_tone(), b().key);
        wear(settings_from(&[]));
    }

    /// Settings' first page scrolled by 44 (handoff/screens/settings-scrolled at f0176a7), drawn
    /// with the shared parts into `VIOLET_DRAW_TO` (720 × 1600, 0xAARRGGBB, little-endian), in
    /// the look `VIOLET_DRAW_LOOK` (`dark` or `elfenbein`; the reference's when unset).
    #[test]
    #[ignore]
    fn draw_a_scrolled_window() {
        let _look = hold_look();
        let Ok(out) = std::env::var("VIOLET_DRAW_TO") else { return };
        let pairs: &[(&str, &str)] = match std::env::var("VIOLET_DRAW_LOOK").as_deref() {
            Ok("dark") => &[("appearance", "dark"), ("ground", "950"), ("box", "900")],
            Ok("elfenbein") => &[("ground", "100"), ("box", "0")],
            _ => &[],
        };
        wear(settings_from(pairs));
        let f = Typography::load();
        let mut cv = Canvas::new(720, 1600);
        ground(&mut cv);
        let foot = head_search(&mut cv, &f, "Settings", false, "Search settings", "", false);
        let scroll = 44.0;
        let bottom = H - HANDSET.safe_bottom;
        let clip = cv.clip();
        cv.set_clip(clip.intersect(bounds(layout::MARGIN, foot, FULL, bottom - foot)));
        let groups: [&[Row]; 3] = [
            &[Row::new("Wi-Fi").icon("wifi").value("Studio").trail(Trail::Chevron), Row::new("Bluetooth").icon("bluetooth").value("Braun LE 1").trail(Trail::Chevron), Row::new("Hotspot").icon("hotspot").value("Off").trail(Trail::Chevron), Row::new("Flight mode").icon("flight").trail(Trail::Switch(0.0))],
            &[Row::new("Agent").icon("agent").value("On").trail(Trail::Chevron), Row::new("Applications").icon("apps").value("8").trail(Trail::Chevron)],
            &[Row::new("Look").icon("look").value("Faceplate").trail(Trail::Chevron), Row::new("Display").icon("sun").trail(Trail::Chevron), Row::new("Sound").icon("volume").trail(Trail::Chevron), Row::new("Touch").icon("touch").trail(Trail::Chevron), Row::new("Privacy").icon("lock").trail(Trail::Chevron)],
        ];
        let mut y = foot - scroll;
        for rows in groups {
            let tops = list(&mut cv, &f, layout::MARGIN, y, FULL, rows, None);
            y = tops[tops.len() - 1] + GROUP_GAP;
        }
        cv.set_clip(clip);
        scroll_window(&mut cv, layout::MARGIN, foot, FULL, bottom - foot, scroll);
        let bytes: Vec<u8> = cv.px.iter().flat_map(|p| p.to_le_bytes()).collect();
        std::fs::write(out, bytes).unwrap();
        wear(settings_from(&[]));
    }

    #[test]
    #[ignore]
    fn print_the_field_tone_of_chosen_colours() {
        let _look = hold_look();
        // os/colours.js: key-field is the pressed step under light boxes, the well's under dark
        for pairs in [&[("ground", "100"), ("box", "0")][..], &[("appearance", "dark"), ("ground", "950"), ("box", "900")][..], &[("ground", "800"), ("box", "700")][..], &[("ground", "300"), ("box", "100")][..], &[("ground", "600"), ("box", "400")][..], &[("ground", "850"), ("box", "100")][..]] {
            wear(settings_from(pairs));
            let bx = b();
            println!("{pairs:?}: key {:08x} pressed {:08x} well {:08x} key_field {:08x}", bx.key, bx.key_pressed, bx.key_well, bx.key_field);
        }
        wear(settings_from(&[]));
    }

    #[test]
    fn the_grain_is_one_stitched_tile_of_grey_noise_lying_about_the_middle() {
        let (n, tile) = grain_tile();
        assert_eq!((*n, tile.len()), (192, 192 * 192));
        // the same every time (seed 0)
        assert_eq!(Turbulence::new(0).fractal(1, 3.25, 7.5, 96.0), Turbulence::new(0).fractal(1, 3.25, 7.5, 96.0));
        // grey about the middle, lightening and darkening
        let mean = tile.iter().map(|&v| v as f32).sum::<f32>() / tile.len() as f32;
        assert!((mean - 128.0).abs() < 20.0, "{mean}");
        assert!(tile.iter().any(|&v| v < 64) && tile.iter().any(|&v| v > 192));
        // stitched: the noise one tile further on is the noise here (the lattice wraps once:
        // within the last cell of the next tile it no longer would, nor need it)
        let t = Turbulence::new(0);
        for (x, y) in [(0.25, 10.0), (40.5, 3.0), (90.0, 60.0)] {
            assert!((t.fractal(0, x, y, 96.0) - t.fractal(0, x + 96.0, y, 96.0)).abs() < 1e-9);
            assert!((t.fractal(2, x, y, 96.0) - t.fractal(2, x, y + 96.0, 96.0)).abs() < 1e-9);
        }
    }

    #[test]
    fn soft_light_lightens_and_darkens_and_a_middle_grey_changes_nothing() {
        for b in [0.1, 0.35, 0.8] {
            assert!((soft_light(0.5, b) - b).abs() < 1e-6);
            assert!(soft_light(0.9, b) > b && soft_light(0.1, b) < b);
        }
        assert_eq!(soft_light(1.0, 1.0), 1.0);
        assert_eq!(soft_light(0.0, 0.0), 0.0);
    }

    #[test]
    fn the_accent_key_is_the_accent_flat_whatever_was_chosen() {
        // round 29 and the owner, 3 December: no grain and no light on keys; a look that still
        // says grain or live draws the accent flat all the same
        let _look = hold_look();
        let frame = Rect::new(20, 20, 692, 182);
        for chosen in ["plain", "grain", "live"] {
            wear(settings_from(&[("accentKey", chosen)]));
            assert!(!grained());
            let mut key = Canvas::new(720, 200);
            key_plate(&mut key, frame, Tone::Accent, false);
            let mut flat = Canvas::new(720, 200);
            super::super::plate(&mut flat, frame, b().accent | 0xff00_0000);
            assert!(key.px[..] == flat.px[..], "{chosen}");
        }
        wear(settings_from(&[]));
    }

    #[test]
    fn every_accent_key_takes_the_grain_and_the_bar_that_offers_the_agent_too() {
        let _look = hold_look();
        wear(settings_from(&[]));
        let f = Typography::load();
        let accent = b().accent | 0xff00_0000;
        // a key in the accent tone is the grained surface; other tones stay flat
        let mut cv = Canvas::new(720, 300);
        key(&mut cv, &f, 12.0, 10.0, 336.0, 64.0, "", None, Tone::Accent, false);
        let mut surface = Canvas::new(720, 300);
        accent_surface(&mut surface, bounds(12.0, 10.0, 336.0, 64.0), look().corner.key * SCALE, 0);
        assert!(cv.px.iter().eq(surface.px.iter()));
        let mut strong = Canvas::new(720, 300);
        key(&mut strong, &f, 12.0, 10.0, 336.0, 64.0, "", None, Tone::Strong, false);
        assert_eq!(strong.get(px(180.0), px(40.0)), b().strong | 0xff00_0000);
        // the offer's own key: the accent, grained, the arrow in the print on the accent
        let mut bar = Canvas::new(720, 300);
        let (x, y, w) = (layout::MARGIN, 20.0, FULL);
        offer(&mut bar, &f, x, y, w, "Build", "tides", 0, false, false);
        let h = offer_height();
        let (kx, ky) = (x + w - space::S12 - space::S40, y + (h - space::S40) / 2.0);
        let mut key_alone = Canvas::new(720, 300);
        accent_surface(&mut key_alone, bounds(kx, ky, space::S40, space::S40), look().corner.key * SCALE, 0);
        assert_eq!(bar.get(px(kx + 3.0), px(ky + 3.0)), key_alone.get(px(kx + 3.0), px(ky + 3.0)));
        // in the tray too
        let mut tray = Canvas::new(720, 300);
        offer(&mut tray, &f, x, y, w, "Build", "tides", 0, true, false);
        assert_eq!(tray.get(px(kx + 3.0), px(ky + 3.0)), key_alone.get(px(kx + 3.0), px(ky + 3.0)));
        // pressed, the pressed accent, flat
        let mut held = Canvas::new(720, 300);
        offer(&mut held, &f, x, y, w, "Build", "tides", 0, false, true);
        assert_eq!(held.get(px(kx + 3.0), px(ky + 3.0)), b().accent_pressed | 0xff00_0000);
        // and plain, the accent flat
        wear(settings_from(&[("accentKey", "plain")]));
        let mut plain = Canvas::new(720, 300);
        offer(&mut plain, &f, x, y, w, "Build", "tides", 0, false, false);
        assert_eq!(plain.get(px(kx + 3.0), px(ky + 3.0)), accent);
        wear(settings_from(&[]));
    }

    /// The live grain would step eight times a second; since round 29 no grain is drawn at all
    /// (`grained` is false), so even with `accentKey: live` it steps nowhere and asks no
    /// application for frames (perf-11: six applications redrew eight times a second for a
    /// grain that was not there). Round 4 changed this test: it asked for the old steps.
    #[test]
    fn the_live_grain_steps_eight_times_a_second_unless_motion_is_reduced() {
        let _look = hold_look();
        assert_eq!(GRAIN_PLACES.len() as u64 * GRAIN_STEP_MS, 500);
        wear(settings_from(&[("accentKey", "live")]));
        assert!(!grained());
        assert!(!grain_live() && grain_wait().is_none() && grain_step() == 0);
        wear(settings_from(&[("accentKey", "live"), ("reduce", "on")]));
        assert!(!grain_live() && grain_step() == 0 && grain_wait().is_none());
        wear(settings_from(&[]));
        assert!(grain_wait().is_none());
        wear(settings_from(&[]));
    }

    /// The large key on the spring: at rest and all the way down it is the large key, between
    /// the two its plate stands part of the way in.
    #[test]
    fn a_large_key_on_its_way_down_is_the_large_key_at_either_end() {
        let _look = hold_look();
        wear(settings_from(&[]));
        let f = Typography::load();
        let frame = (layout::MARGIN, 10.0, FULL, 64.0);
        let draw = |pressed: bool, travel: Option<f32>| {
            let mut cv = Canvas::new(720, 200);
            match travel {
                Some(t) => large_key_moving(&mut cv, &f, frame, "New note", "plus", Tone::Strong, pressed, t),
                None => large_key(&mut cv, &f, frame, "New note", "plus", Tone::Strong, pressed),
            }
            cv
        };
        use super::super::tokens::press::TRAVEL;
        assert!(draw(false, None).px[..] == draw(false, Some(0.0)).px[..]);
        assert!(draw(true, None).px[..] == draw(true, Some(TRAVEL)).px[..]);
        // half way: the pressed tone at once, the plate's edge one pixel in (two device pixels)
        let half = draw(true, Some(TRAVEL / 2.0));
        let mid = px(10.0 + 32.0);
        assert_eq!(half.get(px(layout::MARGIN), mid), Canvas::new(720, 200).get(0, 0), "the edge has come in");
        assert_eq!(half.get(px(layout::MARGIN + TRAVEL / 2.0) + 1, mid), b().strong_pressed | 0xff00_0000);
        assert!(half.px[..] != draw(true, None).px[..]);
        wear(settings_from(&[]));
    }

    #[test]
    fn the_four_cuts_of_the_switch_measure_as_the_handoff_says() {
        let _look = hold_look();
        // ink 52 × 28 · tight 50 × 28 · slim 48 × 24 · soft 48 × 28 (HANDOFF 5.6)
        for (cut, size) in [("ink", (52.0, 28.0)), ("tight", (50.0, 28.0)), ("slim", (48.0, 24.0)), ("soft", (48.0, 28.0))] {
            wear(settings_from(&[("switchStyle", cut)]));
            assert_eq!(switch_size(), size, "{cut}");
        }
        wear(settings_from(&[]));
    }

    #[test]
    fn an_icon_follows_its_value() {
        assert_eq!(following("sun", 0.0), "moon");
        assert_eq!(following("sun", 0.2), "sun-dim");
        assert_eq!(following("sun", 0.66), "sun-half");
        assert_eq!(following("sun", 1.0), "sun");
        assert_eq!(following("volume", 0.5), "volume-low");
        assert_eq!(following("volume", 0.51), "volume");
    }

    #[test]
    fn a_touch_finds_its_segment() {
        assert_eq!(segment_at(20.0, 12.0, 336.0, 5), 0);
        assert_eq!(segment_at(340.0, 12.0, 336.0, 5), 4);
        assert_eq!(segment_at(181.0, 12.0, 336.0, 2), 1);
    }

    /// (9 Dec) Words in a pill never wrap and never grow it: one line, cut with "…" to the room.
    #[test]
    fn words_in_a_pill_stand_on_one_line_cut_with_an_ellipsis() {
        let _look = hold_look();
        wear(settings_from(&[]));
        let f = Typography::load();
        let style = t().label;
        let long = "Tide table for the Elbe at Hamburg,\nwith the moon";
        for w in [40.0, 120.0, 200.0, 336.0] {
            let line = one_line_text(&f, style, long, w);
            assert!(!line.contains('\n') && !line.contains("  "), "{line:?}");
            assert!(f.width(style, &line) <= w, "{line:?} wider than {w}");
            let whole = f.width(style, "Tide table for the Elbe at Hamburg, with the moon");
            assert_eq!(line.ends_with('\u{2026}'), whole > w, "{line:?}");
        }
        // what fits is left alone (its spaces made one)
        assert_eq!(one_line_text(&f, style, "Hotspot", 200.0), "Hotspot");
        assert_eq!(one_line_text(&f, style, "Phone\n  Link", 200.0), "Phone Link");
    }
}

#[cfg(test)]
mod press_tests {
    use super::*;
    use std::time::Duration;

    /// (item 38) UIButton's press: all of the pressed tone at once while held, back over 0.25 s on
    /// ease-in-out once let go, never faded on the way down.
    #[test]
    fn a_press_shows_at_once_and_fades_back_over_a_quarter_second() {
        assert_eq!(released(Duration::ZERO), 1.0);
        assert!((released(Duration::from_millis(125)) - 0.5).abs() < 0.01, "half way at half the time (ease-in-out)");
        assert!(released(Duration::from_millis(25)) > 0.97, "it leaves gently");
        assert_eq!(released(Duration::from_millis(250)), 0.0);
        assert_eq!(toned(0xFFF0F0F0, 0xFFE8E8E8, 0.0), 0xFFF0F0F0);
        assert_eq!(toned(0xFFF0F0F0, 0xFFE8E8E8, 1.0), 0xFFE8E8E8);
        let presses = Presses::default();
        assert_eq!(presses.tone(7, true), 1.0, "under the finger: at once");
        assert_eq!(presses.tone(7, false), 1.0, "let go: it begins to fade from here");
        assert!(presses.moving(), "frames are asked for while it fades");
        std::thread::sleep(Duration::from_millis(280));
        assert_eq!(presses.tone(7, false), 0.0);
        assert!(!presses.moving());
        let fading = Fading::default();
        fading.see(Some(3));
        assert_eq!((fading.tone(3), fading.tone(4)), (1.0, 0.0));
        fading.see(None);
        assert!(fading.tone(3) > 0.9 && fading.moving());
        std::thread::sleep(Duration::from_millis(280));
        assert_eq!(fading.tone(3), 0.0);
        assert!(!fading.moving());
    }
}
