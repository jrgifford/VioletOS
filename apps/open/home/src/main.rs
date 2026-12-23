//! Home: installed applications, search, and the voice agent on the Faceplate tile grid.
mod app_remove;
mod bento;
mod build;
mod carry;
#[cfg(test)]
mod carrysim;
mod clock;
mod edit;
mod foot;
mod games;
mod glide;
mod hand;
mod hold;
mod key;
mod land;
mod mac_offer;
mod press;
mod pull;
mod remove;
mod rename;
mod sheet;
mod still;
mod tile;
mod tremble;
mod ui;
mod update_card;
mod whats_new;

use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use clock::Glance;
use violet::{
    device::{KEY_DOWN, KEY_POWER, TOUCH_DOWN, TOUCH_MOVE, TOUCH_UP},
    Canvas, Fonts, Rect, Screen,
};

struct Drag {
    start_x: i32,
    start_y: i32,
    began: Instant,
    tile: Option<usize>,
    grab_offset: Option<(i32, i32)>,
    exchanged: Option<(Instant, usize, i32, i32)>,
    start_scroll: f32,
    search_pull: Option<f32>,
    search_pull_blocked: bool,
    /// in search: the field and what was found stretched by this finger (`search_pull` set)
    stretch: bool,
    /// the finger's samples by the touch's own time, for the speed it lets go with
    trail: carry::Trail,
    /// where the finger is now (device px)
    at: (i32, i32),
    moved: bool,
}

/// The touch's own time of an event (µs), as the Scroller reads it.
fn stamp(e: &violet::Event) -> u64 {
    violet::faceplate::scroll::stamp(e.t_us, Instant::now())
}

/// The carried tile's middle is well inside another tile (its inner 60 %) and the last
/// exchange has settled (280 ms, or the tile has moved on by 28): the two change places and
/// every other tile glides to where it now stands on edit mode's curve (os/shell.js › carry:
/// `state.order = ids; save(); glide(relayout)`); the carried one is drawn apart over them.
#[allow(clippy::too_many_arguments)]
fn exchange(home: &mut bento::Home, s: &mut ui::State, d: &mut Drag, grab: (i32, i32), fonts: &Fonts, stage: &mut glide::Stage, gliding: &mut Option<glide::Glide>, flat: &mut Option<glide::Still>, was_flat: &mut Option<glide::Still>, now: Instant) {
    let Some(i) = d.tile.filter(|&i| i < s.apps.len()) else { return };
    let Some(tile) = home.tile_rect(i) else { return };
    let cx = d.at.0 - grab.0 + tile.width() / 2;
    let cy = d.at.1 - grab.1 + tile.height() / 2;
    let target = (0..s.apps.len()).filter(|&n| n != i).find(|&n| {
        let r = home.tile_rect(n).unwrap();
        cx >= r.x0 + r.width() / 5 && cx <= r.x1 - r.width() / 5 && cy >= r.y0 + r.height() / 5 && cy <= r.y1 - r.height() / 5
    });
    let Some(to) = target.filter(|&n| d.exchanged.is_none_or(|(at, undo, x, y)| {
        now.saturating_duration_since(at) >= Duration::from_millis(280) && (n != undo || ((cx - x) as f32).hypot((cy - y) as f32) >= violet::faceplate::SCALE * 28.)
    })) else { return };
    d.exchanged = Some((now, i, cx, cy));
    let from = gliding.as_ref().map_or_else(|| home.rects(&s.apps), |g| g.rects(home, s, now));
    let item = s.apps.remove(i);
    s.apps.insert(to, item);
    d.tile = Some(to);
    home.layout.order = s.apps.iter().map(|a| a.name.clone()).collect();
    home.arrange_for(&s.apps, s);
    let tiles = Rect::new(0, violet::faceplate::px(bento::FIELD_Y), violet::W as i32, violet::H as i32);
    let still = flat.take().or_else(|| was_flat.take());
    *gliding = Some(glide::Glide::start(home, s, fonts, stage, tiles, from, None, still, gliding.take(), now));
    // the others make room
    violet::haptic("tick");
}

/// Home scrolled by `shift` device px (positive: the tiles went up) under a carried tile: edit
/// mode's still picture is moved with it and only the strip that comes into view is drawn.
fn shift_still(st: &mut glide::Still, shift: i32, home: &mut bento::Home, s: &ui::State, fonts: &Fonts, tiles: Rect) {
    let c = &mut st.canvas;
    let w = c.w;
    let (y0, y1) = (tiles.y0 as usize, tiles.y1 as usize);
    let n = shift.unsigned_abs() as usize;
    let strip = if n >= y1 - y0 {
        tiles
    } else if shift > 0 {
        violet::canvas::copy_within_u32(&mut c.px, (y0 + n) * w, y1 * w, y0 * w);
        Rect::new(0, tiles.y1 - n as i32, tiles.x1, tiles.y1)
    } else {
        violet::canvas::copy_within_u32(&mut c.px, y0 * w, (y1 - n) * w, (y0 + n) * w);
        Rect::new(0, tiles.y0, tiles.x1, tiles.y0 + n as i32)
    };
    home.still = true;
    c.set_clip(strip);
    home.draw(c, fonts, s, strip);
    c.reset_clip();
    home.still = false;
    st.rects = home.rects(&s.apps);
}

/// The tile drawn apart has come down where it belongs (or has to be put there now): it goes
/// back into edit mode's still picture, or into the glide under way.
#[allow(clippy::too_many_arguments)]
fn fold_carry(cr: carry::Carry, home: &mut bento::Home, s: &ui::State, gliding: &mut Option<glide::Glide>, flat: &mut Option<glide::Still>, stage: &mut glide::Stage, tiles: Rect) {
    home.apart.retain(|n| *n != cr.name);
    let name = cr.name.clone();
    let Some(i) = s.apps.iter().position(|a| a.name == name) else { return };
    let Some(cell) = home.tile_rect(i) else { return };
    let (mut sprite, grown) = cr.into_canvases();
    if let Some(c) = grown {
        stage.keep(c);
    }
    if (sprite.w as i32, sprite.h as i32) != (cell.width(), cell.height()) {
        stage.keep(sprite);
        match glide::draw_alone_in(home, s, i, stage.canvas(cell.width().max(1) as usize, cell.height().max(1) as usize)) {
            Some(sp) => sprite = sp,
            None => {
                drop_still(flat, stage);
                return;
            }
        }
    }
    if let Some(g) = gliding.as_mut() {
        g.adopt(&name, sprite);
    } else if let Some(st) = flat.as_mut() {
        glide::blit(&mut st.canvas, &sprite, cell.x0, cell.y0, tiles);
        st.rects.insert(name, cell);
        stage.keep(sprite);
    }
}

/// Tile `i`, standing at `cell`, is picked up: its pixels, taken from edit mode's still
/// picture where it stands in it (a tile cut off by the glass's edge is drawn on its own), and
/// its place in the still picture left as ground: the others tremble on under it. Only a still
/// picture that does not have it where it stands is given up (drawn anew on the next frame).
/// While the tiles glide its pixels are the glide's own (it stops drawing it: it is apart).
#[allow(clippy::too_many_arguments)]
fn lift(home: &bento::Home, s: &ui::State, flat: &mut Option<glide::Still>, gliding: &mut Option<glide::Glide>, stage: &mut glide::Stage, i: usize, cell: Rect, tiles: Rect) -> Option<Canvas> {
    let name = &s.apps.get(i)?.name;
    let alone = |stage: &mut glide::Stage| glide::draw_alone_in(home, s, i, stage.canvas(cell.width().max(1) as usize, cell.height().max(1) as usize));
    if let Some(sprite) = gliding.as_mut().and_then(|g| g.take_sprite(name, cell)) {
        return Some(sprite);
    }
    let Some(st) = flat.as_mut().filter(|st| st.rects.get(name) == Some(&cell)) else {
        drop_still(flat, stage);
        return alone(stage);
    };
    let sprite = if tiles.intersect(cell) == cell { Some(glide::cut(stage, &st.canvas, cell)) } else { alone(stage) };
    match sprite {
        // (taken out of the still picture only when it is carried: a tile that could not be
        // drawn apart is not, and must not go missing from the picture)
        Some(_) => st.canvas.fill(cell.intersect(tiles), violet::faceplate::g().chassis),
        None => drop_still(flat, stage),
    }
    sprite
}

/// Edit mode's still picture is given up (drawn anew on the next frame): its canvas is kept
/// for that (a new one is fresh memory, written page by page).
fn drop_still(flat: &mut Option<glide::Still>, stage: &mut glide::Stage) {
    if let Some(st) = flat.take() {
        stage.keep_screen(st.canvas);
    }
}

/// The tile carried (or coming down) is not drawn apart any more, nor put anywhere: what it
/// stood in is drawn anew.
fn drop_carry(carry: &mut Option<carry::Carry>, home: &mut bento::Home, flat: &mut Option<glide::Still>, stage: &mut glide::Stage) {
    if let Some(cr) = carry.take() {
        home.apart.retain(|n| *n != cr.name);
    }
    drop_still(flat, stage);
}

/// Edit mode begins: `c` holds Home at rest (but in `redo`, drawn at rest here: a tile pressed
/// or taking its landing); edit mode's marks are laid over it (still.rs) and its tiles' part is
/// edit mode's still picture. `home.editing` is set.
fn enter_edit(c: &mut Canvas, home: &mut bento::Home, s: &ui::State, fonts: &Fonts, stage: &mut glide::Stage, redo: &[Rect], tiles: Rect) -> glide::Still {
    unblur(c);
    c.reset_clip();
    home.editing = false;
    home.still = true;
    for &r in redo {
        home.draw(c, fonts, s, r);
    }
    home.still = false;
    // (9 Dec, on the phone: the first-run foot stayed under edit mode's Done with a size key laid on it) edit mode has no
    // foot: its rows are drawn as edit mode draws them, the tiles under it, before the marks are laid
    if s.setup_shown() {
        let foot = setup_rows(c);
        home.editing = true;
        home.still = true;
        home.draw(c, fonts, s, foot);
        home.still = false;
        home.editing = false;
        c.reset_clip();
    } else if crate::key::form().is_some() && !home.searching {
        // Clear the resting `Ask Violet` bar & bottom fade before capturing the edit-mode still canvas.
        home.editing = true;
        home.still = true;
        home.draw(c, fonts, s, crate::key::area());
        home.still = false;
        home.editing = false;
        c.reset_clip();
    }
    let all = c.bounds();
    still::mark(c, home, s, fonts, all);
    let mut canvas = stage.screen();
    canvas.copy_rows(c, tiles.y0, tiles.y1);
    glide::Still { canvas, rects: home.rects(&s.apps) }
}

/// Every tile of Home stands in `still` where it stands now (as far as it is in sight), and
/// nothing else is in it.
fn still_fits(still: &glide::Still, home: &bento::Home, s: &ui::State, tiles: Rect) -> bool {
    let shown = |r: &Rect| r.touches(tiles);
    s.apps.iter().enumerate().all(|(i, a)| home.tile_rect(i).is_none_or(|r| !shown(&r) || still.rects.get(&a.name) == Some(&r)))
        && still.rects.iter().all(|(name, r)| !shown(r) || s.apps.iter().any(|a| a.name == *name))
}

/// Edit mode ends (Done): Home at rest made from its still picture (still.rs: the marks taken
/// away); Home drawn whole was 50 ms on the phone. `home.editing` is cleared.
fn leave_edit(c: &mut Canvas, home: &mut bento::Home, s: &ui::State, fonts: &Fonts, still: &glide::Still, tiles: Rect) {
    unblur(c);
    c.reset_clip();
    c.copy_rows(&still.canvas, tiles.y0, tiles.y1);
    let all = c.bounds();
    still::unmark(c, home, s, fonts, all);
    // Edit buttons protrude above the first row even at scroll=0. The still
    // canvas restores only the tiles, so redraw this small top band as well.
    if tiles.y0 > 0 {
        let band = Rect::new(0, 0, c.w as i32, tiles.y0);
        home.still = true;
        home.draw(c, fonts, s, band);
        home.still = false;
        c.reset_clip();
    }
    // (9 Dec) the first-run foot comes back at Done: edit mode's still picture had none
    if s.setup_shown() {
        let was = home.editing;
        home.editing = false;
        let foot = setup_rows(c);
        home.draw(c, fonts, s, foot);
        home.editing = was;
        c.reset_clip();
    } else if !home.foot.shown() && home.key_stands(s) {
        c.set_clip(crate::key::area());
        home.draw_agent_key(c, s);
        c.reset_clip();
    }
    mark_layout_drawn(home, s);
}

/// The rows of Home's first-run foot, from the top of its fade to the screen's foot.
fn setup_rows(c: &Canvas) -> Rect {
    let card = bento::Home::setup_card_rect();
    let over = if violet::faceplate::studio::on() { 0 } else { violet::faceplate::px(bento::Home::SETUP_FADE) };
    Rect::new(0, (card.y0 - over).max(0), c.w as i32, c.h as i32)
}

/// Each tile's width and height (device px), for the canvases edit mode wants.
fn tile_sizes(home: &bento::Home, s: &ui::State) -> Vec<(usize, usize)> {
    (0..s.apps.len()).filter_map(|i| home.tile_rect(i)).map(|r| (r.width().max(0) as usize, r.height().max(0) as usize)).collect()
}

use violet::CITIES;

/// How often a tile that moves with a sound reads its application's level: thirty a second.
const SOUND_PERIOD: Duration = Duration::from_millis(33);
/// How often Home asks for the handset's status (the charge, the wifi, what runs, the minute).
const STATUS_PERIOD: Duration = Duration::from_secs(2);

/// How often Home asks for the agent's state: quickly while it is active.
fn agent_period(s: &ui::State) -> Duration {
    Duration::from_millis(if s.agent.active() { 120 } else { 500 })
}

/// Return a finished or replaced `Press`'s pooled tile canvas to `stage`.
fn drop_press(press: &mut Option<press::Press>, stage: &mut glide::Stage) {
    if let Some(p) = press.take() {
        stage.keep(p.into_canvas());
    }
}

/// Return a finished or replaced `Landing`'s pooled tile canvas to `stage`.
fn drop_landing(landing: &mut Option<land::Landing>, stage: &mut glide::Stage) {
    if let Some(l) = landing.take() {
        stage.keep(l.into_canvas());
    }
}

/// Background sound-level poller state: sleeps with 0 CPU when inactive or no audio app runs.
struct SoundWatch {
    active: bool,
    apps: Vec<String>,
}

type SoundSample = (Instant, Vec<(String, Option<f32>)>);

/// Spawn the background sound-level poller so `violet::faceplate::sound_of()` never blocks the UI thread.
fn spawn_sound_poller() -> (Arc<(Mutex<SoundWatch>, Condvar)>, Arc<Mutex<Option<SoundSample>>>) {
    let watch = Arc::new((Mutex::new(SoundWatch { active: false, apps: Vec::new() }), Condvar::new()));
    let latest = Arc::new(Mutex::new(None::<SoundSample>));
    let w_bg = Arc::clone(&watch);
    let l_bg = Arc::clone(&latest);
    let _ = std::thread::Builder::new().name("home-sound-poll".into()).spawn(move || {
        let (lock, cvar) = &*w_bg;
        loop {
            let apps = {
                let mut guard = match lock.lock() {
                    Ok(g) => g,
                    Err(e) => e.into_inner(),
                };
                while !guard.active || guard.apps.is_empty() {
                    guard = match cvar.wait(guard) {
                        Ok(g) => g,
                        Err(e) => e.into_inner(),
                    };
                }
                guard.apps.clone()
            };
            let levels: Vec<(String, Option<f32>)> = apps
                .into_iter()
                .map(|name| {
                    let level = violet::faceplate::sound_of(&name);
                    (name, level)
                })
                .collect();
            if let Ok(mut slot) = l_bg.lock() {
                *slot = Some((Instant::now(), levels));
            }
            let guard = match lock.lock() {
                Ok(g) => g,
                Err(e) => e.into_inner(),
            };
            if guard.active && !guard.apps.is_empty() {
                let _ = cvar.wait_timeout(guard, SOUND_PERIOD);
            }
        }
    });
    (watch, latest)
}

/// Update the background sound poller's active flag and watched audio apps (only notifies on change).
fn sync_sound_watch(watch: &Arc<(Mutex<SoundWatch>, Condvar)>, active: bool, apps: &[ui::App], running: &std::collections::HashSet<String>) {
    let (lock, cvar) = &**watch;
    let Ok(mut guard) = lock.try_lock() else { return };
    let want: Vec<String> = if active {
        apps.iter()
            .filter(|a| tells(&a.name) && running.contains(&a.path()))
            .map(|a| a.name.clone())
            .collect()
    } else {
        Vec::new()
    };
    if guard.active != active || guard.apps != want {
        guard.active = active;
        guard.apps = want;
        cvar.notify_one();
    }
}

/// Only these applications' pictures move with a sound: Music (Locomo) and the Recorder.
fn tells(name: &str) -> bool {
    ["music", "recorder", "locomo"].iter().any(|n| name.eq_ignore_ascii_case(n))
}

/// Home's top edge, the glass (round 26; round 27: never faded in, its height follows the
/// scrolling, `violet::faceplate::soft`). Home draws into the screen's own surface, so the
/// sharp rows under the edge are kept here. The glass is drawn anew only when what lies under
/// it has changed (Home scrolled, a part drawn there, the edge grown or the tone chosen anew):
/// at rest the strip on the surface is kept.
struct Edge {
    glass: violet::faceplate::soft::Glass,
    /// the sharp rows under the edge (its whole height)
    clean: Vec<u32>,
    /// the rows of the surface that hold the glass now (0: none)
    rows: usize,
    /// the scroll and the tone the glass on the surface was drawn for
    drawn: (f32, Option<u32>),
}

thread_local! {
    static EDGE: std::cell::RefCell<Edge> = std::cell::RefCell::new(Edge { glass: violet::faceplate::soft::Glass::new(), clean: Vec::new(), rows: 0, drawn: (0.0, None) });
}

/// How far Home has scrolled under its top edge, when the glass is there: whenever Home is in
/// front (in edit mode, pulled down, in search too: the field comes from under it, as the
/// preview's `.os-soft` stands over the field, `soft.hidden = !front`), not while the power
/// sheet stands over it. At rest nothing but the ground lies under the status bar, and the
/// glass of a plain ground is that ground, at no cost (soft.rs).
fn edge_scroll(home: &bento::Home, s: &ui::State) -> Option<f32> {
    if s.sheet.is_some() {
        None
    } else if home.scroll > 0.0 || PULLING.load(std::sync::atomic::Ordering::Relaxed) || !cfg!(target_os = "macos") {
        Some(home.scroll.max(0.0))
    } else {
        // (on the Mac Home prints its own status in those rows, which the band prints on the
        // phone: at rest it is left sharp, as the band is)
        None
    }
}

/// A pull (or search's stretch) draws the frames now: the field passes under the glass.
static PULLING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The ground's tone over the glass with frost (`topEdge`); anything else is glass.
fn edge_tint() -> Option<u32> {
    let look = violet::faceplate::look();
    tint_of(&look.settings, look.ground.chassis)
}

/// `topEdge` read by name: frost lays the ground's tone (`chassis`), glass and anything else
/// nothing.
fn tint_of(settings: &violet::faceplate::look::Settings, chassis: u32) -> Option<u32> {
    settings.is("topEdge", "frost").then_some(chassis)
}

/// The sharp rows back on the screen's surface, before anything reads or moves them.
fn unblur(c: &mut Canvas) {
    EDGE.with(|e| {
        let mut e = e.borrow_mut();
        if e.rows > 0 {
            let n = e.rows * c.w;
            violet::canvas::copy_u32(&mut c.px[..n], &e.clean[..n]);
            e.rows = 0;
        }
    });
}

/// Restores sharp top-edge rows if a partial redraw rect `r` intersects the blurred top edge,
/// so bounding-box unions (`dirty = dirty.union(r)`) can never bake blurred pixels into `EDGE.clean`.
fn unblur_if_touched(c: &mut Canvas, r: Rect) {
    let touched = EDGE.with(|e| {
        let rows = e.borrow().rows as i32;
        rows > 0 && r.y0 < rows && r.y1 > 0
    });
    if touched {
        unblur(c);
    }
}

/// A pull begun on what the screen shows now, sharp: the glass is taken off first, so blurred
/// rows never become the pull's picture.
fn begin_pull(c: &mut Canvas, home: &mut bento::Home, s: &ui::State, fonts: &Fonts) -> pull::Pull {
    unblur(c);
    pull::Pull::begin(home, s, fonts, c)
}

/// Search closes by a touch (beside the results, the bottom edge, a result chosen): on the
/// one movement, from where it is (a stretch on its way back too). What was typed is cleared
/// once the pull has taken search as it stands.
fn close_search(pull: &mut Option<pull::Pull>, c: &mut Canvas, home: &mut bento::Home, s: &ui::State, fonts: &Fonts) {
    let p = pull.get_or_insert_with(|| begin_pull(c, home, s, fonts));
    p.ready_to_close(home, s, fonts);
    p.settle(false, 0.);
    home.query.clear();
    home.searching = false;
}

/// (9 Dec) The agent's key laid again over what a tile pressed or landing drew into `r` by itself
/// at Home's foot (key.rs: its fade blended once over what is there).
fn over_key_only(c: &mut Canvas, home: &bento::Home, s: &ui::State, r: Rect) {
    let part = r.intersect(key::area());
    if part.is_empty() || !home.key_stands(s) {
        return;
    }
    let previous = c.clip();
    c.set_clip(previous.intersect(part));
    home.draw_agent_key(c, s);
    c.set_clip(previous);
}

/// (9 Dec) What stands still at Home's foot laid again over what a tile drew into `r` by itself:
/// the agent's key, and the first-run card (it stood over a pressed or landing tile's corner
/// with the tile's own pixels through it).
fn over_key(c: &mut Canvas, home: &bento::Home, s: &ui::State, r: Rect) {
    over_key_only(c, home, s, r);
    if s.setup_shown() && !home.editing {
        let part = r.intersect(bento::Home::setup_card_rect());
        if !part.is_empty() {
            let previous = c.clip();
            c.set_clip(previous.intersect(part));
            home.draw_setup(c, s);
            c.set_clip(previous);
        }
    }
}

/// Present `r`, with the glass over the top as Home has it now.
fn show(c: &mut Canvas, screen: &mut Screen, r: Rect, home: &bento::Home, s: &ui::State) {
    let r = glaze(c, r, home, s);
    screen.show(c, r);
}

/// The glass over the top as Home has it now, laid over `c` where what is under it changed
/// with `r`: what is to be presented.
fn glaze(c: &mut Canvas, r: Rect, home: &bento::Home, s: &ui::State) -> Rect {
    use violet::faceplate::soft;
    let scroll = edge_scroll(home, s);
    let w = c.w;
    EDGE.with(|e| {
        let e = &mut *e.borrow_mut();
        let need = scroll.map_or(0, soft::rows_at);
        let band = need.max(e.rows);
        if band == 0 {
            return r;
        }
        let tint = scroll.and_then(|_| edge_tint());
        let key = (scroll.unwrap_or(-1.0), tint);
        let fresh = r.intersect(Rect::new(0, 0, w as i32, band as i32));
        if fresh.is_empty() && need == e.rows && key == e.drawn {
            return r;
        }
        // the sharp strip: what was drawn since is sharp on the surface, and so is every row
        // the glass did not cover; the others are the kept ones
        e.clean.resize(soft::rows() * w, 0);
        for y in 0..band {
            let at = y * w;
            if y >= e.rows {
                violet::canvas::copy_u32(&mut e.clean[at..at + w], &c.px[at..at + w]);
            } else if (fresh.y0..fresh.y1).contains(&(y as i32)) {
                let (x0, x1) = (at + fresh.x0 as usize, at + fresh.x1 as usize);
                violet::canvas::copy_u32(&mut e.clean[x0..x1], &c.px[x0..x1]);
            }
        }
        if let Some(scroll) = scroll {
            e.glass.draw(&e.clean[..need * w], &mut c.px[..need * w], w, scroll, tint);
        }
        if e.rows > need {
            violet::canvas::copy_u32(&mut c.px[need * w..e.rows * w], &e.clean[need * w..e.rows * w]);
        }
        e.rows = need;
        e.drawn = key;
        r.union(Rect::new(0, 0, w as i32, band as i32))
    })
}

/// Keys from the keyboard while Home searches: letters narrow what is found; the black key
/// opens the first result, or asks the agent when nothing matches.
/// The tiles moved from `was` to `home.scroll`: what is on screen is moved with them and only
/// the strip that comes into view (and the mark at the foot, which stays) is drawn anew.
/// Drawing every tile for every frame took most of a frame on the phone.
fn scroll_tiles(c: &mut Canvas, home: &bento::Home, s: &ui::State, fonts: &Fonts, screen: &mut Screen, was: f32, whole: bool) -> bool {
    // the tiles run to the top of the glass, under the band and the soft edge
    screen.begin_frame();
    unblur(c);
    let whole = whole || !layout_matches_except_scroll(home, s);
    if move_tiles(c, home, s, fonts, was, whole) {
        mark_layout_drawn(home, s);
        show(c, screen, Rect::new(0, 0, violet::W as i32, violet::H as i32), home, s);
        true
    } else {
        false
    }
}

/// `scroll_tiles` without the glass and the present: the screen's rows moved by the whole
/// device pixels Home scrolled from `was` (both on whole device pixels: `bento::snap`), and the
/// strip that came into view drawn there. False when nothing moved. Every tile moves by whole
/// device pixels with its name and its picture (tile.rs `draw_moved`), so the strip meets the
/// rows moved into place with no seam, and Home drawn whole later changes nothing (diag-perf
/// perf-3: names torn at the strip's edge and a pixel jump when Home was next drawn whole).
fn move_tiles(c: &mut Canvas, home: &bento::Home, s: &ui::State, fonts: &Fonts, was: f32, whole: bool) -> bool {
    let r = Rect::new(0, 0, violet::W as i32, violet::H as i32);
    let shift = violet::faceplate::px(home.scroll) - violet::faceplate::px(was);
    if whole || shift.abs() >= r.height() / 2 || home.editing {
        home.draw(c, fonts, s, r);
    } else if shift != 0 {
        let w = c.w;
        let (y0, mut y1) = (r.y0 as usize, r.y1 as usize);
        let n = shift.unsigned_abs() as usize;
        // Skip copying the static Studio setup footer rows when scrolling down because `foot`
        // below covers `card.y0 - n .. r.y1` completely via `draw_setup`.
        let skip_setup_copy = shift > 0
            && s.setup_shown()
            && !home.editing
            && violet::faceplate::studio::on()
            && bento::Home::setup_card_rect().y0 > r.y0 + n as i32;
        if skip_setup_copy {
            y1 = bento::Home::setup_card_rect().y0 as usize;
        }
        if shift > 0 {
            violet::canvas::copy_within_u32(&mut c.px, (y0 + n) * w, y1 * w, y0 * w);
        } else {
            violet::canvas::copy_within_u32(&mut c.px, y0 * w, (y1 - n) * w, (y0 + n) * w);
        }
        let strip = if shift > 0 { Rect::new(0, r.y1 - n as i32, r.x1, r.y1) } else { Rect::new(0, r.y0, r.x1, r.y0 + n as i32) };
        let mut foot = Rect::new(0, 0, 0, 0);
        // (9 Dec) the agent's key stands still over the foot while the tiles move under it: its
        // fade is drawn anew, and the rows it was blended into that moved up out of it
        if home.key_stands(s) {
            foot = foot.union(Rect::new(0, (key::area().y0 - shift.max(0)).max(0), r.x1, r.y1));
        }
        // (9 Dec) the first-run card ("Connect Wi-Fi") stands still at the foot too: the rows it
        // was in were copied up (or down) with the tiles, and showed it again and again on the
        // phone as Home scrolled. Its rows, and those it was copied into, are drawn anew
        if s.setup_shown() && !home.editing {
            // (from the top of its backdrop, 8 pt over the card: the tiles come into view there)
            let card = bento::Home::setup_card_rect();
            let n = shift.abs();
            // (in Studio the foot's box begins where its fade does: faceplate e5e53c9)
            let over = if violet::faceplate::studio::on() { 0 } else { violet::faceplate::px(bento::Home::SETUP_FADE) };
            let top = card.y0 - over - n;
            foot = foot.union(Rect::new(0, top.max(r.y0), r.x1, r.y1));
        }
        if foot.is_empty() {
            c.set_clip(strip);
            home.draw(c, fonts, s, strip);
        } else if strip.touches(foot) {
            let both = strip.union(foot);
            c.set_clip(both);
            home.draw(c, fonts, s, both);
        } else {
            for part in [strip, foot] {
                c.set_clip(part);
                home.draw(c, fonts, s, part);
            }
        }
        c.set_clip(c.bounds());
    } else {
        return false;
    }
    true
}

/// The window the tiles scroll in (logical).
fn grid_view() -> f32 {
    violet::H as f32 / violet::faceplate::SCALE - bento::FIELD_Y
}

/// While the pull still moves (search opening, the keyboard rising) what was typed is drawn into
/// the pull's own picture, which its next frame shows where it is on its way: true then.
fn typed(home: &mut bento::Home, s: &ui::State, keys: Vec<violet::keyboard::Key>, c: &mut Canvas, fonts: &Fonts, screen: &mut Screen, pull: Option<&mut pull::Pull>) -> bool {
    let mut changed = false;
    for key in keys {
        if home.keyboard.emoji_search_input(key) { continue; }
        if key == violet::keyboard::Key::Go {
            if let Some(i) = home.first_result(&s.apps) {
                if !edit::open_suggestion(&s.apps[i]) {
                    home.layout.used(&s.apps[i].name);
                    let _ = violet::sys(&format!("open {}", s.apps[i].path()));
                }
            } else if !home.query.trim().is_empty() {
                let _ = open_agent_draft(&home.query);
            }
        } else {
            changed |= home.keyboard.press(key, &mut home.query, 256);
        }
    }
    // what was typed changes the field and what is found; a held key only the keyboard and
    // the letter that stands above the finger
    let top = if changed { violet::faceplate::px(bento::FIELD_Y) } else { violet::keyboard::TOP - violet::faceplate::px(64.0) };
    let area = Rect::new(0, top, violet::W as i32, violet::H as i32);
    if let Some(p) = pull {
        p.redraw_results(home, s, fonts, area);
        return true;
    }
    home.draw(c, fonts, s, area);
    show(c, screen, area, home, s);
    false
}

/// The city whose time Home shows: the shared setting time.city, chosen in Settings.
fn city() -> &'static str {
    violet::sys("get time.city").parse::<usize>().ok().and_then(|n| CITIES.get(n).copied()).unwrap_or(CITIES[0])
}

/// The time now: UTC from the answer's Date header, the city's offset from its text.
fn fetch(name: &str) -> Result<Glance, String> {
    let url = format!("https://wttr.in/{}?format=%T", name.replace(' ', "+"));
    let r = violet::http::get(&url, &[("User-Agent", "curl/8 (VioletOS Home)")]).map_err(|e| e.to_string())?;
    if r.status != 200 {
        return Err(format!("wttr.in: {}", r.status));
    }
    Ok(Glance {
        utc: r.header("date").and_then(clock::parse_http_date),
        offset: clock::parse_offset(&r.text()),
        at: Instant::now(),
        city: name.to_string(),
    })
}

/// "TITLE<TAB>TEXT" lines from "notifications": the newest, as "Title · text".
fn latest_notice(lines: &str) -> Option<String> {
    let (title, text) = lines.lines().filter_map(|l| l.split_once('\t')).last()?;
    Some(format!("{title} · {text}"))
}

fn open_agent_draft(request: &str) -> std::io::Result<()> {
    open_agent_draft_from(request, None)
}

/// (9 Dec, night, the owner: "when I tap Ask Violet it just opens instantly") the agent grows out
/// of the key it was asked from, as an app out of its tile: the key is told to the runtime as the
/// agent's tile in Home's list of tiles (land.rs TILES), which Home writes whole again when it is
/// shown, so the line goes with the search.
fn open_agent_draft_from(request: &str, from: Option<violet::Rect>) -> std::io::Result<()> {
    if let Some(r) = from {
        let list = std::fs::read_to_string(land::TILES).unwrap_or_default();
        let list: String = list.lines().filter(|l| !l.starts_with("/apps/agent ")).map(|l| format!("{l}\n")).collect();
        let _ = std::fs::write(land::TILES, format!("{list}/apps/agent {} {} {} {}\n", r.x0, r.y0, r.width(), r.height()));
    }
    violet::faceplate::write_agent_draft(request)?;
    if violet::sys("open /apps/agent") != "ok" {
        return Err(std::io::Error::other("Couldn’t open Agent"));
    }
    Ok(())
}

/// A tile that went into the bin is taken off Home now, if its movement has not done it yet
/// (edit mode ends, a tile is picked up, Home is shown anew), and the key at the foot is at
/// rest.
fn bin_now(home: &mut bento::Home, s: &mut ui::State, installed: &[ui::App], visit: usize, swallow: &mut Option<glide::Swallow>, stage: &mut glide::Stage) {
    if let Some(sw) = swallow.take() {
        // (its canvas kept for the next tile picked up)
        stage.keep(sw.sprite);
        if !sw.closed {
            // (a game goes back to being only in the Arcade: edit.rs `take_off`)
            home.layout.take_off(&sw.id);
            if let Err(err) = home.layout.save() {
                println!("home: layout save: {err}")
            }
            s.apps = home.layout.visible(installed, visit);
        }
    }
    home.gone = None;
    home.foot.reset();
    home.arrange_for(&s.apps, s);
}

/// A tile is taken hold of while another still goes into the bin: that one is gone now. If the
/// gap it leaves had not begun to close (it is taken off Home here), the others close it from
/// where they stand, on edit mode's curve, as they would have a moment later; one closing
/// already goes on. (They were drawn whole in their new places, 50 ms on the phone, and
/// jumped there.) `held`: the tile the finger came down on; its index now.
#[allow(clippy::too_many_arguments)]
fn bin_before_pick(home: &mut bento::Home, s: &mut ui::State, installed: &[ui::App], visit: usize, swallow: &mut Option<glide::Swallow>, gliding: &mut Option<glide::Glide>, flat: &mut Option<glide::Still>, was_flat: &mut Option<glide::Still>, stage: &mut glide::Stage, fonts: &Fonts, tiles: Rect, held: Option<String>, now: Instant) -> Option<usize> {
    let closed = swallow.as_ref().is_none_or(|sw| sw.closed);
    let from = gliding.as_ref().map_or_else(|| home.rects(&s.apps), |g| g.rects(home, s, now));
    bin_now(home, s, installed, visit, swallow, stage);
    if !closed {
        let still = flat.take().or_else(|| was_flat.take());
        *gliding = Some(glide::Glide::start(home, s, fonts, stage, tiles, from, None, still, gliding.take(), now));
    }
    held.and_then(|n| s.apps.iter().position(|a| a.name == n))
}

fn send_agent_cmd(seq: &mut u32, cmd: &str) -> String {
    *seq = seq.wrapping_add(1);
    violet::sys(&format!("set agent.cmd {}-{}:{cmd}", std::process::id(), *seq))
}

/// Snapshot of the layout geometry that the Home surface `c` was last full-drawn for.
fn should_defer_layout_reload(editing: bool, has_drag: bool) -> bool {
    editing || has_drag
}

fn record_home_installations(layout: &mut edit::Layout, installed: &[ui::App]) -> bool {
    let revision = violet::sys("get twin.layout_rev");
    if revision.trim().parse::<u64>().is_ok() {
        layout.sync_mirrored_installations(installed);
        false
    } else {
        layout.record_installations(installed)
    }
}

/// Applies a freshly loaded `edit::Layout` into `home` and `s`, returning `true` when
/// visible apps, tile sizes, custom names, badges, recent items, games, or index mode changed.
#[allow(clippy::too_many_arguments)]
fn apply_reloaded_layout(
    home: &mut bento::Home,
    s: &mut ui::State,
    installed: &[ui::App],
    visit: usize,
    art: &mut ui::Art,
    fonts: &Fonts,
    landing: &mut Option<land::Landing>,
    stage: &mut glide::Stage,
    loaded: edit::Layout,
    external: bool,
    names_loader: &mut impl FnMut(&mut edit::Layout, &[ui::App]),
) -> bool {
    let snap = HomeVisualSnapshot::of(home, s);
    home.layout = loaded;
    if !external {
        let _ = record_home_installations(&mut home.layout, installed);
    }
    s.apps = home.layout.visible(installed, visit);
    names_loader(&mut home.layout, &s.apps);
    if snap.differs_from(home, s, false) {
        home.clear_tile_cache();
        pull::forget();
        art.prepare(fonts, &s.apps);
        home.arrange_for(&s.apps, s);
        drop_landing(landing, stage);
        land::publish(home, s);
        true
    } else {
        false
    }
}

#[allow(clippy::too_many_arguments)]
fn reload_layout_into_home(
    home: &mut bento::Home,
    s: &mut ui::State,
    installed: &[ui::App],
    visit: usize,
    art: &mut ui::Art,
    fonts: &Fonts,
    landing: &mut Option<land::Landing>,
    stage: &mut glide::Stage,
) -> bool {
    edit::invalidate_image_apps();
    let (loaded, external) = edit::Layout::load_checking_external();
    apply_reloaded_layout(
        home,
        s,
        installed,
        visit,
        art,
        fonts,
        landing,
        stage,
        loaded,
        external,
        &mut |layout, apps| layout.read_names(apps.iter().map(|a| a.name.as_str())),
    )
}

/// Snapshot of all Home layout and appearance state that affects tile placement,
/// sizes, names, badges, or artwork, used to detect live reloads cleanly.
#[derive(Clone, PartialEq)]
struct HomeVisualSnapshot {
    apps: Vec<ui::App>,
    cells: Vec<bento::Cell>,
    sizes: std::collections::HashMap<String, bento::TileSize>,
    names: std::collections::HashMap<String, String>,
    new_apps: std::collections::HashSet<String>,
    recent: Vec<String>,
    games: Vec<String>,
    index: bool,
    look_id: usize,
}

impl HomeVisualSnapshot {
    fn of(home: &bento::Home, s: &ui::State) -> Self {
        Self {
            apps: s.apps.clone(),
            cells: home.cells.clone(),
            sizes: home.layout.sizes.clone(),
            names: home.layout.names.clone(),
            new_apps: home.layout.new_apps.clone(),
            recent: home.layout.recent.clone(),
            games: home.layout.games.clone(),
            index: home.index,
            look_id: violet::faceplate::look() as *const _ as usize,
        }
    }

    fn differs_from(&self, home: &bento::Home, s: &ui::State, look_changed: bool) -> bool {
        look_changed
            || self.apps != s.apps
            || self.sizes != home.layout.sizes
            || self.names != home.layout.names
            || self.new_apps != home.layout.new_apps
            || self.recent != home.layout.recent
            || self.games != home.layout.games
            || self.index != home.index
            || self.look_id != (violet::faceplate::look() as *const _ as usize)
    }
}

/// Partial redraws (`pictures` icon updates, `scroll_tiles` pixel copies) are only valid
/// while `DRAWN_LAYOUT` matches the current `layout_sig(home, s)`.
#[derive(Clone, Debug, PartialEq, Eq)]
struct LayoutSig {
    grid_y_px: i32,
    scroll_px: i32,
    cells: Vec<bento::Cell>,
    apps: Vec<String>,
    names_gen: u64,
    look_id: usize,
    index: bool,
}

thread_local! {
    static DRAWN_LAYOUT: std::cell::RefCell<Option<LayoutSig>> = const { std::cell::RefCell::new(None) };
}

fn layout_sig(home: &bento::Home, s: &ui::State) -> LayoutSig {
    LayoutSig {
        grid_y_px: violet::faceplate::px(bento::grid_y()),
        scroll_px: violet::faceplate::px(home.scroll),
        cells: home.cells.clone(),
        apps: s.apps.iter().map(|a| a.name.clone()).collect(),
        names_gen: edit::names_gen(),
        look_id: violet::faceplate::look() as *const _ as usize,
        index: home.index,
    }
}

fn mark_layout_drawn(home: &bento::Home, s: &ui::State) {
    let sig = layout_sig(home, s);
    DRAWN_LAYOUT.with(|d| *d.borrow_mut() = Some(sig));
}

fn layout_matches_canvas(home: &bento::Home, s: &ui::State) -> bool {
    let cur = layout_sig(home, s);
    DRAWN_LAYOUT.with(|d| d.borrow().as_ref() == Some(&cur))
}

fn layout_matches_except_scroll(home: &bento::Home, s: &ui::State) -> bool {
    let cur = layout_sig(home, s);
    DRAWN_LAYOUT.with(|d| {
        d.borrow().as_ref().is_some_and(|prev| {
            prev.grid_y_px == cur.grid_y_px
                && prev.cells == cur.cells
                && prev.apps == cur.apps
                && prev.names_gen == cur.names_gen
                && prev.look_id == cur.look_id
                && prev.index == cur.index
        })
    })
}

/// The offer whose system the owner kept since the phone started.
static KEPT_NOW: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// The Agent looks every few seconds only: until then it says that a system just kept is still
/// being tried, and its card would offer Keep again, and a restart that no longer goes back.
fn still_trying(offer: &mac_offer::Offer, kept: Option<&str>) -> bool {
    matches!(offer.state, mac_offer::OfferState::Trying(_)) && !offer.offer_id.is_empty() && kept == Some(offer.offer_id.as_str())
}

/// Suppresses an already-in-flight poll from resurrecting a `mac_offer` that the user
/// just dismissed on Home before Agent's 100 ms `agent.cmd` poll processes `offer_dismiss`.
fn filter_dismissed_offer(
    offer: Option<mac_offer::Offer>,
    dismissed: &mut Option<(String, String, Instant)>,
) -> Option<mac_offer::Offer> {
    const GRACE: Duration = Duration::from_millis(1500);
    let Some(o) = offer.filter(|o| !still_trying(o, KEPT_NOW.lock().unwrap().as_deref())) else {
        *dismissed = None;
        return None;
    };
    if let Some((ref id, ref title, at)) = *dismissed {
        let same = if !id.is_empty() && !o.offer_id.is_empty() {
            *id == o.offer_id
        } else {
            *title == o.title
        };
        if same && at.elapsed() < GRACE {
            return None;
        }
        *dismissed = None;
    }
    Some(o)
}

/// (9 Dec) Home is told of the build on Home (build.rs): kept in its state, its picture begins
/// drawing itself when it appears. True when the tiles moved (it came or went): Home is arranged
/// anew.
fn take_build(home: &mut bento::Home, s: &mut ui::State, build: Option<violet::faceplate::building::Build>, boot_at: Instant) -> bool {
    if s.build.is_none() && build.is_some() {
        home.build_began = boot_at.elapsed().as_secs_f64() * 1000.0;
    }
    // (9 Dec) installed: for a moment the agent's key says the app is on Home (key.rs)
    if let Some(title) = key::installed(s.build.as_ref(), build.as_ref()) {
        s.built = Some((title, Instant::now()));
    }
    // (that it was installed is no tile: the app itself is on Home)
    s.build = build.filter(|b| b.stage != violet::faceplate::building::Stage::Installed);
    let moved = build::show(s.build.as_ref());
    if moved {
        home.arrange_for(&s.apps, s);
    }
    moved
}

/// The same from a poll. One read before Home itself read it again (an app was installed since: `epochs`, the poll's
/// and Home's) would bring an ended build back.
fn take_polled_build(home: &mut bento::Home, s: &mut ui::State, build: Option<violet::faceplate::building::Build>, epochs: (u64, u64), boot_at: Instant) -> bool {
    epochs.0 == epochs.1 && take_build(home, s, build, boot_at)
}

fn take_update(home: &mut bento::Home, s: &mut ui::State, banner: Option<update_card::Banner>) -> bool {
    s.update = banner;
    let moved = update_card::show(s.update.as_ref());
    if moved {
        home.arrange_for(&s.apps, s);
    }
    moved
}

/// How long after a card came, went or grew by itself a touch presses nothing that it moved: the
/// finger was on its way to what stood there before.
const SLID_FOR: Duration = Duration::from_millis(700);

/// Whether what is under a finger that came down at `at` has only just slid there, or come out from
/// under an offer's sheet that closed by itself (`unsheeted`; its keys lie over the agent's).
fn slid_under(hit: usize, slid: Option<Instant>, unsheeted: Option<Instant>, at: Instant) -> bool {
    let just = |t: Option<Instant>| t.is_some_and(|t| at.saturating_duration_since(t) < SLID_FOR);
    let moves = hit < ui::FIXED || matches!(hit, ui::UPDATE | ui::MAC_OFFER | ui::MAC_OFFER_DISMISS | ui::BUILD);
    moves && just(slid) || just(unsheeted)
}

/// Where what was hit as `i` among the tiles `was` stands among those `now`: none if it is gone.
fn still_the_tile(i: usize, was: &[ui::App], now: &[ui::App]) -> Option<usize> {
    match was.get(i) {
        Some(app) => now.iter().position(|a| a.name == app.name),
        None => Some(i),
    }
}

/// Display asks over this screen about the system in the other slot or the one being tried, and the
/// answer takes its time: on a thread of its own.
fn ask_display(act: mac_offer::Act, offer: Option<&mac_offer::Offer>) {
    let id = offer.map(|o| o.offer_id.clone());
    let keep = act == mac_offer::Act::Keep;
    println!("home: {}", if keep { "keeping the system being tried" } else { "going back to the system from before" });
    std::thread::spawn(move || {
        let answer = if keep { violet::previous::keep() } else { violet::previous::go_back() };
        if keep && answer == Ok(true) {
            // (the next look at the offers takes the card away, within half a second)
            *KEPT_NOW.lock().unwrap() = id;
        }
        match answer {
            Ok(yes) => println!("home: {}: {}", if keep { "keep" } else { "go back" }, if yes { "allowed" } else { "not approved" }),
            Err(why) => {
                println!("home: {why}");
                let _ = violet::sys(&format!("notify {why}"));
            }
        }
    });
}

fn restart() {
    if violet::sys("power reboot") != "ok" {
        let _ = violet::sys("power off");
    }
}

fn take_mac_offer(home: &mut bento::Home, s: &mut ui::State, offer: Option<mac_offer::Offer>) -> bool {
    if s.offer_sheet.as_ref().is_some_and(|sheet| !sheet.stands(offer.as_ref())) {
        s.offer_sheet = None;
    }
    s.mac_offer = offer;
    let moved = mac_offer::show(s.mac_offer.as_ref());
    if moved {
        home.arrange_for(&s.apps, s);
    }
    moved
}

fn main() {
    let mut screen = Screen::open().expect("no screen");
    let events = violet::events().expect("no events");
    let fonts = Fonts::load();
    let mut c = screen.canvas();
    let mut art = ui::Art::new();
    let mut s = ui::State {
        now: None,
        apps: Vec::new(),
        running: Default::default(),
        pressed: None,
        launch_error: None,
        notice: None,
        can_lock: false,
        shield: Default::default(),
        wifi: ui::WifiStatus::Loading,
        wifi_name: String::new(),
        wifi_joining: false,
        battery: -1,
        charging: false,
        listening: false,
        agent: Default::default(),
        setup: ui::Setup::Ready,
        anim_tick: 0,
        row_scroll: [0; ui::CATEGORY_COUNT],
        sheet: None,
        build: None,
        built: None,
        update: None,
        mac_offer: None,
        offer_sheet: None,
    };
    let mut drag: Option<Drag> = None;
    // when the cards over the tiles last moved what stands under them (`slid_under`)
    let mut slid: Option<Instant> = None;
    let mut unsheeted: Option<Instant> = None;
    let mut home = bento::Home::new();
    let mut pull: Option<pull::Pull> = None;
    // the pull's frames for the log (how many, the first's time and the longest, ms)
    let mut pull_meter = (0u32, 0.0f32, 0.0f32, 0.0f32, 0.0f32);
    // an app chosen from search: search closes first, and the app opens out of its tile on Home
    // a moment later (os/shell.js: `closeSearch(); setTimeout(() => os.open(id), 240)`)
    let mut pending_open: Option<(String, String, usize, Instant)> = None;
    let mut glance: Option<Glance> = None;
    let mut cmd_seq: u32 = 0;
    let (tx, glances) = mpsc::channel::<Result<Glance, String>>();
    let refresh = move || {
        let tx = tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(fetch(city()));
        });
    };
    let poll_agent = |s: &mut ui::State, include_idle_line: bool| {
        let ui_val = violet::sys("get agent.ui");
        let is_idle = ui_val.contains("|idle|") || ui_val.trim().is_empty();
        let line_val = if !is_idle || include_idle_line {
            let v = violet::sys("get agent.line");
            if v.starts_with("error ") || v == "empty" {
                String::new()
            } else {
                v
            }
        } else {
            s.agent.line.replace(' ', "~")
        };
        let mut parsed = ui::AgentUi::parse(&ui_val, &line_val, s.shield.linked);
        // (9 Dec) whether it thinks, for the agent's key (key.rs): agent.isle's third word, as the
        // island has it; asked only while the look has a key
        if key::form().is_some() {
            parsed.thinking = violet::sys("get agent.isle").split('|').nth(2) == Some("1");
        }
        s.agent = parsed;
        s.mac_offer = mac_offer::Offer::read();
    };
    let boot_at = Instant::now();
    let discovered_update = update_card::spawn_checker();
    let read_update_banner = {
        let discovered_update = std::sync::Arc::clone(&discovered_update);
        move || -> Option<update_card::Banner> {
            let setting = violet::sys("get ui.update");
            let found = *discovered_update.lock().unwrap();
            update_card::resolve(&setting, found, update_card::current_system_version())
        }
    };
    let read_update_for_status = read_update_banner.clone();
    let status_with_nonvisual = move |s: &mut ui::State, include_nonvisual: bool| {
        s.apps = ui::apps(&std::fs::read_to_string("/apps/.home").unwrap_or_default());
        let st = violet::fields(&violet::sys("status"));
        s.listening = st.get("listening").is_some_and(|v| v == "1");
        let st_batt = st.get("battery").and_then(|v| v.parse::<i32>().ok()).filter(|b| (0..=100).contains(b));
        if let Some(b) = st_batt {
            s.battery = b;
        }
        if !s.agent.active() && (include_nonvisual || cfg!(target_os = "macos") || st_batt.is_none()) {
            let pw = violet::fields(&violet::sys("power"));
            if let Some(b) = pw.get("battery").and_then(|v| v.parse::<i32>().ok()).filter(|b| (0..=100).contains(b)) {
                s.battery = b;
            }
            s.charging = pw.get("charge").is_some_and(|v| v == "charging" || v == "full");
        }
        s.running = violet::sys("running").split_whitespace().map(String::from).collect();
        if include_nonvisual {
            s.notice = latest_notice(&violet::sys("notifications"));
            s.can_lock = violet::fields(&violet::sys("passcode")).get("set").is_some_and(|v| v == "1");
        }
        let sh = violet::fields(&violet::sys("shield"));
        s.shield = ui::Shield {
            known: sh.contains_key("linked"),
            on: sh.get("on").is_some_and(|v| v == "1"),
            linked: sh.get("linked").is_some_and(|v| v == "1"),
            warnings: sh.get("warnings").and_then(|v| v.parse().ok()).unwrap_or(0),
        };
        let w = violet::wifi::state();
        s.wifi = if w.connected != 0 {
            ui::WifiStatus::Connected
        } else if w.busy.is_some() || boot_at.elapsed() < Duration::from_secs(20) {
            ui::WifiStatus::Loading
        } else {
            ui::WifiStatus::Off
        };
        s.wifi_name = String::from_utf8_lossy(&w.ssid).trim().to_string();
        s.wifi_joining = w.busy.as_deref() == Some("joining");
        let emulator = st.get("emulator").is_some_and(|v| v == "1");
        s.setup = ui::Setup::needed_for(&w, st.get("paired").map(|v| v == "1"), emulator);
        // (9 Dec) the build on Home, as the agent tells it (build.rs)
        s.build = violet::faceplate::building::read();
        s.update = read_update_for_status();
        poll_agent(s, true);
    };
    let draw = |c: &mut Canvas, s: &mut ui::State, home: &bento::Home, glance: &Option<Glance>, screen: &mut Screen| {
        s.now = glance.as_ref().and_then(|g| g.now());
        // (search's picture drawn ahead is drawn again only when what it shows changes:
        // pull.rs `results_sig`)
        let all = c.bounds();
        home.draw(c, &fonts, s, all);
        mark_layout_drawn(home, s);
        show(c, screen, all, home, s);
    };
    // Home drawn whole apart and put into its surface only where it changed, a row at a time
    // (land.rs `draw_apart`): wherever an application may be opening or closing over it, which
    // reads Home's surface at any moment (its hand-over to Home as a window is let go, a status
    // that changed while it is behind)
    let draw_settled = |c: &mut Canvas, s: &mut ui::State, home: &bento::Home, glance: &Option<Glance>, screen: &mut Screen, stage: &mut glide::Stage| {
        s.now = glance.as_ref().and_then(|g| g.now());
        let all = c.bounds();
        let mut apart = stage.screen();
        land::draw_apart(c, &mut apart, all, |cv, r| home.draw(cv, &fonts, s, r));
        stage.keep_screen(apart);
        mark_layout_drawn(home, s);
        show(c, screen, all, home, s);
    };
    status_with_nonvisual(&mut s, false);
    update_card::show(s.update.as_ref());
    mac_offer::show(s.mac_offer.as_ref());
    // (one installed before Home started is not announced)
    s.build = s.build.take().filter(|b| b.stage != violet::faceplate::building::Stage::Installed);
    build::show(s.build.as_ref());
    let mut installed=s.apps.clone();
    record_home_installations(&mut home.layout, &installed);
    let mut visit=0usize;
    home.index=violet::faceplate::look().is("home","index");
    pull::read_spring();
    s.apps=home.layout.visible(&installed,visit);
    home.layout.read_names(s.apps.iter().map(|a| a.name.as_str()));
    art.prepare(&fonts, &s.apps);
    let (requests, pending) = mpsc::channel::<(bool, u64, ui::State)>();
    let (updates, snapshots) = mpsc::channel::<(bool, u64, ui::State)>();
    std::thread::spawn(move || {
        while let Ok((full, epoch, mut state)) = pending.recv() {
            if full { status_with_nonvisual(&mut state, true) } else { poll_agent(&mut state, false) }
            if updates.send((full, epoch, state)).is_err() { break; }
        }
    });
    let mut apps_epoch: u64 = 0;
    let mut deferred_layout_reload = false;
    let mut polling = false;
    // search's picture and edit mode's canvases are all made ahead (Home may sleep)
    let mut ahead_done = false;
    home.arrange_for(&s.apps, &s);
    refresh();
    let mut whats_new_screen: Option<whats_new::Screen> = None;
    let mut pending_whatsnew_seen: Option<u32> = None;
    let mut whats_new_boil_last = Instant::now();
    {
        let running = update_card::current_system_version();
        let seen = whats_new::read_seen_from(std::path::Path::new(whats_new::SEEN_PATH));
        let notes = whats_new::load_notes();
        match whats_new::decide_on_start(running, seen, notes.is_some()) {
            whats_new::StartDecision::SilentSeed(v) => {
                if !whats_new::is_trial() {
                    let _ = whats_new::write_seen_to(std::path::Path::new(whats_new::SEEN_PATH), v);
                } else {
                    pending_whatsnew_seen = Some(v);
                }
            }
            whats_new::StartDecision::Show => {
                if let Some(n) = notes {
                    whats_new_screen = Some(whats_new::Screen::open(n, running, Instant::now()));
                }
            }
            whats_new::StartDecision::Skip => {}
        }
    }
    draw(&mut c, &mut s, &home, &glance, &mut screen);
    if let Some(wn) = whats_new_screen.as_ref() {
        let all = c.bounds();
        wn.draw(&mut c, &home.fonts, Instant::now());
        show(&mut c, &mut screen, all, &home, &s);
    }
    land::publish(&home, &s);
    println!("home: ready");
    if requests.send((true, apps_epoch, s.clone())).is_ok() {
        polling = true;
    }
    let mut online = false;
    let mut last_fetch = Instant::now();
    let mut last_status = Instant::now();
    // (9 Dec) what the agent's key said when it was last drawn (key.rs)
    let mut key_said: Option<key::Doing> = None;
    let mut last_agent = Instant::now();
    let mut shown_tick = None;
    let mut focused = true;
    const DISPLAY_PERIOD: Duration = Duration::from_micros(16_667);
    let mut tremble = Instant::now();
    let mut pull_needs_draw = false;
    let mut drag_was_scroll: Option<f32> = None;
    let mut frame_due_at: Option<Instant> = None;
    let mut deferred_event = None;
    let mut on_keys = false;
    // A finger that came down in the bottom edge while searching: where, and whether it has
    // already closed the search (os/shell.js: the edge goes back to Home's tiles).
    let mut edge: Option<(i32, i32, bool)> = None;
    let mut last_sound = Instant::now();
    let (sound_watch, sound_latest) = spawn_sound_poller();
    // edit mode: Home drawn once without the tremble, turned tile by tile each frame; the
    // last one is kept a while after something happened (a glide takes its tiles from it)
    let mut flat: Option<glide::Still> = None;
    let mut was_flat: Option<glide::Still> = None;
    // edit mode's one movement (glide.rs): tiles going to new places and sizes; a tile going
    // into the bin
    let mut stage = glide::Stage::default();
    // its canvases are made ahead while Home is at rest (not after memory ran low, until Home
    // is shown anew)
    let mut ahead = true;
    let mut gliding: Option<glide::Glide> = None;
    let mut swallow: Option<glide::Swallow> = None;
    // frames, the time drawing them, the first and the last: for the log
    let mut tremble_meter = (0u32, Duration::ZERO, Instant::now(), Instant::now());
    // the tiles' physics: thrown, and past the foot it gives and comes back (the top is the
    // way to search, so the tiles stop there)
    let mut grid = violet::faceplate::scroll::Scroller::new(grid_view(), 0.0).hard_start(true);
    // frames of a coast, its first and last, the longest gap
    let mut coast = (0u32, Instant::now(), Instant::now(), Duration::ZERO);
    // an application that has just landed in its tile: the tile giving way and coming back
    let mut landing: Option<land::Landing> = None;
    let mut install_arrival_pending = false;
    // a landing told ahead, made ready shortly before the app arrives
    let mut told: Option<land::Told> = None;
    // a tile pressed, going down and coming back on the press spring (press.rs)
    let mut press: Option<press::Press> = None;
    // edit mode's tile carried, or coming down where it belongs (carry.rs)
    let mut carry: Option<carry::Carry> = None;
    // tiles let go before it and still coming down where they belong, each on its own springs
    // (os/shell.js: every cell has its own `back`); drawn under the one carried
    let mut settling: Vec<carry::Carry> = Vec::new();
    // Home as it stood when the power sheet came, sharp: the sheet's frames are laid over it
    let mut sheet_under: Option<Canvas> = None;
    // (9 Dec, Studio) a long hold on a tile: the black menu by it (hold.rs); its Rename's sheet
    // (rename.rs); the menu's Edit Home: edit mode begins
    let mut hold: Option<hold::Menu> = None;
    let mut renaming: Option<rename::Rename> = None;
    let mut removing: Option<app_remove::Remove> = None;
    let mut edit_now = false;
    // a touch on the keyboard of the Rename sheet, until it lifts
    let mut rename_keys = false;
    // Home changed while the menu or the sheet stood over it: drawn whole once they are gone
    let mut owe_draw = false;
    // Briefly suppresses in-flight poll results for a `mac_offer` the user just dismissed on Home.
    let mut dismissed_offer: Option<(String, String, Instant)> = None;
    // Home under the key at the foot while the key goes down after edit mode, without it
    let mut foot_under: Option<Canvas> = None;
    // the exact way edit mode has scrolled Home under a carried tile (Home is drawn at it on
    // a whole device pixel)
    let mut auto_scroll: Option<f32> = None;
    loop {
        let mut showed_frame = false;
        PULLING.store(pull.is_some(), std::sync::atomic::Ordering::Relaxed);
        // (the key at the foot comes up with edit mode and goes down after it)
        home.foot.show(home.editing);
        let pictures_active = focused
            && !home.searching
            && !home.editing
            && s.sheet.is_none()
            && s.offer_sheet.is_none()
            && hold.is_none()
            && renaming.is_none()
            && whats_new_screen.is_none()
            && !grid.moving()
            && drag.is_none()
            && pull.is_none();
        sync_sound_watch(&sound_watch, pictures_active, &s.apps, &s.running);
        let need_paced = focused
            && ((pull.is_some() && (pull_needs_draw || pull.as_ref().is_some_and(|p| p.gliding() && !p.held())))
                || grid.moving()
                || home.editing
                || home.foot.key_moving()
                || drag_was_scroll.is_some()
                || (told.is_none()
                    && (landing.is_some()
                        || press.as_ref().is_some_and(|p| p.moving())
                        || s.sheet.as_ref().is_some_and(|sh| sh.moving() || sh.animating(Instant::now()))
                        || hold.as_ref().is_some_and(|m| m.animating(Instant::now()))
                        || renaming.as_ref().is_some_and(|r| r.moving())
                        || whats_new_screen.as_ref().is_some_and(|wn| wn.animating(Instant::now())))));
        let timeout = if need_paced {
            let now = Instant::now();
            let deadline = *frame_due_at.get_or_insert_with(|| now + screen.vsync_due().unwrap_or_else(violet::frame::due));
            deadline.saturating_duration_since(now)
        } else {
            frame_due_at = None;
            if let Some(t) = told.filter(|_| focused && landing.is_none()) {
                // a landing told ahead: woken to make it ready
                t.due().saturating_duration_since(Instant::now())
            } else if focused && whats_new_screen.is_some() && !violet::faceplate::look().settings.is("reduce", "on") {
                Duration::from_millis(120)
            } else if focused && (drag.is_some() || on_keys || polling || !ahead_done) {
                // a finger down (a long press is told by the time), an answer from the status
                // worker awaited, search's picture still drawn ahead a strip a frame: a frame of
                // the panel at a time
                DISPLAY_PERIOD
            } else if focused {
                // at rest: until the next frame of a film in sight, the next level of a sound,
                // the next poll, or what is waited for; nothing at sixty a second (diag-perf
                // perf-10: it woke sixty times a second to look at its pictures, and eight while
                // the agent spoke, so the films and the tiles moving with a sound stepped)
                let now = Instant::now();
                // (the pictures are looked at only on Home itself: not under search, edit mode or
                // the power sheet, where a film or a sound woke Home for nothing)
                let film = pictures_active.then(|| home.next_film(&s, boot_at.elapsed().as_secs_f64() * 1000.0)).flatten().map(|ms| Duration::from_secs_f64(ms.max(0.0) / 1000.0 + 0.0005));
                let sounding = pictures_active && s.apps.iter().any(|a| tells(&a.name) && s.running.contains(&a.path()));
                let sound = sounding.then(|| (last_sound + SOUND_PERIOD).saturating_duration_since(now));
                let agent_poll = (last_agent + agent_period(&s)).saturating_duration_since(now);
                let status_poll = (last_status + STATUS_PERIOD).saturating_duration_since(now);
                let open = pending_open.as_ref().map(|o| o.3.saturating_duration_since(now));
                [film, sound, Some(agent_poll), Some(status_poll), open, Some(Duration::from_secs(1))].into_iter().flatten().min().unwrap_or(DISPLAY_PERIOD)
            } else {
                Duration::from_secs(1)
            }
        };
        let timeout = home.keyboard.next_tick().filter(|_| home.searching).map_or(timeout, |at| timeout.min(at.saturating_duration_since(Instant::now())));
        let timeout = renaming.as_ref().and_then(|r| r.keyboard.next_tick()).map_or(timeout, |at| timeout.min(at.saturating_duration_since(Instant::now())));
        let timeout = if removing.is_some() { Duration::from_secs(1) } else { timeout };
        // Paint the latest finger position. Keep the release, next press or
        // lifecycle event in order, even when several moves arrive during a draw.
        let mut event = deferred_event.take().map_or_else(|| events.recv_timeout(timeout), Ok);
        let timed_out = matches!(event, Err(mpsc::RecvTimeoutError::Timeout));
        // something may change what Home shows: edit mode's still picture is drawn anew (the
        // last one is kept for a glide to take its tiles from). In edit mode only for Home
        // shown anew or its applications changed: what a finger changes there (a tile carried,
        // places exchanged, a size) is moved or glided from the still picture itself, never
        // drawn whole again under the finger, and a key (the power key's sheet is laid over
        // Home as it stands; the side sensor under the thumb holding the phone) changes nothing
        // of it (each was Home drawn whole, 50 ms on the phone).
        // A remove dialog owns the touch stream, so a confirmation cannot also hit a tile.
        if removing.is_some() {
            if matches!(&event, Ok(e) if e.kind == violet::device::LIFECYCLE || e.kind == KEY_POWER) {
                removing = None;
                owe_draw = true;
            } else {
                let choice = match &event {
                    Ok(e) => removing.as_mut().and_then(|r| r.touch(e.kind,e.x,e.y)),
                    _ => None,
                };
                if let Some(choice) = choice {
                    let id = removing.as_ref().unwrap().id.clone();
                    let result = match choice {
                        app_remove::Choice::Delete => {
                            let answer = violet::sys(&format!("uninstall {id}"));
                            if answer.trim() == "ok" { Ok(()) } else { Err(answer) }
                        }
                        app_remove::Choice::Hide => {
                            let previous = home.layout.clone();
                            home.layout.take_off(&id);
                            home.layout.save().map_err(|err| { home.layout=previous; err.to_string() })
                        }
                        app_remove::Choice::Cancel => Ok(()),
                    };
                    if let Err(error) = result {
                        removing.as_mut().unwrap().failed(&error);
                    } else {
                        removing = None;
                        if choice == app_remove::Choice::Delete {
                            installed.retain(|a| a.name != id);
                            s.apps.retain(|a| a.name != id);
                            apps_epoch = apps_epoch.wrapping_add(1);
                        }
                        s.apps = home.layout.visible(&installed,visit);
                        drop_still(&mut flat,&mut stage);
                        drop_still(&mut was_flat,&mut stage);
                        if let Some(g) = gliding.take() { let _=g.finish(&mut stage,&home,&s,Rect::new(0,violet::faceplate::px(bento::FIELD_Y),violet::W as i32,violet::H as i32)); }
                        home.arrange_for(&s.apps,&s);
                        let all=c.bounds();
                        home.draw(&mut c,&fonts,&s,all);
                        show(&mut c,&mut screen,all,&home,&s);
                    }
                }
                if matches!(&event, Ok(e) if matches!(e.kind,TOUCH_DOWN|TOUCH_MOVE|TOUCH_UP)) {
                    if let Some(r) = removing.as_ref() {
                        r.draw(&mut c,&home.fonts);
                        screen.show(&c,c.bounds());
                    }
                }
                continue;
            }
        }
        let lifecycle = matches!(&event, Ok(e) if e.kind == violet::device::LIFECYCLE);
        if event.is_ok() && (!home.editing || lifecycle) {
            if let Some(f) = flat.take() {
                was_flat = Some(f);
            }
        }
        // Home shown anew while a tile still takes its landing: it is whole at once (a finger
        // on the glass lets it finish; it ends when the tiles move under the finger)
        if matches!(&event, Ok(e) if e.focus_gained()) {
            if let Some(l) = landing.take() {
                let r = l.rect;
                stage.keep(l.into_canvas());
                home.draw(&mut c, &fonts, &s, r);
                show(&mut c, &mut screen, r, &home, &s);
            }
        }
        if matches!(&event, Ok(e) if e.kind == TOUCH_MOVE) && (drag.as_ref().is_some_and(|d| d.moved) || edge.is_some()) && !on_keys && hold.is_none() && renaming.is_none() && s.sheet.is_none() && whats_new_screen.is_none() {
            while let Ok(next) = events.try_recv() {
                if next.kind != TOUCH_MOVE {
                    deferred_event = Some(next);
                    break;
                }
                if let (Ok(prev), Some(d)) = (&event, drag.as_mut()) {
                    let t = stamp(prev);
                    d.trail.push(prev.x, prev.y, t);
                    if !home.searching && !home.editing && d.search_pull.is_none() {
                        grid.sample(prev.y as f32 / violet::faceplate::SCALE, t);
                    }
                }
                event = Ok(next);
            }
        }
        match event {
            Ok(e) if e.focus_gained() => {
                let was_searching = home.searching;
                let was_editing = home.editing;
                let was_snap = HomeVisualSnapshot::of(&home, &s);
                let was_scroll = home.scroll;
                let was_build = s.build.clone();
                let was_update = s.update.clone();
                let was_mac_offer = s.mac_offer.clone();
                let was_grid_y = bento::grid_y();
                let was_had_overlay = hold.is_some()
                    || renaming.is_some()
                    || s.sheet.is_some()
                    || s.offer_sheet.is_some()
                    || pull.is_some()
                    || s.pressed.is_some()
                    || press.is_some()
                    || owe_draw
                    || whats_new_screen.is_some();
                focused = true;
                ahead = true;
                pull = None;
                println!("home: shown");
                s.pressed = None;
                drag = None;
                hold = None;
                renaming = None;
                rename_keys = false;
                owe_draw = false;
                s.launch_error = None;
                last_status = Instant::now() - Duration::from_secs(2);
                home.searching = false;
                home.query.clear();
                visit=visit.wrapping_add(1);
                edit::invalidate_image_apps();
                apps_epoch = apps_epoch.wrapping_add(1);
                let look_changed = violet::faceplate::refresh();
                pull::read_spring();
                home.index=violet::faceplate::look().is("home","index");
                on_keys = false;
                home.editing=violet::sys("get home.edit")=="on";
                if home.editing{let _=violet::sys("set home.edit off");}
                let (loaded_layout, layout_externally_updated) = edit::Layout::load_checking_external();
                home.layout = loaded_layout;
                deferred_layout_reload = false;
                let dismiss="/tmp/.faceplate-suggestion.dismiss";
                if let Ok(id) = std::fs::read_to_string(dismiss) {
                    let _ = std::fs::remove_file(dismiss);
                    if matches!(id.as_str(),"weather"|"browser"|"camera"|"messages"|"calendar") {
                        home.layout.hidden.insert(format!("{}{id}",edit::SUGGEST));
                        if let Err(err)=home.layout.save(){println!("home: layout save: {err}")}
                    }
                }
                let catalog_raw = std::fs::read_to_string("/apps/.home").unwrap_or_default();
                installed = ui::apps(&catalog_raw);
                // (9 Dec) the build on Home as it is now (the tiles stand under it)
                let update_moved = take_update(&mut home, &mut s, read_update_banner());
                let next_offer = filter_dismissed_offer(mac_offer::Offer::read(), &mut dismissed_offer);
                let mac_offer_moved = take_mac_offer(&mut home, &mut s, next_offer);
                let build_moved = take_build(&mut home, &mut s, violet::faceplate::building::read(), boot_at);
                // (not for the tiles alone: their order can differ at each return)
                if update_moved || mac_offer_moved || build_moved {
                    slid = Some(Instant::now());
                }
                // the games their owner put on Home in the Arcade (or took off) since
                home.layout.games=games::read();
                if !layout_externally_updated {
                    install_arrival_pending |= record_home_installations(&mut home.layout, &installed);
                }
                if install_arrival_pending {
                    home.scroll = 0.0;
                    grid.set(0.0);
                }
                let restore=violet::sys("get home.restore");
                let restore_id=restore.trim();
                if !matches!(restore_id,""|"empty"|"-") && !restore_id.starts_with("error") {
                    let previous=home.layout.clone();
                    home.layout.hidden.remove(restore_id);
                    if games::is_game(restore_id) {
                        home.layout.games=games::with(&home.layout.games,restore_id,true);
                    }
                    match home.layout.save() {
                        Ok(()) => { if !games::is_game(restore_id) || games::write(&home.layout.games) { let _=violet::sys("set home.restore -"); } }
                        Err(err) => { home.layout=previous;println!("home: restore save: {err}"); }
                    }
                }
                s.apps=home.layout.visible(&installed,visit);
                // (the names given in the hold menu's Rename or in My Violet)
                home.layout.read_names(s.apps.iter().map(|a| a.name.as_str()));
                if was_snap.differs_from(&home, &s, look_changed) {
                    home.clear_tile_cache();
                    pull::forget();
                }
                if was_snap.apps != s.apps {
                    art.prepare(&fonts, &s.apps);
                }
                home.lifted=None;
                gliding = None;
                carry = None;
                settling.clear();
                home.apart.clear();
                drop_press(&mut press, &mut stage);
                home.foot.place(home.editing);
                // (9 Dec, the owner: closing an app whose tile is low on Home "glitches, it tries to
                // bring Home back") arranging clamps to the scroll Home has without the first run at
                // its foot: scrolled down to a low tile, above the first run's words, Home jumped up by
                // their room as the window came into the tile, and the tile went under them. Home
                // keeps where it was, within the scroll it really has (the first run's room too).
                let kept = home.scroll;
                bin_now(&mut home, &mut s, &installed, visit, &mut swallow, &mut stage);
                home.arrange_for(&s.apps, &s);
                home.scroll = bento::snap_within(kept, home.max_scroll_for(&s));
                let grid_y_changed = (was_grid_y - bento::grid_y()).abs() > 0.5
                    || update_moved
                    || mac_offer_moved
                    || build_moved;
                let layout_changed = was_snap.differs_from(&home, &s, look_changed)
                    || was_snap.cells != home.cells
                    || was_scroll != home.scroll
                    || grid_y_changed
                    || !layout_matches_canvas(&home, &s);
                // (the runtime reads the tiles' corner for the next opening from the list too:
                // told in the look Home is shown in now; skip write when nothing moved since FOCUS_LOST)
                if layout_changed || was_editing || was_searching {
                    land::publish(&home, &s);
                }
                let open_request = violet::faceplate::OPEN_REQUEST;
                if let Ok(name) = std::fs::read_to_string(open_request) {
                    if std::fs::remove_file(open_request).is_ok() {
                        let listed = catalog_raw.lines().filter_map(|line| line.split_once('\t')).any(|(id, _)| id == name);
                        if (listed || name == "agent") && name != "home" && !name.is_empty()
                            && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')) {
                            if violet::sys(&format!("open /apps/{name}")) == "ok" { continue; }
                            s.launch_error = Some(format!("Couldn’t open {name}"));
                        }
                    }
                }
                let visual_changed = layout_changed
                    || was_searching
                    || was_editing
                    || was_had_overlay
                    || was_build != s.build
                    || was_update != s.update
                    || was_mac_offer != s.mac_offer
                    || s.launch_error.is_some()
                    || (cfg!(target_os = "macos")
                        && glance.as_ref().and_then(|g| g.now()).map(|t| (t.day, t.hour, t.minute)) != shown_tick);
                if home.editing && s.sheet.is_none() {
                    // Home shown in edit mode (from Settings): Home at rest drawn whole once and
                    // edit mode's still picture made from it (it was drawn whole again on the
                    // next frame)
                    s.now = glance.as_ref().and_then(|g| g.now());
                    unblur(&mut c);
                    home.editing = false;
                    home.still = true;
                    let all = c.bounds();
                    home.draw(&mut c, &fonts, &s, all);
                    home.still = false;
                    drop_still(&mut flat, &mut stage);
                    drop_still(&mut was_flat, &mut stage);
                    let tiles = Rect::new(0, violet::faceplate::px(bento::FIELD_Y), violet::W as i32, violet::H as i32);
                    flat = Some(enter_edit(&mut c, &mut home, &s, &fonts, &mut stage, &[], tiles));
                    home.draw_done(&mut c);
                    show(&mut c, &mut screen, all, &home, &s);
                } else {
                    // (the window let go is still on its way into its tile over Home; skip the
                    // 50-85 ms full-screen redraw when Home's surface is already up to date)
                    if visual_changed {
                        draw_settled(&mut c, &mut s, &home, &glance, &mut screen, &mut stage);
                    }
                    if std::mem::take(&mut install_arrival_pending) {
                        landing = land::Landing::install_arrival_in(&home, &s, &mut stage);
                    }
                }
                if whats_new::consume_reopen_request() {
                    if let Some(notes) = whats_new::load_notes() {
                        let now = Instant::now();
                        whats_new_screen = Some(whats_new::Screen::open(notes, None, now));
                        let all = c.bounds();
                        home.draw(&mut c, &fonts, &s, all);
                        if let Some(wn) = whats_new_screen.as_ref() {
                            wn.draw(&mut c, &home.fonts, now);
                        }
                        show(&mut c, &mut screen, all, &home, &s);
                    }
                }
                if last_fetch.elapsed() > Duration::from_secs(120) || (cfg!(target_os = "macos") && glance.as_ref().is_some_and(|g| g.city != city())) {
                    last_fetch = Instant::now();
                    refresh();
                }
            }
            Ok(e) if e.kind == violet::device::LIFECYCLE && e.value == violet::device::FOCUS_LOST => {
                focused = false;
                home.keyboard.cancel_emoji_touch();
                pull = None;
                drag = None;
                drag_was_scroll = None;
                frame_due_at = None;
                s.sheet = None;
                sheet_under = None;
                hold = None;
                renaming = None;
                rename_keys = false;
                // (a tile still taking its landing or press is whole again in Home's surface,
                // which the runtime shows round what is opening now: it stayed there smaller
                // and sampled between its pixels, a soft square among the tiles until Home was
                // shown again)
                if let Some(l) = landing.take() {
                    let r = l.rect;
                    stage.keep(l.into_canvas());
                    let mut apart = stage.screen();
                    land::draw_apart(&mut c, &mut apart, r, |cv, r| home.draw(cv, &fonts, &s, r));
                    stage.keep_screen(apart);
                }
                if let Some(p) = press.take() {
                    let r = p.rect;
                    stage.keep(p.into_canvas());
                    let mut apart = stage.screen();
                    land::draw_apart(&mut c, &mut apart, r, |cv, r| home.draw(cv, &fonts, &s, r));
                    stage.keep_screen(apart);
                }
                // something came in front: the runtime is told where every tile stands now, so
                // that whatever it is goes back into its own tile as Home shows it (land.rs)
                land::publish(&home, &s);
            }
            // memory is low and Home is behind: the canvases made ahead for edit mode are let
            // go (made again, one a frame, once Home is at rest in front)
            Ok(e) if e.low_memory() => {
                home.clear_tile_cache();
                if !home.editing {
                    drop_still(&mut flat, &mut stage);
                    drop_still(&mut was_flat, &mut stage);
                    stage = glide::Stage::default();
                    ahead = false;
                }
            }
            // an application closing has landed in its tile (the runtime's frame): the tile
            // gives way under it and comes back (land.rs)
            // (taken back: the app was caught again before it arrived)
            Ok(e) if e.kind == violet::device::LIFECYCLE && e.value == violet::device::APPS_CHANGED => {
                edit::invalidate_image_apps();
                apps_epoch = apps_epoch.wrapping_add(1);
                let look_changed = violet::faceplate::refresh();
                home.index = violet::faceplate::look().is("home", "index");
                let prev_snap = HomeVisualSnapshot::of(&home, &s);
                let prev_mac_offer = s.mac_offer.clone();
                let mut layout_externally_updated = false;
                if !should_defer_layout_reload(home.editing, drag.is_some()) {
                    let (loaded, external) = edit::Layout::load_checking_external();
                    home.layout = loaded;
                    layout_externally_updated = external;
                    deferred_layout_reload = false;
                } else {
                    deferred_layout_reload = true;
                }
                installed = ui::apps(&std::fs::read_to_string("/apps/.home").unwrap_or_default());
                // (9 Dec) an app installed: the build/offer on Home goes as the app arrives, read now
                // rather than at the next poll (the tiles would jump up under the landing)
                let next_offer = filter_dismissed_offer(mac_offer::Offer::read(), &mut dismissed_offer);
                let moved = take_mac_offer(&mut home, &mut s, next_offer)
                    | take_build(&mut home, &mut s, violet::faceplate::building::read(), boot_at);
                if !deferred_layout_reload && !layout_externally_updated {
                    install_arrival_pending |= record_home_installations(&mut home.layout, &installed);
                }
                if install_arrival_pending && !home.editing && !home.searching && drag.is_none() {
                    home.scroll = 0.0;
                    grid.set(0.0);
                }
                s.apps = home.layout.visible(&installed, visit);
                if moved || prev_snap.apps != s.apps {
                    slid = Some(Instant::now());
                }
                // a finger already down holds the app it came down on, not the place it had
                s.pressed = s.pressed.and_then(|i| still_the_tile(i, &prev_snap.apps, &s.apps));
                if let Some(d) = drag.as_mut() {
                    d.tile = d.tile.and_then(|i| still_the_tile(i, &prev_snap.apps, &s.apps));
                }
                home.layout.read_names(s.apps.iter().map(|a| a.name.as_str()));
                let visual_differs = prev_snap.differs_from(&home, &s, look_changed)
                    || moved
                    || prev_mac_offer != s.mac_offer;
                if visual_differs {
                    home.clear_tile_cache();
                    pull::forget();
                    art.prepare(&fonts, &s.apps);
                    home.arrange_for(&s.apps, &s);
                    drop_landing(&mut landing, &mut stage);
                    land::publish(&home, &s);
                    if home.editing {
                        drop_still(&mut flat, &mut stage);
                        drop_still(&mut was_flat, &mut stage);
                        owe_draw = true;
                    } else if !home.searching
                        && s.sheet.is_none()
                        && hold.is_none()
                        && renaming.is_none()
                        && whats_new_screen.is_none()
                    {
                        owe_draw = false;
                        draw_settled(&mut c, &mut s, &home, &glance, &mut screen, &mut stage);
                        if focused && drag.is_none() && std::mem::take(&mut install_arrival_pending) {
                            landing = land::Landing::install_arrival_in(&home, &s, &mut stage);
                        }
                    } else {
                        owe_draw = true;
                    }
                }
            }
            Ok(e) if e.kind == violet::device::LIFECYCLE && e.value == land::LANDED && e.code == 0 => {
                told = None;
                if let Some(l) = landing.take() {
                    let r = l.rect;
                    stage.keep(l.into_canvas());
                    home.draw(&mut c, &fonts, &s, r);
                    show(&mut c, &mut screen, r, &home, &s);
                }
            }
            Ok(e) if e.kind == violet::device::LIFECYCLE && e.value == land::LANDED => {
                let t = land::Told::of(e.x, e.y, e.code, e.t_us, Instant::now());
                if t.due() > Instant::now() {
                    told = Some(t);
                } else if focused && !home.editing && !home.searching && s.sheet.is_none() && drag.is_none() && pull.is_none() {
                    told = None;
                    // (a tile still taking an earlier landing is whole first: it stayed smaller and softened;
                    // drawn apart, as a window may be closing over Home, land.rs `draw_apart`)
                    if let Some(l) = landing.take() {
                        let r = l.rect;
                        stage.keep(l.into_canvas());
                        let mut apart = stage.screen();
                        land::draw_apart(&mut c, &mut apart, r, |cv, r| home.draw(cv, &fonts, &s, r));
                        stage.keep_screen(apart);
                        show(&mut c, &mut screen, r, &home, &s);
                    }
                    landing = land::Landing::start_at_in(&home, &s, e.x, e.y, e.code, t.began, &mut stage);
                    if let Some(l) = landing.as_mut() {
                        let r = l.rect;
                        l.frame(&mut c, violet::frame::time());
                        over_key(&mut c, &home, &s, r);
                        show(&mut c, &mut screen, r, &home, &s);
                        showed_frame = true;
                    }
                }
            }
            Ok(e) if e.kind == KEY_DOWN && e.code == KEY_POWER => {
                println!("home: power sheet");
                // (the hold menu or the Rename sheet goes at once: Home as it stood under it)
                if hold.is_some() || renaming.is_some() {
                    let held = hold.take().map(|m| (m.base, m.tile_shown.then_some(m.tile)));
                    let under = renaming.take().map(|r| r.under);
                    match (held, under) {
                        _ if owe_draw => {
                            owe_draw = false;
                            s.pressed = None;
                            draw(&mut c, &mut s, &home, &glance, &mut screen);
                        }
                        (Some((base, tile)), _) => {
                            c.copy_rows(&base, 0, c.h as i32);
                            if let Some(r) = tile {
                                home.draw(&mut c, &fonts, &s, r);
                            }
                        }
                        (None, Some(under)) => c.copy_rows(&under, 0, c.h as i32),
                        _ => {}
                    }
                    rename_keys = false;
                }
                drag = None;
                pull = None;
                let now = Instant::now();
                match s.sheet.as_mut() {
                    // on its way down: up again from where it is
                    Some(sh) => sh.reopen(now),
                    None => {
                        // (a pressed tile lets go first: Home as it stands, sharp, under the sheet)
                        if let Some(r) = s.pressed.take().and_then(|i| home.tile_rect(i)) {
                            home.draw(&mut c, &fonts, &s, r);
                        }
                        // (and a tile still taking its landing, or coming back from a press, is
                        // whole: nothing draws over the sheet's frames, and Home under it is
                        // Home at rest)
                        if let Some(l) = landing.take() {
                            let r = l.rect;
                            stage.keep(l.into_canvas());
                            home.draw(&mut c, &fonts, &s, r);
                        }
                        if let Some(p) = press.take() {
                            let r = p.rect;
                            stage.keep(p.into_canvas());
                            home.draw(&mut c, &fonts, &s, r);
                        }
                        unblur(&mut c);
                        let mut under = sheet_under.take().filter(|u| u.w == c.w && u.h == c.h).unwrap_or_else(|| Canvas::new(c.w, c.h));
                        under.copy_rows(&c, 0, c.h as i32);
                        sheet_under = Some(under);
                        s.sheet = Some(sheet::Sheet::rising(now));
                    }
                }
                drop_press(&mut press, &mut stage);
                // a tile carried in edit mode is let go where it is: it comes down in its place
                // (the finger's touch is the sheet's from here on)
                if let Some((id, _, _)) = home.lifted.take() {
                    if let Err(err) = home.layout.save() { println!("home: layout save: {err}") }
                    match (carry.as_mut().filter(|cr| cr.name == id), s.apps.iter().position(|a| a.name == id).and_then(|i| home.tile_rect(i))) {
                        (Some(cr), Some(cell)) => cr.land(cell, (0.0, 0.0), now),
                        _ => drop_carry(&mut carry, &mut home, &mut flat, &mut stage),
                    }
                }
            }
            // the hold menu: a size or a row pressed and chosen as the finger lifts on it; a touch
            // beside it closes it; the finger that held lifting lets the tile out of its press
            Ok(e) if hold.is_some() && s.sheet.is_none() && matches!(e.kind, TOUCH_DOWN | TOUCH_MOVE | TOUCH_UP) => {
                let now = Instant::now();
                let tiles = Rect::new(0, violet::faceplate::px(bento::FIELD_Y), violet::W as i32, violet::H as i32);
                let Some(m) = hold.as_mut() else { continue };
                let was = m.pressed;
                let mut chose = None;
                match e.kind {
                    TOUCH_DOWN if !m.closing() => {
                        m.down = false;
                        m.pressed = m.hit(e.x, e.y);
                        if m.pressed.is_none() && !m.contains(e.x, e.y) {
                            m.close(now);
                            violet::haptic("tick");
                        }
                    }
                    TOUCH_MOVE => {
                        if m.pressed.is_some() && m.hit(e.x, e.y) != m.pressed {
                            m.pressed = None;
                        }
                    }
                    TOUCH_UP => {
                        if m.down {
                            m.release();
                        } else {
                            chose = m.pressed.take().filter(|h| m.hit(e.x, e.y) == Some(*h));
                        }
                    }
                    _ => {}
                }
                if m.pressed != was && !m.closing() {
                    m.paint(&home.fonts);
                    if !m.animating(now) {
                        let r = m.at;
                        m.compose(&mut c, r, now);
                        show(&mut c, &mut screen, r, &home, &s);
                    }
                }
                let Some(hit) = chose else { continue };
                violet::haptic("tick");
                let name = m.name.clone();
                match hit {
                    // (your own application) its source opened, or made private: the menu closes
                    hold::Hit::Source => {
                        hold::set_open_source(&name, !hold::open_source(&name));
                        if let Some(m) = hold.as_mut() {
                            m.close(Instant::now());
                        }
                    }
                    hold::Hit::Rename | hold::Hit::Edit => {
                        // the menu goes at once: Home as it stood, the tile at rest
                        let Some(m) = hold.take() else { continue };
                        c.copy_rows(&m.base, 0, c.h as i32);
                        let at = s.apps.iter().position(|a| a.name == name);
                        if owe_draw {
                            owe_draw = false;
                            draw(&mut c, &mut s, &home, &glance, &mut screen);
                        } else {
                            home.draw(&mut c, &fonts, &s, m.tile);
                        }
                        match hit {
                            hold::Hit::Rename => {
                                let title = at.map(|i| ui::display_label(&s.apps[i]).to_string()).unwrap_or_default();
                                let shown = edit::renamed(&name).unwrap_or_else(|| title.clone());
                                let mut under = stage.screen();
                                under.copy_rows(&c, 0, c.h as i32);
                                let r = rename::Rename::open(&name, &title, &shown, under, now);
                                renaming = Some(r);
                            }
                            hold::Hit::Edit => edit_now = true,
                            hold::Hit::Source => {}
                        }
                        let all = c.bounds();
                        show(&mut c, &mut screen, all, &home, &s);
                    }
                }
            }
            // the Rename sheet: its keyboard, Save and Cancel (nothing while it rises or falls)
            Ok(e) if renaming.is_some() && s.sheet.is_none() && (matches!(e.kind, TOUCH_DOWN | TOUCH_MOVE | TOUCH_UP) || violet::keyboard::from_event(&e).is_some()) => {
                let now = Instant::now();
                let Some(r) = renaming.as_mut() else { continue };
                if r.moving() || r.closing {
                    rename_keys = false;
                    continue;
                }
                let mut keys = Vec::new();
                let mut area = Rect::new(0, 0, 0, 0);
                let mut done = rename::Done::Nothing;
                match e.kind {
                    TOUCH_DOWN if r.on_keys(e.y) => {
                        rename_keys = true;
                        keys = r.keyboard.touch(TOUCH_DOWN, e.x, e.y, &r.text.clone());
                        area = rename::Rename::keyboard_area();
                    }
                    TOUCH_DOWN => {
                        r.pressed = r.hit(e.x, e.y);
                        area = rename::Rename::keys_area();
                    }
                    TOUCH_MOVE | TOUCH_UP if rename_keys => {
                        keys = r.keyboard.touch(e.kind, e.x, e.y, &r.text.clone());
                        area = rename::Rename::keyboard_area();
                        rename_keys = e.kind != TOUCH_UP;
                    }
                    TOUCH_MOVE => {
                        if r.pressed.is_some() && r.hit(e.x, e.y) != r.pressed {
                            r.pressed = None;
                            area = rename::Rename::keys_area();
                        }
                    }
                    TOUCH_UP => {
                        if let Some(h) = r.pressed.take().filter(|h| r.hit(e.x, e.y) == Some(*h)) {
                            violet::haptic("tick");
                            done = if h == rename::Hit::Save { rename::Done::Saved } else { rename::Done::Cancelled };
                        }
                        area = rename::Rename::keys_area();
                    }
                    _ => {
                        if let Some(k) = violet::keyboard::from_event(&e) {
                            keys.push(k);
                        }
                    }
                }
                if !keys.is_empty() {
                    let (changed, d) = r.typed(keys);
                    if changed {
                        area = area.union(rename::Rename::field_area());
                    }
                    if d != rename::Done::Nothing {
                        done = d;
                    }
                }
                match done {
                    rename::Done::Nothing => {
                        if !area.is_empty() {
                            r.draw(&mut c, &home.fonts, &fonts, area);
                            show(&mut c, &mut screen, area, &home, &s);
                        }
                    }
                    rename::Done::Saved | rename::Done::Cancelled => {
                        if done == rename::Done::Saved {
                            home.layout.rename(&r.id, &r.text, &r.title);
                            if let Err(err) = home.layout.save() { println!("home: layout save: {err}") }
                            violet::haptic("commit");
                            // (Home under it with the new name on its tile)
                            if let Some(t) = s.apps.iter().position(|a| a.name == r.id).and_then(|i| home.tile_rect(i)) {
                                home.draw(&mut r.under, &fonts, &s, t);
                            }
                        }
                        r.close(now);
                        rename_keys = false;
                    }
                }
            }
            Ok(e) if whats_new_screen.is_some() && matches!(e.kind, TOUCH_DOWN | TOUCH_MOVE | TOUCH_UP) => {
                let now = Instant::now();
                let mut redraw_wn = false;
                if let Some(wn) = whats_new_screen.as_mut() {
                    if wn.closing_at.is_none() {
                        let kr = whats_new::key_rect();
                        match e.kind {
                            TOUCH_DOWN => {
                                if kr.contains(e.x, e.y) {
                                    wn.pressed_key = true;
                                    redraw_wn = true;
                                } else if e.y >= violet::H as i32 - 140 {
                                    wn.swipe_start_y = Some(e.y);
                                }
                            }
                            TOUCH_MOVE => {
                                if wn.pressed_key && !kr.contains(e.x, e.y) {
                                    wn.pressed_key = false;
                                    redraw_wn = true;
                                } else if let Some(sy) = wn.swipe_start_y {
                                    if sy - e.y >= 60 {
                                        wn.swipe_start_y = None;
                                        violet::haptic("tick");
                                        wn.dismiss(now);
                                        redraw_wn = true;
                                    }
                                }
                            }
                            TOUCH_UP => {
                                wn.swipe_start_y = None;
                                if wn.pressed_key {
                                    wn.pressed_key = false;
                                    if kr.contains(e.x, e.y) {
                                        violet::haptic("tick");
                                        wn.dismiss(now);
                                    }
                                    redraw_wn = true;
                                }
                            }
                            _ => {}
                        }
                    }
                }
                if redraw_wn {
                    let all = c.bounds();
                    if whats_new_screen.as_ref().is_some_and(|wn| wn.offset_y(now) > 0.0) {
                        home.draw(&mut c, &fonts, &s, all);
                    }
                    if let Some(wn) = whats_new_screen.as_ref() {
                        wn.draw(&mut c, &home.fonts, now);
                    }
                    show(&mut c, &mut screen, all, &home, &s);
                }
            }
            Ok(e) if s.offer_sheet.is_some() && matches!(e.kind, TOUCH_DOWN | TOUCH_MOVE | TOUCH_UP) => {
                match e.kind {
                    TOUCH_DOWN => {
                        if let Some(sh) = s.offer_sheet.as_mut() {
                            sh.pressed = sh.hit(e.x, e.y);
                            if sh.pressed.is_some() {
                                violet::haptic("press");
                            }
                        }
                        draw(&mut c, &mut s, &home, &glance, &mut screen);
                    }
                    TOUCH_MOVE => {
                        if let Some(sh) = s.offer_sheet.as_mut() {
                            if sh.pressed.is_some() && sh.hit(e.x, e.y) != sh.pressed {
                                sh.pressed = None;
                                draw(&mut c, &mut s, &home, &glance, &mut screen);
                            }
                        }
                    }
                    TOUCH_UP => {
                        let action = s.offer_sheet.as_mut().and_then(|sh| {
                            let p = sh.pressed.take();
                            p.filter(|_| sh.hit(e.x, e.y) == p).map(|p| sh.act(p))
                        });
                        match action {
                            Some(act @ (mac_offer::Act::GoBack | mac_offer::Act::Keep)) => {
                                violet::haptic("commit");
                                s.offer_sheet = None;
                                if hand::here(hand::Card::Mac) {
                                    ask_display(act, s.mac_offer.as_ref());
                                }
                            }
                            Some(mac_offer::Act::Settings) => {
                                violet::haptic("commit");
                                s.offer_sheet = None;
                                let _ = violet::sys("set ui.settings updates");
                                let _ = violet::sys("open /apps/settings");
                            }
                            Some(mac_offer::Act::Restart) => {
                                violet::haptic("commit");
                                s.offer_sheet = None;
                                // (the keys of one sheet say the same; a computer may restart the phone anyway)
                                if hand::here(hand::Card::Mac) {
                                    println!("home: the system being tried is left -> power reboot");
                                    restart();
                                }
                            }
                            Some(act @ (mac_offer::Act::Install | mac_offer::Act::Try)) => {
                                violet::haptic("commit");
                                let as_try = act == mac_offer::Act::Try;
                                let cmd = if as_try { "offer_try" } else { "offer_accept" };
                                println!("home: personal OS offer confirmed -> {cmd}");
                                let by_hand = !hand::wanted(hand::Card::Mac, &send_agent_cmd(&mut cmd_seq, cmd));
                                s.offer_sheet = None;
                                if let Some(o) = s.mac_offer.clone().filter(|_| by_hand) {
                                    if take_mac_offer(&mut home, &mut s, Some(o.accept(as_try))) {
                                        drop_still(&mut flat, &mut stage);
                                        drop_landing(&mut landing, &mut stage);
                                        land::publish(&home, &s);
                                    }
                                }
                            }
                            Some(mac_offer::Act::Stay) => {
                                violet::haptic("tick");
                                println!("home: the Mac's system is kept");
                                if let Some(o) = &s.mac_offer {
                                    dismissed_offer = Some((o.offer_id.clone(), o.title.clone(), Instant::now()));
                                }
                                send_agent_cmd(&mut cmd_seq, "offer_dismiss");
                                if take_mac_offer(&mut home, &mut s, None) {
                                    drop_still(&mut flat, &mut stage);
                                    drop_landing(&mut landing, &mut stage);
                                    land::publish(&home, &s);
                                }
                            }
                            Some(mac_offer::Act::Close) => {
                                violet::haptic("tick");
                                s.offer_sheet = None;
                            }
                            None => {}
                        }
                        draw(&mut c, &mut s, &home, &glance, &mut screen);
                    }
                    _ => {}
                }
            }
            Ok(e) if e.kind == TOUCH_DOWN && s.sheet.is_some() => {
                // (on its way up or down a touch on the sheet does nothing)
                let now = Instant::now();
                if s.sheet.as_ref().is_some_and(|sh| !sh.moving() && !sh.closing && !sh.going) {
                    let hit = sheet::sheet_hit(e.x, e.y);
                    if let Some(sh) = s.sheet.as_mut() {
                        match hit {
                            // a touch beside the row: it goes down
                            None if !sheet::card().contains(e.x, e.y) => {
                                sh.close(now);
                            }
                            // the red key taken: held, the bar grows (`press`)
                            Some(sheet::SheetHit::Off) => {
                                sh.take(now);
                                violet::haptic("press");
                            }
                            hit => sh.pressed = hit,
                        }
                    }
                    // a key pressed: the row alone, over Home as it was
                    if let (Some(sh), Some(under)) = (s.sheet.as_ref().filter(|sh| !sh.closing), sheet_under.as_ref()) {
                        sheet::frame(&mut c, under, &home.fonts, sh, sheet::card(), now);
                        show(&mut c, &mut screen, sheet::card(), &home, &s);
                    }
                }
            }
            // a finger holding the red key slides off it: it has let go (`tick`, the bar goes back)
            Ok(e) if e.kind == TOUCH_MOVE && s.sheet.as_ref().is_some_and(|sh| sh.held_at.is_some()) && !sheet::key().contains(e.x, e.y) => {
                if s.sheet.as_mut().is_some_and(|sh| sh.let_go(Instant::now())) {
                    violet::haptic("tick");
                }
            }
            Ok(e) if e.kind == TOUCH_UP && s.sheet.is_some() => {
                let now = Instant::now();
                // the red key let go before the end: nothing happens, the bar goes back
                if s.sheet.as_mut().is_some_and(|sh| sh.let_go(now)) {
                    violet::haptic("tick");
                }
                match s.sheet.as_mut().and_then(|sheet| sheet.pressed.take()) {
                    Some(sheet::SheetHit::Off) => {}
                    Some(sheet::SheetHit::Cancel) => {
                        if let Some(sh) = s.sheet.as_mut() {
                            sh.close(now);
                        }
                    }
                    None => {}
                }
                // (a key let go: the row alone again, its key in its own tone)
                if let (Some(sh), Some(under)) = (s.sheet.as_ref().filter(|sh| !sh.moving() && !sh.going), sheet_under.as_ref()) {
                    sheet::frame(&mut c, under, &home.fonts, sh, sheet::card(), now);
                    show(&mut c, &mut screen, sheet::card(), &home, &s);
                }
            }
            // Searching, a swipe up from the bottom edge closes the search and goes back to the
            // tiles, as a tap beside the field does. A tap there, or a slide sideways or down,
            // is the keyboard's (space, 123, search are in that strip), from where it began.
            Ok(e) if e.kind == TOUCH_DOWN && home.searching && e.y >= violet::H as i32 - violet::faceplate::px(34.0) => {
                edge = Some((e.x, e.y, false));
            }
            Ok(e) if edge.is_some() && e.kind != TOUCH_DOWN => 'edge_arm: {
                let Some((ox, oy, closed)) = edge else { break 'edge_arm };
                if closed {
                    if e.kind == TOUCH_UP {
                        edge = None;
                    }
                    break 'edge_arm;
                }
                let (dx, dy) = (e.x - ox, e.y - oy);
                let slop = violet::faceplate::px(violet::faceplate::tokens::gesture::SLOP);
                if -dy > slop && -dy > dx.abs() {
                    close_search(&mut pull, &mut c, &mut home, &s, &fonts);
                    pull_needs_draw = true;
                    edge = if e.kind == TOUCH_UP { None } else { Some((ox, oy, true)) };
                    break 'edge_arm;
                }
                if e.kind == TOUCH_MOVE && dx * dx + dy * dy < slop * slop {
                    break 'edge_arm;
                }
                edge = None;
                on_keys = e.kind != TOUCH_UP;
                let kb = pull.as_ref().map_or(0, |p| p.kb_shift());
                let mut keys = home.keyboard.touch(TOUCH_DOWN, ox, oy - kb, &home.query.clone());
                keys.extend(home.keyboard.touch(e.kind, e.x, e.y - kb, &home.query.clone()));
                pull_needs_draw |= typed(&mut home, &s, keys, &mut c, &fonts, &mut screen, pull.as_mut());
            }
            Ok(e) if e.kind == TOUCH_DOWN => 'down_arm: {
                // (the keyboard still rising with search is touched where it is drawn)
                let kb = pull.as_ref().map_or(0, |p| p.kb_shift());
                if home.searching && e.y >= violet::keyboard::TOP + kb {
                    // a touch that begins on the keyboard is the keyboard's until it lifts
                    on_keys = true;
                    let keys = home.keyboard.touch(TOUCH_DOWN, e.x, e.y - kb, &home.query.clone());
                    pull_needs_draw |= typed(&mut home, &s, keys, &mut c, &fonts, &mut screen, pull.as_mut());
                    break 'down_arm;
                }
                // tiles still moving are caught where they are: that touch presses nothing
                let now = Instant::now();
                if let Some(was) = drag_was_scroll.take() {
                    showed_frame |= scroll_tiles(&mut c, &home, &s, &fonts, &mut screen, was, false);
                    frame_due_at = None;
                }
                grid.resize(grid_view(), home.max_scroll_for(&s));
                if !grid.moving() {
                    grid.set(home.scroll);
                }
                let caught = !home.searching && !home.editing
                    && grid.down(e.y as f32 / violet::faceplate::SCALE, violet::faceplate::scroll::stamp(e.t_us, now), now);
                if caught {
                    home.scroll = grid.shown().max(0.0);
                }
                // a pull (or search's stretch) still moving by itself is caught where it is
                // drawn, the moment the finger lands, as a list is: the finger leads it from
                // there with no slop (round 4; it went on under a finger already down, and
                // jumped once the slop was crossed). One on its way open is search's stretch.
                let mut held: Option<bool> = None;
                if let Some(p) = pull.as_mut().filter(|_| !home.editing) {
                    let (y, t) = (e.y as f32 / violet::faceplate::SCALE, stamp(&e));
                    if p.stretching() {
                        if p.take_hold(y, t, now) {
                            held = Some(true);
                        }
                    } else if home.searching && p.target == Some(1.) && p.moving_by_itself() {
                        p.catch_open(y, t);
                        held = Some(true);
                    } else if p.take_hold(y, t, now) {
                        held = Some(false);
                    }
                }
                let mut tile = home.hit_with(&s, e.x, e.y).filter(|&i| i < s.apps.len());
                // (a tile coming down where it belongs is taken where it is drawn)
                // (the last one let go lies over the others, so it is the one found first)
                let on = |cr: &carry::Carry| home.editing && cr.landing() && cr.drawn.is_some_and(|r| r.contains(e.x, e.y));
                if let Some(cr) = carry.as_ref().filter(|cr| on(cr)) {
                    tile = s.apps.iter().position(|a| a.name == cr.name);
                } else if let Some(cr) = settling.iter().rev().find(|cr| on(cr)) {
                    tile = s.apps.iter().position(|a| a.name == cr.name);
                }
                // (in search a drag either way stretches the field and what was found; on Home
                // a drag down pulls search, unless Home is scrolled or was caught coasting)
                drag = Some(Drag { began:Instant::now(), grab_offset:None, exchanged:None, tile, start_x: e.x, start_y: e.y, start_scroll: home.scroll,
                    search_pull: held.map(|_| 0.0),
                    search_pull_blocked: held.is_none() && (home.scroll > 0. || caught),
                    stretch: held == Some(true),
                    trail: carry::Trail::new(e.x, e.y, stamp(&e)), at: (e.x, e.y), moved: caught || held.is_some() });
                // (search still opening or closing: the touch presses nothing, as a touch that
                // catches a coasting list; drawing the tile pressed at rest over the moving frame
                // was a flash)
                if home.editing || caught || pull.is_some() { s.pressed = None; break 'down_arm; }
                s.pressed = home.hit_with(&s, e.x, e.y).filter(|&i| home.searching || !slid_under(i, slid, unsheeted, Instant::now()));
                // (9 Dec) the agent's key (or the bar's microphone) pressed: it grows as the
                // island does under a finger and settles back when it is let go (key.rs `pulse_at`)
                if let Some(l) = home.key_layout(&s).filter(|_| matches!(s.pressed, Some(ui::AGENT_KEY) | Some(ui::AGENT_MIC))) {
                    let (part, width) = if s.pressed == Some(ui::AGENT_MIC) { (key::Press::Mic, l.mic.map_or(40.0, |m| m.2)) } else { (key::Press::Key, l.key.2) };
                    home.key_motion.press(part, width, violet::frame::time());
                }
                if let Some(i) = s.pressed.filter(|&i| i < s.apps.len() && !home.searching) {
                    // pressed: the tile goes down on the press spring (press.rs); a tile still
                    // taking its landing hands over its size and the way it is going
                    // (as does the same tile still coming back from a tap a moment ago; another
                    // one still coming back is whole at once, a few hundredths of its size)
                    let again = match press.take() {
                        Some(p) if p.name == s.apps[i].name => {
                            let sz = p.size();
                            stage.keep(p.into_canvas());
                            Some(sz)
                        }
                        Some(p) => {
                            let r = p.rect;
                            stage.keep(p.into_canvas());
                            home.draw(&mut c, &fonts, &s, r);
                            show(&mut c, &mut screen, r, &home, &s);
                            None
                        }
                        None => None,
                    };
                    let (from, speed) = match landing.take_if(|l| l.name == s.apps[i].name) {
                        Some(l) => {
                            let now = violet::frame::time();
                            let out = (l.scale(now), l.rate(now));
                            stage.keep(l.into_canvas());
                            out
                        }
                        None => again.unwrap_or((1.0, 0.0)),
                    };
                    press = press::Press::start_in(&home, &s, i, from, speed, &mut stage);
                    if let Some(p) = press.as_mut() {
                        let r = p.rect;
                        p.frame(&mut c, violet::frame::time());
                        over_key(&mut c, &home, &s, r);
                        show(&mut c, &mut screen, r, &home, &s);
                        showed_frame = true;
                    }
                } else if let Some(r) = s.pressed.and_then(|i| home.tile_rect(i)).filter(|_| !home.searching) {
                    home.draw(&mut c, &fonts, &s, r);
                    show(&mut c, &mut screen, r, &home, &s);
                }
            }
            Ok(e) if e.kind == TOUCH_MOVE && on_keys => {
                let kb = pull.as_ref().map_or(0, |p| p.kb_shift());
                let keys = home.keyboard.touch(TOUCH_MOVE, e.x, e.y - kb, &home.query.clone());
                pull_needs_draw |= typed(&mut home, &s, keys, &mut c, &fonts, &mut screen, pull.as_mut());
            }
            Ok(e) if e.kind == TOUCH_UP && on_keys => {
                on_keys = false;
                let kb = pull.as_ref().map_or(0, |p| p.kb_shift());
                let keys = home.keyboard.touch(TOUCH_UP, e.x, e.y - kb, &home.query.clone());
                pull_needs_draw |= typed(&mut home, &s, keys, &mut c, &fonts, &mut screen, pull.as_mut());
            }
            Ok(e) if e.kind == TOUCH_MOVE => {
                if let Some(d) = &mut drag {
                    let dx = (e.x - d.start_x) as f32 / violet::faceplate::SCALE;
                    let dy = (e.y - d.start_y) as f32 / violet::faceplate::SCALE;
                    d.trail.push(e.x, e.y, stamp(&e));
                    d.at = (e.x, e.y);
                    let mut unpressed: Option<usize> = None;
                    // a press the finger has slid off: it comes back up on its spring if the
                    // tiles stay where they are (below), else it is drawn whole where it stands
                    let mut slid: Option<press::Press> = None;
                    if !d.moved && dx.abs().max(dy.abs()) >= violet::faceplate::tokens::gesture::SLOP {
                        d.moved = true;
                        unpressed = s.pressed.take();
                        // the tiles are about to move under the finger: a tile still taking its
                        // landing is whole now, where it stands (the tiles are moved as they
                        // stand on the screen)
                        if let Some(l) = landing.take() {
                            let r = l.rect;
                            stage.keep(l.into_canvas());
                            home.draw(&mut c, &fonts, &s, r);
                            show(&mut c, &mut screen, r, &home, &s);
                        }
                        slid = press.take();
                    }
                    if home.editing {
                        if d.moved && !home.index {
                            if let Some(i)=d.tile.filter(|&i|i<s.apps.len()) {
                                let tiles = Rect::new(0, violet::faceplate::px(bento::FIELD_Y), violet::W as i32, violet::H as i32);
                                if home.lifted.is_none() {
                                    // picked up: a tile still going into the bin is gone now
                                    let mut i = i;
                                    if swallow.is_some() {
                                        // (taking the tile off Home shifts the indices: the finger
                                        // keeps the tile it came down on, by name)
                                        let name = s.apps.get(i).map(|a| a.name.clone());
                                        d.tile = bin_before_pick(&mut home, &mut s, &installed, visit, &mut swallow, &mut gliding, &mut flat, &mut was_flat, &mut stage, &fonts, tiles, name, Instant::now());
                                        let Some(j) = d.tile else { continue };
                                        i = j;
                                    }
                                    home.foot.carry();
                                    // taken hold of (os/shell.js carry onStart)
                                    violet::haptic("press");
                                    let now = Instant::now();
                                    let name = s.apps[i].name.clone();
                                    let Some(cell) = home.tile_rect(i) else { continue };
                                    // (one let go before the last and still coming down is the one
                                    // taken: it is caught as the last one would be)
                                    if carry.as_ref().is_none_or(|cr| cr.name != name) {
                                        if let Some(k) = settling.iter().position(|cr| cr.name == name) {
                                            let cr = settling.remove(k);
                                            if let Some(old) = carry.replace(cr) {
                                                settling.push(old);
                                            }
                                        }
                                    }
                                    if let Some(cr) = carry.as_mut().filter(|cr| cr.name == name) {
                                        // taken again on its way down: where it is now
                                        let (x, y) = cr.top_left(cell);
                                        cr.catch(cell, (e.x - x.round() as i32, e.y - y.round() as i32), now);
                                    } else {
                                        // (another still coming down goes on coming down, under it)
                                        if let Some(old) = carry.take() {
                                            if old.landing() {
                                                settling.push(old);
                                            } else {
                                                fold_carry(old, &mut home, &s, &mut gliding, &mut flat, &mut stage, tiles);
                                            }
                                        }
                                        let Some(sprite) = lift(&home, &s, &mut flat, &mut gliding, &mut stage, i, cell, tiles) else { continue };
                                        // (taken while it still glides to its place: where it is
                                        // drawn now, not where it is going)
                                        let drawn = gliding
                                            .as_ref()
                                            .and_then(|g| g.rects(&home, &s, now).get(&name).copied())
                                            .filter(|r| (r.width(), r.height()) == (cell.width(), cell.height()))
                                            .unwrap_or(cell);
                                        // (held where the finger is as it takes it, past the slop: the
                                        // tile does not jump to the finger, os/shell.js onStart)
                                        let (lw, lh) = carry::lifted_size(sprite.w, sprite.h);
                                        let mut cr = carry::Carry::pick(name.clone(), sprite, (drawn.x0, drawn.y0), (e.x - drawn.x0, e.y - drawn.y0), now);
                                        // (the canvas it is drawn grown in, from those kept)
                                        cr.give_room(stage.canvas(lw, lh));
                                        carry = Some(cr);
                                    }
                                    if !home.is_apart(&name) {
                                        home.apart.push(name);
                                    }
                                }
                                let Some(i) = d.tile.filter(|&i| i < s.apps.len()) else { continue };
                                let Some(cr) = carry.as_mut() else { continue };
                                cr.follow(e.x, e.y);
                                let grab = cr.grab;
                                d.grab_offset = Some(grab);
                                let id=s.apps[i].name.clone();
                                home.lifted=Some((id.clone(),e.x-grab.0,e.y-grab.1));
                                // (faceplate e5e53c9: carried onto the key at the foot it is only
                                // carried; a tile is taken off Home with its own key)
                                exchange(&mut home, &mut s, d, grab, &fonts, &mut stage, &mut gliding, &mut flat, &mut was_flat, Instant::now());
                                // (edit mode's frames draw it where the finger is: nothing of Home
                                // is drawn here)
                            }
                        }
                        continue;
                    }
                    // os/shell.js uses vertical slop of ten logical pixels for pull-to-search.
                    const SEARCH_SLOP: f32 = 10.;
                    if d.search_pull.is_none() && !d.search_pull_blocked && dx.hypot(dy) >= SEARCH_SLOP {
                        if home.searching && dy.abs() >= dx.abs() {
                            // in search, up or down: the field and what was found stretch
                            // (round 4), from where the finger is (the slop is not a jump)
                            d.search_pull = Some(0.0);
                            d.stretch = true;
                        } else if !home.searching && dy >= 0. && dy.abs() >= dx.abs() {
                            d.search_pull = Some(dy.min(SEARCH_SLOP));
                        } else {
                            d.search_pull_blocked = true;
                        }
                    }
                    if d.stretch {
                        s.pressed = None;
                        let (y, t) = (e.y as f32 / violet::faceplate::SCALE, stamp(&e));
                        let p = pull.get_or_insert_with(|| {
                            unblur(&mut c);
                            pull::Pull::stretch(&mut home, &s, &fonts, &c, y, t)
                        });
                        if !p.stretching() {
                            // (search still opening, or its keyboard still rising: caught as it is)
                            p.catch_open(y, t);
                        }
                        p.stretch_to(y, t);
                        pull_needs_draw = true;
                    } else if let Some(slop) = d.search_pull {
                        s.pressed = None;
                        if grid.offset() != home.scroll {
                            grid.set(home.scroll);
                        }
                        let p = pull.get_or_insert_with(|| {
                            if let Some(tile) = home.hit(&s.apps, d.start_x, d.start_y).and_then(|i| home.tile_rect(i)).filter(|_| !home.searching) {
                                home.draw(&mut c, &fonts, &s, tile);
                            }
                            begin_pull(&mut c, &mut home, &s, &fonts)
                        });
                        p.follow(dy - slop);
                        pull_needs_draw = true;
                    } else if !home.searching && dy.abs() >= dx.abs() && dy != 0. {
                        let was = home.scroll;
                        // one to one with the finger; past the foot it gives; the top is a stop
                        grid.moved(e.y as f32 / violet::faceplate::SCALE, stamp(&e));
                        home.scroll = grid.shown().max(0.0);
                        // the tile the finger came down on lets go of its press where it stood
                        // (or, slid off sideways first, the press still coming back up on its
                        // spring), then everything moves together (was: the whole of Home
                        // drawn, 53 ms); the tiles are moved as they stand on the glass
                        if home.scroll != was {
                            let redo = unpressed.or_else(|| {
                                press.take().and_then(|p| {
                                    let idx = s.apps.iter().position(|a| a.name == p.name);
                                    stage.keep(p.into_canvas());
                                    idx
                                })
                            });
                            if let Some(r) = redo.and_then(|i| { let now = home.scroll; home.scroll = was; let r = home.tile_rect(i); home.scroll = now; r }) {
                                let now = home.scroll;
                                home.scroll = was;
                                home.draw(&mut c, &fonts, &s, r);
                                home.scroll = now;
                            }
                        }
                        // reached the top and still pulling down: the same drag becomes the pull to
                        // search, from where the finger is (the owner, 3 December: "when I reach the
                        // top and keep pulling, the home screen should stretch with my finger and
                        // reveal the search bar as part of the same continuous gesture"). A drag
                        // that began scrolled, or caught the tiles coasting, was barred from the
                        // pull and stopped dead at the top.
                        if home.scroll <= 0.0 && was > 0.0 && dy > 0. && d.search_pull.is_none() && !home.editing {
                            // the finger's travel past the top, exactly as the tiles' physics has
                            // it (the slop it took out included): the pull starts there, no jump
                            let past = grid.past_start();
                            d.search_pull = Some(dy - past);
                            d.search_pull_blocked = false;
                            grid.set(0.0);
                            let was = drag_was_scroll.take().unwrap_or(was);
                            showed_frame |= scroll_tiles(&mut c, &home, &s, &fonts, &mut screen, was, false);
                            frame_due_at = None;
                            if pull.is_none() {
                                pull = Some(begin_pull(&mut c, &mut home, &s, &fonts));
                            }
                            if let Some(p) = pull.as_mut() {
                                p.follow(past);
                            }
                            pull_needs_draw = true;
                        } else {
                            // Coalesce 120 Hz TOUCH_MOVE drags to the panel's VSync grid without
                            // calling `frame::due()` twice across iterations without a present.
                            let now = Instant::now();
                            let was = drag_was_scroll.take().unwrap_or(was);
                            let deadline = *frame_due_at.get_or_insert_with(|| now + screen.vsync_due().unwrap_or_else(violet::frame::due));
                            if now >= deadline {
                                frame_due_at = None;
                                if scroll_tiles(&mut c, &home, &s, &fonts, &mut screen, was, false) {
                                    showed_frame = true;
                                } else {
                                    screen.skip_frame();
                                }
                            } else {
                                drag_was_scroll = Some(was);
                            }
                        }
                    } else {
                        grid.sample(e.y as f32 / violet::faceplate::SCALE, stamp(&e));
                    }
                    // a press the finger slid off without scrolling (sideways): it comes back up
                    if unpressed.is_some() {
                        if let Some(r) = unpressed.and_then(|i| home.tile_rect(i)).filter(|_| d.search_pull.is_none() && home.scroll == d.start_scroll && !home.searching) {
                            match slid.take().filter(|p| p.rect == r) {
                                // (from where it is, with the speed it has: no snap to full size)
                                Some(mut p) => {
                                    p.release(&home, &s);
                                    press = Some(p);
                                }
                                None => {
                                    home.draw(&mut c, &fonts, &s, r);
                                    show(&mut c, &mut screen, r, &home, &s);
                                }
                            }
                        }
                    }
                    if let Some(p) = slid {
                        stage.keep(p.into_canvas());
                    }
                }
            }
            Ok(e) if e.kind==TOUCH_UP && home.editing =>{
                grid.set(home.scroll);
                let lifted=home.lifted.take();
                let mut d=drag.take();
                let tiles=Rect::new(0,violet::faceplate::px(bento::FIELD_Y),violet::W as i32,violet::H as i32);
                if let Some((id,lx,ly))=lifted {
                    violet::haptic("commit");
                    if let Err(err)=home.layout.save(){println!("home: layout save: {err}")}
                    // it comes down where it belongs at the speed it was let go (os/shell.js:
                    // `back[0/1].to(0, { velocity })` on the move spring, `.os-land`); edit
                    // mode's frames draw it, nothing is drawn whole here
                    let velocity = d.as_mut().map_or((0.0, 0.0), |d| d.trail.release(e.x, e.y, stamp(&e)));
                    match (carry.as_mut().filter(|cr| cr.name == id), s.apps.iter().position(|a| a.name == id).and_then(|i| home.tile_rect(i))) {
                        (Some(cr), Some(cell)) => {
                            cr.follow(e.x, e.y);
                            cr.land(cell, velocity, Instant::now());
                        }
                        _ => drop_carry(&mut carry, &mut home, &mut flat, &mut stage),
                    }
                    s.pressed=None;
                    continue;
                }else if let Some(d)=d.filter(|d|!d.moved) {
                    // a tile's remove key (faceplate e5e53c9, `[data-rm]`): over its tile and the
                    // gap, so it is found before the tile under the finger; Done is over it
                    let rm = (!home.index && !bento::Home::done().contains(e.x, e.y))
                        .then(|| {
                            (0..s.apps.len()).rev().find(|&i| {
                                !edit::protected(&s.apps[i].name)
                                    && home.gone.as_deref() != Some(s.apps[i].name.as_str())
                                    && home.tile_rect(i).map(remove::reach).is_some_and(|r| r.contains(e.x, e.y) && r.contains(d.start_x, d.start_y))
                            })
                        })
                        .flatten();
                    if let Some(i) = rm {
                        let id = s.apps[i].name.clone();
                        let title = edit::renamed(&s.apps[i].name).unwrap_or_else(|| ui::display_label(&s.apps[i]).to_string());
                        if swallow.is_some() {
                            bin_before_pick(&mut home,&mut s,&installed,visit,&mut swallow,&mut gliding,&mut flat,&mut was_flat,&mut stage,&fonts,tiles,None,Instant::now());
                        }
                        let deletable = app_remove::can_delete(&id,&violet::sys("installed"),&std::fs::read_to_string("/apps/.manifests").unwrap_or_default());
                        let mut under = stage.screen();
                        under.copy_rows(&c,0,c.h as i32);
                        let dialog = app_remove::Remove::open(id,title,deletable,under);
                        dialog.draw(&mut c,&home.fonts);
                        screen.show(&c,c.bounds());
                        removing = Some(dialog);
                        s.pressed = None;
                        continue;
                    }
                    if bento::Home::done().contains(e.x,e.y)||d.tile.is_none(){home.editing=false;violet::haptic("tick");}
                }
                // edit mode ended: its still picture as it stands, a glide under way ended at once
                // (its tiles in their places) and the tiles drawn apart put in theirs
                let mut left = None;
                if !home.editing {
                    left = match gliding.take() {
                        Some(g) => {
                            drop_still(&mut flat, &mut stage);
                            g.finish(&mut stage, &home, &s, tiles)
                        }
                        None => flat.take(),
                    };
                    for cr in carry.take().into_iter().chain(settling.drain(..)) {
                        fold_carry(cr, &mut home, &s, &mut None, &mut left, &mut stage, tiles);
                    }
                    home.apart.clear();
                    bin_now(&mut home, &mut s, &installed, visit, &mut swallow, &mut stage);
                }
                home.arrange_for(&s.apps, &s);s.pressed=None;
                // (still in edit mode nothing has changed: its frames go on; ended, Home at rest
                // is made from the still picture, if every tile stands in it where it stands now
                // (else Home is drawn whole), and the key at the foot goes down over it)
                if !home.editing {
                    if !should_defer_layout_reload(home.editing, drag.is_some())
                        && std::mem::take(&mut deferred_layout_reload)
                    {
                        if reload_layout_into_home(&mut home, &mut s, &installed, visit, &mut art, &fonts, &mut landing, &mut stage) {
                            owe_draw = true;
                        }
                    }
                    let began = Instant::now();
                    match left {
                        Some(st) if !owe_draw && still_fits(&st, &home, &s, tiles) => {
                            leave_edit(&mut c, &mut home, &s, &fonts, &st, tiles);
                            stage.keep_screen(st.canvas);
                            // (Home under the key at the foot, as it goes down)
                            let r = bento::Home::foot_sweep();
                            let mut under = foot_under.take().unwrap_or_else(|| stage.screen());
                            under.reset_clip();
                            under.copy_rows(&c, r.y0, r.y1);
                            foot_under = Some(under);
                            if home.foot.shown() {
                                home.draw_done(&mut c);
                            }
                            let all = c.bounds();
                            show(&mut c, &mut screen, all, &home, &s);
                            println!("home: edit mode ended in {:.1} ms", began.elapsed().as_secs_f64() * 1000.0);
                        }
                        other => {
                            if let Some(st) = other {
                                stage.keep_screen(st.canvas);
                            }
                            owe_draw = false;
                            draw(&mut c,&mut s,&home,&glance,&mut screen);
                            println!("home: edit mode ended in {:.1} ms (Home drawn whole)", began.elapsed().as_secs_f64() * 1000.0);
                        }
                    }
                }
                continue;
            }
            Ok(e) if e.kind == TOUCH_UP => 'up_arm: {
                if let Some(was) = drag_was_scroll.take() {
                    showed_frame |= scroll_tiles(&mut c, &home, &s, &fonts, &mut screen, was, false);
                    frame_due_at = None;
                }
                // (9 Dec) a press of the agent's key ends: its pulse settles back from where it is
                home.key_motion.lift(violet::frame::time());
                if let Some(d) = drag.as_ref() {
                    // let go: the tiles go on with the finger's speed (not when it pulled search)
                    let now = Instant::now();
                    if d.moved && d.search_pull.is_none() && !home.searching {
                        grid.up(violet::faceplate::scroll::stamp(e.t_us, now), now);
                    } else {
                        grid.set(home.scroll);
                    }
                }
                if let Some(mut d) = drag.take() {
                    if d.stretch {
                        // search's stretch let go: it comes back on the lists' physics with the
                        // finger's speed; search stays open
                        if let Some(p) = pull.as_mut() {
                            p.stretch_up(stamp(&e), Instant::now());
                            pull_needs_draw = true;
                        }
                        s.pressed = None;
                        break 'up_arm;
                    }
                    if let Some(p) = pull.as_mut().filter(|p| p.target.is_none()) {
                        if d.search_pull.is_some() {
                            // (the speed by the touch's own times: the pull's frames wait for the
                            // panel, so the times the events were handled lag in bunches)
                            p.release(d.trail.release(e.x, e.y, stamp(&e)).1);
                            home.searching = p.target == Some(1.);
                            if !home.searching { home.query.clear(); }
                            pull_needs_draw = true;
                            break 'up_arm;
                        }
                        pull = None;
                        s.pressed = home.hit_with(&s, d.start_x, d.start_y);
                        draw(&mut c,&mut s,&home,&glance,&mut screen);
                    }
                    if d.moved { s.pressed = None; break 'up_arm; }
                }
                let up = home.hit_with(&s, e.x, e.y);
                let pressed = s.pressed.take();
                // a pressed tile let go comes back up on the press spring, from where it is,
                // in its own tones at once (press.rs)
                let pressed_name = pressed.and_then(|i| s.apps.get(i)).map(|a| a.name.clone());
                let mut released = false;
                if let Some(p) = press.as_mut().filter(|p| p.down && pressed_name.as_deref() == Some(p.name.as_str())) {
                    p.release(&home, &s);
                    released = true;
                }
                if pressed != up && !released {
                    if let Some(rect) = pressed.and_then(|i| home.tile_rect(i)) {
                        home.draw(&mut c, &fonts, &s, rect);
                        show(&mut c, &mut screen, rect, &home, &s);
                    }
                }
                if home.searching && pressed.is_none() && up.is_none() {
                    close_search(&mut pull, &mut c, &mut home, &s, &fonts);
                    pull_needs_draw = true;
                    break 'up_arm;
                }
                if let Some(i) = pressed.filter(|&i| up == Some(i)) {
                    if i == bento::CLEAR {
                        home.query.clear();
                        home.searching = true;
                        draw(&mut c, &mut s, &home, &glance, &mut screen);
                        break 'up_arm;
                    }
                    if i == bento::SEARCH {
                        if !home.searching {
                            let p = pull.get_or_insert_with(|| begin_pull(&mut c, &mut home, &s, &fonts));
                            p.settle(true,0.);
                            home.searching = true;
                            pull_needs_draw = true;
                            break 'up_arm;
                        }
                        home.searching = true;
                        draw(&mut c, &mut s, &home, &glance, &mut screen);
                        break 'up_arm;
                    }
                    if let Some(r) = home.tile_rect(i).filter(|_| !home.searching && !released) {
                        home.draw(&mut c, &fonts, &s, r);
                        show(&mut c, &mut screen, r, &home, &s);
                    }
                    if i == bento::ASK {
                        if open_agent_draft_from(&home.query, Some(home.ask_key(&s.apps))).is_err(){ s.launch_error=Some("Couldn’t open Agent".into()); }
                        break 'up_arm;
                    }
                    if i == ui::SETUP {
                        violet::haptic("tick");
                        let path = match s.setup {
                            ui::Setup::Wifi => {
                                let _ = violet::sys("set ui.settings wifi");
                                "/apps/settings"
                            }
                            _ => {
                                // (9 Dec, os/pairsheet.js) in Studio the agent pairs in a card over
                                // Home: Home leaves the picture it shows (its key at rest) for the
                                // agent to draw the card over (violet::faceplate::under)
                                if violet::faceplate::studio::on() {
                                    s.pressed = None;
                                    draw(&mut c, &mut s, &home, &glance, &mut screen);
                                    if violet::faceplate::under::leave(&c) {
                                        let _ = violet::sys(&format!("set {} {}", violet::faceplate::under::HINT, violet::faceplate::under::SHEET));
                                    }
                                }
                                "/apps/agent"
                            }
                        };
                        println!("home: setup {:?} -> {path}", s.setup);
                        let answer = violet::sys(&format!("open {path}"));
                        if answer != "ok" {
                            let reason = answer.strip_prefix("error ").unwrap_or(&answer).trim();
                            s.launch_error = Some(format!("Couldn’t open app · {reason}"));
                            draw(&mut c, &mut s, &home, &glance, &mut screen);
                        }
                        break 'up_arm;
                    }
                    if i == ui::LOCK {
                        println!("home: lock -> {}", violet::sys("lock").trim());
                        break 'up_arm;
                    }
                    // Compact Studio update card: two-tap in-place flow right on Home
                    // (Tap 1 on Available -> downloads & verifies in place on Home;
                    //  Tap 2 on Ready -> warm-reboots cleanly into the staged A/B slot)
                    if i == ui::UPDATE {
                        violet::haptic("tick");
                        match s.update {
                            Some(update_card::Banner::Ready(_)) => {
                                println!("home: update ready -> power reboot");
                                if violet::sys("power reboot") != "ok" && violet::sys("power off") != "ok" {
                                    let _ = violet::sys("set ui.settings updates");
                                    let _ = violet::sys("open /apps/settings");
                                }
                            }
                            Some(update_card::Banner::Available(_) | update_card::Banner::Failed(_)) if s.mac_offer.as_ref().is_some_and(|o| o.holds_the_slot()) => {
                                // both would write the same boot slot; the card says what it waits for
                                println!("home: update waits for the Mac's system");
                                s.pressed = None;
                                draw(&mut c, &mut s, &home, &glance, &mut screen);
                            }
                            Some(update_card::Banner::Available(v)) | Some(update_card::Banner::Failed(v)) => {
                                // (asked now: the feed is fetched first, and that takes its time)
                                if !hand::here(hand::Card::Update) {
                                    s.pressed = None;
                                    draw(&mut c, &mut s, &home, &glance, &mut screen);
                                    break 'up_arm;
                                }
                                println!("home: update available -> starting in-place OTA v{v}");
                                update_card::start_in_place_update(v);
                                if take_update(&mut home, &mut s, Some(update_card::Banner::Starting(v))) {
                                    drop_still(&mut flat, &mut stage);
                                    drop_landing(&mut landing, &mut stage);
                                    land::publish(&home, &s);
                                }
                                s.pressed = None;
                                draw(&mut c, &mut s, &home, &glance, &mut screen);
                            }
                            _ => {
                                // Downloading or verifying in place: stay right on Home.
                            }
                        }
                        break 'up_arm;
                    }
                    // Personal "From your Mac" staged offer card (`mac_offer.rs`)
                    if i == ui::MAC_OFFER_DISMISS && s.mac_offer.as_ref().is_some_and(|o| o.keeps()) {
                        violet::haptic("commit");
                        if hand::here(hand::Card::Mac) {
                            ask_display(mac_offer::Act::Keep, s.mac_offer.as_ref());
                        }
                        s.pressed = None;
                        draw(&mut c, &mut s, &home, &glance, &mut screen);
                        break 'up_arm;
                    }
                    // (a card without its × is all card)
                    if i == ui::MAC_OFFER_DISMISS && s.mac_offer.as_ref().is_none_or(|o| o.dismissible()) {
                        violet::haptic("tick");
                        println!("home: mac_offer dismissed");
                        if let Some(o) = &s.mac_offer {
                            dismissed_offer = Some((o.offer_id.clone(), o.title.clone(), Instant::now()));
                        }
                        send_agent_cmd(&mut cmd_seq, "offer_dismiss");
                        if take_mac_offer(&mut home, &mut s, None) {
                            drop_still(&mut flat, &mut stage);
                            drop_landing(&mut landing, &mut stage);
                            land::publish(&home, &s);
                        }
                        s.pressed = None;
                        draw(&mut c, &mut s, &home, &glance, &mut screen);
                        break 'up_arm;
                    }
                    if matches!(i, ui::MAC_OFFER | ui::MAC_OFFER_DISMISS) {
                        violet::haptic("tick");
                        if let Some(offer) = s.mac_offer.clone() {
                            match offer.tap() {
                                mac_offer::Tap::Accept => {
                                    println!("home: mac_offer {:?} accepted inline -> offer_accept", offer.kind);
                                    if !hand::wanted(hand::Card::Mac, &send_agent_cmd(&mut cmd_seq, "offer_accept"))
                                        && take_mac_offer(&mut home, &mut s, Some(offer.accept(false)))
                                    {
                                        drop_still(&mut flat, &mut stage);
                                        drop_landing(&mut landing, &mut stage);
                                        land::publish(&home, &s);
                                    }
                                }
                                mac_offer::Tap::Sheet => {
                                    let can_back = offer.state == mac_offer::OfferState::Unreachable && violet::previous::can_back();
                                    s.offer_sheet = Some(mac_offer::ConfirmSheet::new(offer, can_back));
                                }
                                mac_offer::Tap::Restart => {
                                    println!("home: the Mac's system is ready -> power reboot");
                                    restart();
                                }
                                mac_offer::Tap::Nothing => {}
                            }
                            s.pressed = None;
                            draw(&mut c, &mut s, &home, &glance, &mut screen);
                        }
                        break 'up_arm;
                    }
                    // (9 Dec) the build on Home opens the agent (os/shell.js: haptic tick, os.agent.open)
                    if i == ui::BUILD {
                        violet::haptic("tick");
                        println!("home: build -> agent");
                        if violet::sys("open /apps/agent") != "ok" {
                            s.launch_error = Some("Couldn’t open Agent".into());
                        }
                        break 'up_arm;
                    }
                    // (9 Dec) the agent's key at Home's foot opens the agent (os/agentkey.js: haptic
                    // commit) out of the key itself: the runtime grows the agent's app from the
                    // key's box as an app grows out of its tile (os/agentkey.js handOver, the
                    // island launching its app)
                    if i == ui::AGENT_KEY {
                        violet::haptic("commit");
                        println!("home: agent key -> agent");
                        let command = home.key_layout(&s).map_or_else(|| "open /apps/agent".to_string(), |l| {
                            let r = key::grown(&l, &home.key_motion, violet::frame::time());
                            format!("open /apps/agent {} {} {} {}", r.x0, r.y0, r.width(), r.height())
                        });
                        if violet::sys(&command) != "ok" {
                            s.launch_error = Some("Couldn’t open Agent".into());
                        }
                        break 'up_arm;
                    }
                    // the bar's microphone talks at once (unpaired, the agent's page asks to pair)
                    if i == ui::AGENT_MIC {
                        violet::haptic("commit");
                        match s.agent.phase {
                            ui::AgentPhase::Idle if !s.agent.paired && !s.shield.linked => {
                                let _ = violet::sys("open /apps/agent");
                            }
                            ui::AgentPhase::Idle | ui::AgentPhase::Muted => {
                                send_agent_cmd(&mut cmd_seq, "talk");
                                s.agent.phase = ui::AgentPhase::Connecting;
                            }
                            ui::AgentPhase::Speaking => {
                                send_agent_cmd(&mut cmd_seq, "barge");
                                s.agent.phase = ui::AgentPhase::Listening;
                            }
                            ui::AgentPhase::Listening | ui::AgentPhase::Connecting => {
                                send_agent_cmd(&mut cmd_seq, "end");
                                s.agent.phase = ui::AgentPhase::Idle;
                            }
                        }
                        let r = key::area();
                        home.draw(&mut c, &fonts, &s, r);
                        show(&mut c, &mut screen, r, &home, &s);
                        break 'up_arm;
                    }
                    if i == ui::MIC {
                        match s.agent.phase {
                            ui::AgentPhase::Idle => {
                                if !s.agent.paired && !s.shield.linked {
                                    let _ = violet::sys("open /apps/agent");
                                } else {
                                    send_agent_cmd(&mut cmd_seq, "talk");
                                    s.agent.phase = ui::AgentPhase::Connecting;
                                    let r = bento::mic();
                                    home.draw(&mut c, &fonts, &s, r);
                                    show(&mut c, &mut screen, r, &home, &s);
                                }
                            }
                            ui::AgentPhase::Listening => {
                                send_agent_cmd(&mut cmd_seq, "mute");
                                s.agent.phase = ui::AgentPhase::Muted;
                                let r = bento::mic();
                                home.draw(&mut c, &fonts, &s, r);
                                show(&mut c, &mut screen, r, &home, &s);
                            }
                            ui::AgentPhase::Muted => {
                                send_agent_cmd(&mut cmd_seq, "talk");
                                s.agent.phase = ui::AgentPhase::Listening;
                                let r = bento::mic();
                                home.draw(&mut c, &fonts, &s, r);
                                show(&mut c, &mut screen, r, &home, &s);
                            }
                            ui::AgentPhase::Speaking => {
                                send_agent_cmd(&mut cmd_seq, "barge");
                                s.agent.phase = ui::AgentPhase::Listening;
                                let r = bento::mic();
                                home.draw(&mut c, &fonts, &s, r);
                                show(&mut c, &mut screen, r, &home, &s);
                            }
                            ui::AgentPhase::Connecting => {
                                send_agent_cmd(&mut cmd_seq, "end");
                                s.agent.phase = ui::AgentPhase::Idle;
                                let r = bento::mic();
                                home.draw(&mut c, &fonts, &s, r);
                                show(&mut c, &mut screen, r, &home, &s);
                            }
                        }
                        break 'up_arm;
                    }
                    if i == ui::MIC_END {
                        send_agent_cmd(&mut cmd_seq, "end");
                        s.agent.phase = ui::AgentPhase::Idle;
                        s.agent.line.clear();
                        let r = bento::mic();
                        home.draw(&mut c, &fonts, &s, r);
                        show(&mut c, &mut screen, r, &home, &s);
                        break 'up_arm;
                    }
                    if i == ui::MIC_OPEN {
                        let _ = violet::sys("open /apps/agent");
                        break 'up_arm;
                    }
                    let (name, path) = match s.apps.get(i) {
                        Some(a) => (a.name.clone(), a.path()),
                        None => ("settings".to_string(), "/apps/settings".to_string()),
                    };
                    // (os/shell.js open(); the Community tile too, which opens its page in the Store)
                    violet::haptic("press");
                    if s.apps.get(i).is_some_and(edit::open_suggestion) { break 'up_arm; }
                    if home.searching {
                        close_search(&mut pull, &mut c, &mut home, &s, &fonts);
                        pull_needs_draw = true;
                        pending_open = Some((name, path, i, Instant::now() + Duration::from_millis(240)));
                        break 'up_arm;
                    }
                    println!("home: opening {}", name);
                    home.layout.used(&name);
                    let origin = home.tile_rect(i).filter(|_| !home.searching);
                    let command = origin.map_or_else(|| format!("open {path}"), |r|
                        format!("open {path} {} {} {} {}", r.x0, r.y0, r.width(), r.height()));
                    let answer = violet::sys(&command);
                    if answer != "ok" {
                        println!("home: open {} -> {}", path, answer);
                        let reason = answer.strip_prefix("error ").unwrap_or(&answer).trim();
                        s.launch_error = Some(format!("Couldn’t open app · {reason}"));
                        draw(&mut c, &mut s, &home, &glance, &mut screen);
                    } else {
                        home.layout.opened(&name);
                    }
                }
            }
            Ok(e) if home.searching && violet::keyboard::from_event(&e).is_some() => {
                let key = violet::keyboard::from_event(&e).unwrap();
                pull_needs_draw |= typed(&mut home, &s, vec![key], &mut c, &fonts, &mut screen, pull.as_mut());
            }
            Ok(_) | Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(_) => return,
        }
        if !should_defer_layout_reload(home.editing, drag.is_some())
            && std::mem::take(&mut deferred_layout_reload)
        {
            if reload_layout_into_home(&mut home, &mut s, &installed, visit, &mut art, &fonts, &mut landing, &mut stage) {
                if !home.searching
                    && s.sheet.is_none()
                    && hold.is_none()
                    && renaming.is_none()

                    && whats_new_screen.is_none()
                    && !grid.moving()
                    && pull.is_none()
                {
                    owe_draw = false;
                    draw_settled(&mut c, &mut s, &home, &glance, &mut screen, &mut stage);
                    showed_frame = true;
                } else {
                    owe_draw = true;
                }
            }
        }
        if pending_open.as_ref().is_some_and(|o| Instant::now() >= o.3) {
            let (name, path, i, _) = pending_open.take().unwrap();
            println!("home: opening {} (from search)", name);
            home.layout.used(&name);
            let command = home.tile_rect(i).map_or_else(|| format!("open {path}"), |r|
                format!("open {path} {} {} {} {}", r.x0, r.y0, r.width(), r.height()));
            let answer = violet::sys(&command);
            if answer != "ok" {
                println!("home: open {} -> {}", path, answer);
                let reason = answer.strip_prefix("error ").unwrap_or(&answer).trim();
                s.launch_error = Some(format!("Couldn’t open app · {reason}"));
            } else {
                home.layout.opened(&name);
            }
        }
        let had_deadline = frame_due_at.is_some();
        let frame_due = focused && frame_due_at.is_none_or(|d| timed_out || Instant::now() >= d);
        if focused {
            if let Some(p) = pull.as_mut() {
                // Keep motion_ms current while pulling so post-dismiss doesn't trigger a
                // simultaneous burst of stale film frames across all tiles.
                home.motion_ms = boot_at.elapsed().as_secs_f64() * 1000.0;
                // (`go` and the keyboard go on closing while a finger holds Home again)
                let settling = p.gliding();
                if frame_due && ((settling && !p.held()) || pull_needs_draw) {
                    pull_needs_draw = false;
                    frame_due_at = None;
                    let now = violet::frame::time();
                    let done = settling && p.step_at(now);
                    // (the frame at rest is drawn too: the last step's frame may stand a pixel
                    // short of it, and nothing draws Home again while search is open)
                    if !p.held() {
                        screen.begin_frame();
                    }
                    let drawing = Instant::now();
                    let r = p.draw(&mut c, &mut home, &s, &fonts);
                    let drawn = drawing.elapsed().as_secs_f32() * 1000.0;
                    PULLING.store(true, std::sync::atomic::Ordering::Relaxed);
                    show(&mut c, &mut screen, r, &home, &s);
                    showed_frame = true;
                    let ms = drawing.elapsed().as_secs_f32() * 1000.0;
                    pull_meter.0 += 1;
                    if pull_meter.0 == 1 {
                        pull_meter.1 = ms;
                    }
                    pull_meter.2 = pull_meter.2.max(ms);
                    pull_meter.3 = pull_meter.3.max(drawn);
                    pull_meter.4 = pull_meter.4.max(ms - drawn);
                    if done {
                        pull = None;
                        PULLING.store(false, std::sync::atomic::Ordering::Relaxed);
                        if owe_draw {
                            owe_draw = false;
                            if home.searching {
                                let all = c.bounds();
                                home.draw(&mut c, &fonts, &s, all);
                                show(&mut c, &mut screen, all, &home, &s);
                            } else {
                                draw(&mut c, &mut s, &home, &glance, &mut screen);
                            }
                        }
                        // its last frame is already Home at rest (or search without caret):
                        // no redundant post-close full redraw; in search, add the caret alone
                        if home.searching {
                            let r = home.draw_caret(&mut c);
                            show(&mut c, &mut screen, r, &home, &s);
                        }
                        // (drawn: composing the frames; shown: presenting them, the Open Runtime's
                        // copy into the back surface and the wait for the panel)
                        println!("home: pull {} frames, first {:.1} ms, longest {:.1} ms (drawn {:.1}, shown {:.1})", pull_meter.0, pull_meter.1, pull_meter.2, pull_meter.3, pull_meter.4);
                        pull_meter = (0, 0.0, 0.0, 0.0, 0.0);
                    }
                } else if frame_due && had_deadline && !showed_frame {
                    frame_due_at = None;
                    screen.skip_frame();
                }
                continue;
            }
        }
        pull_needs_draw = false;
        let frame_now = if frame_due { violet::frame::time() } else { Instant::now() };
        if frame_due {
            frame_due_at = None;
            if let Some(was) = drag_was_scroll.take() {
                showed_frame |= scroll_tiles(&mut c, &home, &s, &fonts, &mut screen, was, false);
            }
        }
        if frame_due && grid.moving() && drag.is_none() {
            let was = home.scroll;
            grid.step(frame_now);
            home.scroll = grid.shown().max(0.0);
            showed_frame |= scroll_tiles(&mut c, &home, &s, &fonts, &mut screen, was, false);
            // the coast after the finger has gone, for the log: frames and how even
            let now = Instant::now();
            if coast.0 == 0 {
                coast.1 = now;
            } else {
                coast.3 = coast.3.max(now.duration_since(coast.2));
            }
            coast = (coast.0 + 1, coast.1, now, coast.3);
            if !grid.moving() {
                let (n, first, last, max) = coast;
                println!("home: coast {} frames, a frame every {:.1} ms, max {:.1} ms", n, last.duration_since(first).as_secs_f64() * 1000.0 / (n.max(2) - 1) as f64, max.as_secs_f64() * 1000.0);
                coast = (0, now, now, Duration::ZERO);
            }
        }
        while let Ok(result) = glances.try_recv() {
            match result {
                Ok(g) => {
                    println!("home: time for {}", g.city);
                    online = true;
                    glance = Some(g);
                }
                Err(e) => {
                    println!("home: time: {e}");
                    online = false;
                }
            }
            // Home only draws its own clock status on macOS; skip full redraw on handset.
            if cfg!(target_os = "macos") {
                if focused && (hold.is_some() || renaming.is_some()) {
                    owe_draw = true;
                } else if focused {
                    draw(&mut c, &mut s, &home, &glance, &mut screen);
                }
            }
        }
        if !focused {
            continue;
        }
        // (9 Dec) the agent's key held (interactions.agentKey.motion.hold): it talks at once, as
        // the bar's microphone does (unpaired, the agent's page asks to pair); let go, it opens
        // nothing more
        if s.pressed == Some(ui::AGENT_KEY) && home.key_motion.held(violet::frame::time()).is_some_and(|h| h >= key::HOLD) && drag.as_ref().is_none_or(|d| !d.moved) {
            s.pressed = None;
            violet::haptic("commit");
            println!("home: agent key held -> talk");
            match s.agent.phase {
                ui::AgentPhase::Idle if !s.agent.paired && !s.shield.linked => {
                    let _ = violet::sys("open /apps/agent");
                }
                ui::AgentPhase::Idle | ui::AgentPhase::Muted => {
                    send_agent_cmd(&mut cmd_seq, "talk");
                    s.agent.phase = ui::AgentPhase::Connecting;
                }
                _ => {}
            }
            home.key_motion.lift(violet::frame::time());
        }
        // Poll handset services on the worker, away from finger tracking.
        let long = !home.editing && !home.searching && hold.is_none() && renaming.is_none() && drag.as_ref().is_some_and(|d| !d.moved && d.tile.is_some() && d.began.elapsed()>=Duration::from_millis(violet::faceplate::tokens::gesture::LONG_PRESS as u64));
        // (9 Dec) in Studio a long hold on a tile opens the black menu by it (hold.rs); its Edit
        // Home is edit mode
        if long && violet::faceplate::studio::on() && !home.index && s.sheet.is_none() {
            let i = drag.as_ref().and_then(|d| d.tile).filter(|&i| i < s.apps.len());
            if let Some(i) = i {
                println!("home: hold menu");
                violet::haptic("commit");
                let now = Instant::now();
                let at = press.take().map(|p| {
                    let keep = p.name == s.apps[i].name;
                    let sz = p.size();
                    stage.keep(p.into_canvas());
                    keep.then_some(sz)
                }).flatten();
                if let Some(l) = landing.take() {
                    let r = l.rect;
                    stage.keep(l.into_canvas());
                    home.draw(&mut c, &fonts, &s, r);
                }
                unblur(&mut c);
                s.pressed = None;
                hold = hold::Menu::open(&home, &s, &c, i, at.unwrap_or((1.0, 0.0)), now);
                // (the finger that held is the menu's from here on)
                drag = None;
            }
        } else if long || (edit_now && !home.editing && s.sheet.is_none()) {
            edit_now = false;
            println!("home: editing");violet::haptic("commit");
            // what was pressed (or taking its landing) is drawn at rest, then edit mode's marks
            // are laid over Home as it stands on the screen: that is its still picture (Home
            // was drawn whole for the screen and again for the still picture, each about 50 ms
            // on the phone); the tiles stand still for this frame and tremble from the next, as
            // they did
            let mut redo: Vec<Rect> = s.pressed.take().and_then(|i| home.tile_rect(i)).into_iter().collect();
            if let Some(p) = press.take() {
                redo.push(p.rect);
                stage.keep(p.into_canvas());
            }
            if let Some(l) = landing.take() {
                println!("{}", l.report());
                redo.push(l.rect);
                stage.keep(l.into_canvas());
            }
            let tiles = Rect::new(0, violet::faceplate::px(bento::FIELD_Y), violet::W as i32, violet::H as i32);
            if s.sheet.is_none() {
                let began = Instant::now();
                drop_still(&mut flat, &mut stage);
                drop_still(&mut was_flat, &mut stage);
                flat = Some(enter_edit(&mut c, &mut home, &s, &fonts, &mut stage, &redo, tiles));
                home.draw_done(&mut c);
                let all = c.bounds();
                show(&mut c, &mut screen, all, &home, &s);
                tremble = Instant::now();
                println!("home: edit mode began in {:.1} ms", began.elapsed().as_secs_f64() * 1000.0);
            } else {
                home.editing = true;
                draw(&mut c,&mut s,&home,&glance,&mut screen);
            }
        }
        if !home.editing {
            drop_still(&mut flat, &mut stage);
            drop_still(&mut was_flat, &mut stage);
            carry = None;
            settling.clear();
            home.apart.clear();
        }
        if !home.editing {
            home.phases.clear();
            gliding = None;
            if swallow.is_some() || home.gone.is_some() {
                bin_now(&mut home, &mut s, &installed, visit, &mut swallow, &mut stage);
            }
        }
        if !home.editing && tremble_meter.0 > 0 {
            let (n, drew, first, last) = tremble_meter;
            println!("home: tremble {} frames, drawn avg {:.1} ms, a frame every {:.1} ms", n, drew.as_secs_f64() * 1000.0 / n as f64, last.duration_since(first).as_secs_f64() * 1000.0 / (n.max(2) - 1) as f64);
            tremble_meter = (0, Duration::ZERO, Instant::now(), Instant::now());
        }
        // Edit mode, every frame of the panel: the still picture turned tile by tile (or the tiles
        // gliding to new places), a tile carried over them, the key at the foot. A carried tile
        // is not a reason to draw Home whole: it was, on every move of the finger (53 to 85 ms).
        // (not under the power sheet: its frames are laid over Home as it stood)
        if home.editing && s.sheet.is_none() && frame_due {
            let now = frame_now;
            let dt = now.saturating_duration_since(tremble).as_secs_f32().min(0.05);
            tremble = now;
            home.motion_ms = now.saturating_duration_since(boot_at).as_secs_f64() * 1000.;
            let tiles=Rect::new(0,violet::faceplate::px(bento::FIELD_Y),violet::W as i32,violet::H as i32);
            let mut shown = tiles;
            if home.lifted.is_none() || drag.is_none() {
                auto_scroll = None;
            }
            home.foot.step(false, now);
            // a tile held at the top or the foot: Home scrolls under it, at a speed that comes
            // and goes on a spring, a little every frame (not twelve a move of the finger)
            if let (Some(cr), Some(d)) = (carry.as_mut().filter(|_| home.lifted.is_some()), drag.as_mut()) {
                let depth = carry::scroll_depth(d.at.1);
                let by = cr.scroll_by(depth, dt, now);
                if by != 0.0 {
                    let was = home.scroll;
                    // (the exact way is kept, and Home drawn at its whole device pixel: a few
                    // hundredths of a point a frame, as the speed comes in, add up instead of
                    // being rounded away, and every strip drawn is Home drawn whole)
                    let max = home.max_scroll();
                    let exact = (auto_scroll.unwrap_or(was) + by).clamp(0.0, max);
                    auto_scroll = Some(exact);
                    home.scroll = bento::snap_within(exact, max);
                    if (by < 0.0 && exact <= 0.0) || (by > 0.0 && exact >= max) {
                        cr.stop_scrolling();
                    }
                    let shift = violet::faceplate::px(home.scroll) - violet::faceplate::px(was);
                    if shift != 0 {
                        grid.set(home.scroll);
                        if let Some(st) = flat.as_mut() {
                            shift_still(st, shift, &mut home, &s, &fonts, tiles);
                        }
                        if let Some(g) = gliding.as_mut() {
                            g.shift(-shift, &home, &s, &fonts, &mut stage, tiles, now);
                        }
                        // the rows above the tiles, under the status band, scroll too
                        let band = Rect::new(0, 0, violet::W as i32, tiles.y0);
                        home.still = true;
                        home.draw(&mut c, &fonts, &s, band);
                        home.still = false;
                        shown = shown.union(band);
                        let grab = cr.grab;
                        exchange(&mut home, &mut s, d, grab, &fonts, &mut stage, &mut gliding, &mut flat, &mut was_flat, Instant::now());
                    }
                }
            }
            // a tile taken off with its remove key: once it has shrunk away the others close up,
            // on the curve of edit mode (os/shell.js: `.finished.then(() => glide(...))`)
            if let Some(t) = home.foot.since_drop(now) {
                use violet::faceplate::interactions::{edit_foot, edit_remove};
                let close = edit_remove::SECONDS;
                if let Some(sw) = swallow.as_mut().filter(|sw| !sw.closed && t >= close) {
                    sw.closed = true;
                    let from = gliding.as_ref().map_or_else(|| home.rects(&s.apps), |g| g.rects(&home, &s, now));
                    // (a finger already down on a tile keeps that tile, by name, as the indices shift)
                    let held = drag.as_ref().and_then(|d| d.tile).and_then(|i| s.apps.get(i)).map(|a| a.name.clone());
                    home.layout.take_off(&sw.id);
                    if let Err(err) = home.layout.save() { println!("home: layout save: {err}") }
                    s.apps = home.layout.visible(&installed, visit);
                    if let Some(d) = drag.as_mut() {
                        d.tile = held.and_then(|n| s.apps.iter().position(|a| a.name == n));
                    }
                    home.gone = None;
                    home.arrange_for(&s.apps, &s);
                    let still = flat.take().or_else(|| was_flat.take());
                    gliding = Some(glide::Glide::start(&home, &s, &fonts, &mut stage, tiles, from, None, still, gliding.take(), Instant::now()));
                }
                if t >= edit_foot::bin::STAYS {
                    home.foot.rest(now);
                    if let Some(sw) = swallow.take() {
                        stage.keep(sw.sprite);
                    }
                }
            }
            // the tiles on their way down: once one is in its place it is part of the picture
            let cell_of = |home: &bento::Home, name: &str| s.apps.iter().position(|a| a.name == name).and_then(|i| home.tile_rect(i));
            let mut k = 0;
            while k < settling.len() {
                match cell_of(&home, &settling[k].name) {
                    Some(_) if settling[k].landing() && !settling[k].step(now) => k += 1,
                    Some(_) => {
                        let cr = settling.remove(k);
                        fold_carry(cr, &mut home, &s, &mut gliding, &mut flat, &mut stage, tiles);
                    }
                    None => {
                        let cr = settling.remove(k);
                        home.apart.retain(|n| *n != cr.name);
                        drop_still(&mut flat, &mut stage);
                    }
                }
            }
            let mut carried = None;
            if let Some(name) = carry.as_ref().map(|cr| cr.name.clone()) {
                match cell_of(&home, &name) {
                    Some(cell) => {
                        if carry.as_mut().is_some_and(|cr| cr.step(now)) {
                            if let Some(cr) = carry.take() {
                                fold_carry(cr, &mut home, &s, &mut gliding, &mut flat, &mut stage, tiles);
                            }
                        } else {
                            carried = Some(cell);
                        }
                    }
                    None => drop_carry(&mut carry, &mut home, &mut flat, &mut stage),
                }
            }
            let phases = home.phases_of(&s.apps);
            let drawing = Instant::now();
            if let Some(g) = gliding.as_mut() {
                if let Some(still) = g.frame(&mut c, &mut stage, &home, &s, tiles, &phases, home.motion_ms, now) {
                    println!("home: glide {} frames, drawn avg {:.1} ms, longest {:.1} ms", g.frames, g.drawing.as_secs_f64() * 1000.0 / g.frames.max(1) as f64, g.longest.as_secs_f64() * 1000.0);
                    flat = Some(still);
                    gliding = None;
                }
            } else {
                // the reference's tremble: Home drawn once still, every tile turned on its middle
                // each frame (tremble.rs)
                if flat.is_none() {
                    let mut still = was_flat.take().map(|f| f.canvas).filter(|c| c.w == violet::W && c.h == violet::H).unwrap_or_else(|| stage.screen());
                    home.still = true;
                    home.draw(&mut still,&fonts,&s,tiles);
                    home.still = false;
                    flat = Some(glide::Still { canvas: still, rects: home.rects(&s.apps) });
                }
                if let Some(still) = flat.as_ref() {
                    let mut rects = vec![Rect::new(0, 0, 0, 0); phases.iter().map(|p| p + 1).max().unwrap_or(0)];
                    for (i, app) in s.apps.iter().enumerate() {
                        if home.gone.as_deref() == Some(app.name.as_str()) || home.is_apart(&app.name) { continue; }
                        if let (Some(r), Some(&p)) = (home.tile_rect(i), phases.get(i)) { rects[p] = r; }
                    }
                    tremble::compose(&mut c, &still.canvas, &rects, tiles, home.motion_ms, violet::faceplate::g().chassis);
                }
            }
            // edit mode's remove keys, over the tiles and the gaps, each turned with its tile (none
            // while a tile is carried: os.css `.os-carrying .os-edit`). The first row's reach
            // over the tiles' top: that strip is ground while Home is at its top
            if home.lifted.is_none() && !home.index {
                let over = violet::faceplate::px(violet::faceplate::interactions::edit_remove::OUT);
                let clip = if home.scroll <= 0.0 && tiles.y0 > over {
                    let strip = Rect::new(0, tiles.y0 - over, violet::W as i32, tiles.y0);
                    c.reset_clip();
                    c.fill(strip, violet::faceplate::g().chassis);
                    shown = shown.union(strip);
                    Rect::new(0, strip.y0, violet::W as i32, tiles.y1)
                } else {
                    tiles
                };
                let moving = gliding.as_ref().map(|g| g.rects(&home, &s, now));
                let at = |i: usize| match &moving {
                    Some(m) => m.get(&s.apps[i].name).copied(),
                    None => home.tile_rect(i),
                };
                let turn = |i: usize| phases.get(i).map_or(0.0, |&p| tremble::angle(p, home.motion_ms));
                let skip = |i: usize| {
                    let n = s.apps[i].name.as_str();
                    edit::protected(n) || home.gone.as_deref() == Some(n) || home.is_apart(n)
                };
                remove::draw_all(&mut c, s.apps.len().min(home.cells.len()), at, turn, skip, clip);
            }
            if let (Some(sw), Some(t)) = (swallow.as_ref(), home.foot.since_drop(now)) {
                sw.draw(&mut c, t, tiles);
            }
            // the carried tile over the others (os.css: `.os-lift` z-index 3, the key 4)
            for cr in settling.iter_mut() {
                if let Some(cell) = cell_of(&home, &cr.name) {
                    cr.draw(&mut c, cell, tiles, violet::faceplate::g().chassis, now);
                }
            }
            if let (Some(cr), Some(cell)) = (carry.as_mut(), carried) {
                cr.draw(&mut c, cell, tiles, violet::faceplate::g().chassis, now);
            }
            home.draw_done(&mut c);
            show(&mut c, &mut screen, shown, &home, &s);
            showed_frame = true;
            if tremble_meter.0 == 0 {
                tremble_meter.2 = drawing;
            }
            tremble_meter = (tremble_meter.0 + 1, tremble_meter.1 + drawing.elapsed(), tremble_meter.2, Instant::now());
        }
        // edit mode has ended: the key at the foot goes down over Home, the strip it passes
        // through drawn anew each frame (os.css `.os-done` on the snap spring)
        if !home.editing && s.sheet.is_none() && home.foot.key_moving() && frame_due {
            tremble = frame_now;
            home.foot.step(false, frame_now);
            let r = bento::Home::foot_sweep();
            // (Home under the key is drawn once, without it — `still` leaves it out —, and the
            // key laid over a copy of that each frame: the tiles there were drawn anew every
            // frame)
            let under = foot_under.get_or_insert_with(|| {
                let mut u = was_flat.take().map(|f| f.canvas).filter(|u| u.w == c.w && u.h == c.h).unwrap_or_else(|| stage.screen());
                u.set_clip(r);
                home.still = true;
                home.draw(&mut u, &fonts, &s, r);
                home.still = false;
                u.reset_clip();
                u
            });
            c.copy_rows(under, r.y0, r.y1);
            home.draw_done(&mut c);
            if !home.foot.key_moving() && (s.setup_shown() || home.key_stands(&s)) {
                // (10 Dec, on the phone) the key is down: the first run's foot or resting agent's
                // key comes back with it so Home under it never sits missing the footer.
                draw(&mut c, &mut s, &home, &glance, &mut screen);
            } else {
                show(&mut c, &mut screen, r, &home, &s);
            }
            showed_frame = true;
        }
        // (kept while the key is on the glass: at Done it is still up and not yet moving, its
        // spring set off at the top of the next pass, and Home under it was copied there)
        if home.editing || !home.foot.shown() {
            if let Some(u) = foot_under.take() {
                stage.keep_screen(u);
            }
        }
        // the power sheet coming up or going down, over Home as it stood
        if s.sheet.as_ref().is_some_and(|sh| sh.moving() || sh.animating(frame_now)) && frame_due {
            let now = frame_now;
            let all = c.bounds();
            // the hold on the red key: a tick at one and at two seconds, the end, and after
            // the full bar has stood its while the phone powers off
            let held = s.sheet.as_mut().map_or(sheet::Held::On, |sh| sh.step(now));
            match held {
                sheet::Held::Tick => violet::haptic("tick"),
                sheet::Held::Done => violet::haptic("success"),
                sheet::Held::PowerOff => {
                    println!("home: powering off");
                    let answer = violet::sys("power off");
                    println!("home: power off -> {answer}");
                    if let Some(sh) = s.sheet.as_mut() {
                        sh.close(now);
                    }
                    if answer != "ok" {
                        s.launch_error = Some("Couldn’t power off".into());
                    }
                }
                sheet::Held::On => {}
            }
            let gone = match s.sheet.as_mut() {
                Some(sh) => {
                    sh.y.advance(now);
                    sh.closing && !sh.moving()
                }
                None => false,
            };
            if gone {
                // down: Home as it was under it (with its glass again), or drawn whole if it
                // was not kept or invalidated while covered
                s.sheet = None;
                match sheet_under.take() {
                    Some(under) if !owe_draw => {
                        c.copy_rows(&under, 0, c.h as i32);
                        stage.keep_screen(under);
                        show(&mut c, &mut screen, all, &home, &s);
                    }
                    Some(under) => {
                        stage.keep_screen(under);
                        owe_draw = false;
                        draw(&mut c, &mut s, &home, &glance, &mut screen);
                    }
                    None => {
                        owe_draw = false;
                        draw(&mut c, &mut s, &home, &glance, &mut screen);
                    }
                }
            } else if let (Some(sh), Some(under)) = (s.sheet.as_ref(), sheet_under.as_ref()) {
                sheet::frame(&mut c, under, &home.fonts, sh, all, now);
                show(&mut c, &mut screen, all, &home, &s);
            } else {
                draw(&mut c, &mut s, &home, &glance, &mut screen);
            }
            showed_frame = true;
        }
        // the hold menu growing, fading, closing
        if let Some(m) = hold.as_mut().filter(|m| m.animating(frame_now) && frame_due) {
            let now = frame_now;
            if m.gone(now) {
                let m = hold.take().unwrap();
                c.copy_rows(&m.base, 0, c.h as i32);
                if owe_draw {
                    owe_draw = false;
                    draw(&mut c, &mut s, &home, &glance, &mut screen);
                } else {
                    if m.tile_shown {
                        home.draw(&mut c, &fonts, &s, m.tile);
                    }
                    let all = c.bounds();
                    show(&mut c, &mut screen, all, &home, &s);
                }
            } else {
                let r = m.frame(&mut c, now);
                show(&mut c, &mut screen, r, &home, &s);
            }
            showed_frame = true;
        }
        // the Rename sheet rising or falling, with its keyboard
        if let Some(r) = renaming.as_mut().filter(|r| r.moving() && frame_due) {
            let now = frame_now;
            r.drawn = now;
            r.y.advance(now);
            r.keyboard.advance(now);
            let all = c.bounds();
            if r.gone() {
                let r = renaming.take().unwrap();
                c.copy_rows(&r.under, 0, c.h as i32);
                stage.keep_screen(r.under);
                if owe_draw {
                    owe_draw = false;
                    draw(&mut c, &mut s, &home, &glance, &mut screen);
                } else {
                    show(&mut c, &mut screen, all, &home, &s);
                }
            } else {
                r.draw(&mut c, &home.fonts, &fonts, all);
                show(&mut c, &mut screen, all, &home, &s);
            }
            showed_frame = true;
        }
        // its keyboard's own time: delete repeats while held, the letter above the finger goes
        if let Some(r) = renaming.as_mut().filter(|r| !r.moving()) {
            let (keys, redraw) = r.keyboard.tick();
            if redraw || !keys.is_empty() {
                let (changed, _) = r.typed(keys);
                let area = if changed { rename::Rename::keyboard_area().union(rename::Rename::field_area()) } else { rename::Rename::keyboard_area() };
                r.draw(&mut c, &home.fonts, &fonts, area);
                show(&mut c, &mut screen, area, &home, &s);
            }
        }
        // a tile pressed, going down or coming back up on the press spring
        if let Some(p) = press.as_mut() {
            // (the tiles moved under it, a scroll begun after the finger slid off sideways: they
            // are drawn where they now stand, and the press is over)
            let moved = s.apps.iter().position(|a| a.name == p.name).and_then(|i| home.tile_rect(i)) != Some(p.rect);
            if home.editing || home.searching || pull.is_some() || grid.moving() || moved {
                drop_press(&mut press, &mut stage);
            } else if p.moving() && frame_due {
                let r = p.rect;
                p.frame(&mut c, frame_now);
                over_key(&mut c, &home, &s, r);
                show(&mut c, &mut screen, r, &home, &s);
                showed_frame = true;
                if p.over() {
                    // back at its size: the tile as Home draws it
                    drop_press(&mut press, &mut stage);
                    home.draw(&mut c, &fonts, &s, r);
                    show(&mut c, &mut screen, r, &home, &s);
                }
            } else if p.over() {
                drop_press(&mut press, &mut stage);
            }
        }
        if home.searching && pull.is_none() {
            // the keyboard's own time: delete repeats while held, the letter above the finger goes
            let (keys, redraw) = home.keyboard.tick();
            if redraw || !keys.is_empty() {
                typed(&mut home, &s, keys, &mut c, &fonts, &mut screen, None);
            }
        }
        // a landing told ahead, made ready now (as the event would have)
        if let Some(t) = told.filter(|t| Instant::now() >= t.due()) {
            told = None;
            if focused && !home.editing && !home.searching && s.sheet.is_none() && drag.is_none() && pull.is_none() {
                // (a tile still taking an earlier landing is whole first: it stayed smaller and softened;
                // drawn apart, as a window may be closing over Home, land.rs `draw_apart`)
                if let Some(l) = landing.take() {
                    let r = l.rect;
                    stage.keep(l.into_canvas());
                    let mut apart = stage.screen();
                    land::draw_apart(&mut c, &mut apart, r, |cv, r| home.draw(cv, &fonts, &s, r));
                    stage.keep_screen(apart);
                    show(&mut c, &mut screen, r, &home, &s);
                }
                landing = land::Landing::start_at_in(&home, &s, t.x, t.y, t.code, t.began, &mut stage);
                if let Some(l) = landing.as_mut() {
                    let r = l.rect;
                    l.frame(&mut c, violet::frame::time());
                    over_key(&mut c, &home, &s, r);
                    show(&mut c, &mut screen, r, &home, &s);
                    showed_frame = true;
                }
            }
        }
        // the tile an application landed in, a frame each frame of the panel; whole again at the end
        if let Some(l) = landing.as_mut() {
            if home.editing || home.searching || pull.is_some() || grid.moving() || l.over(frame_now) {
                let r = l.rect;
                println!("{}", l.report());
                drop_landing(&mut landing, &mut stage);
                home.draw(&mut c, &fonts, &s, r);
                show(&mut c, &mut screen, r, &home, &s);
                showed_frame = true;
            } else if frame_due {
                let r = l.rect;
                l.frame(&mut c, frame_now);
                over_key(&mut c, &home, &s, r);
                show(&mut c, &mut screen, r, &home, &s);
                showed_frame = true;
            }
        }
        if frame_due && had_deadline && !showed_frame {
            screen.skip_frame();
        }
        // while a finger or a throw moves the tiles, nothing else is drawn or asked for;
        // keep motion_ms current so post-coast doesn't trigger a simultaneous burst of stale
        // film frames across every tile on screen.
        if drag.is_some() || on_keys || grid.moving() {
            home.motion_ms = boot_at.elapsed().as_secs_f64() * 1000.0;
            continue;
        }
        if !polling {
            let full = last_status.elapsed() >= STATUS_PERIOD;
            if full || last_agent.elapsed() >= agent_period(&s) {
                if full { last_status = Instant::now(); }
                last_agent = Instant::now();
                polling = requests.send((full, apps_epoch, s.clone())).is_ok();
            }
        }
        // search's picture, drawn ahead a strip a frame while nothing else moves, so the first
        // frame of a pull has it at hand (drawn there it held the finger 70 to 85 ms on the phone)
        if focused && pull.is_none() && landing.is_none() && !home.searching && !home.editing && s.sheet.is_none() {
            // and once it is there, every canvas edit mode will want, one a frame (glide.rs
            // `Stage::prepare`): the first long press and the first carry find them made
            // (not while the tiles coast or a finger is down: a canvas of the screen's size made
            // is a few ms on the phone, kept out of the frames of a movement; nor after memory
            // ran low, until Home is shown anew)
            let ready = pull::prepare(&mut home, &s, &fonts);
            ahead_done = if ready && ahead && press.is_none() && drag.is_none() && !grid.moving() && !home.foot.key_moving() {
                stage.prepare(&tile_sizes(&home, &s))
            } else {
                ready && !ahead
            };
        } else {
            ahead_done = true;
        }
        if let Some(v) = pending_whatsnew_seen {
            if !whats_new::is_trial() && whats_new::write_seen_to(std::path::Path::new(whats_new::SEEN_PATH), v) {
                pending_whatsnew_seen = None;
            }
        }
        if focused {
            if let Some(wn) = whats_new_screen.as_ref() {
                let now = Instant::now();
                if wn.finished_closing(now) {
                    let mv = wn.mark_version;
                    whats_new_screen = None;
                    if let Some(v) = mv {
                        if !whats_new::is_trial() {
                            let _ = whats_new::write_seen_to(std::path::Path::new(whats_new::SEEN_PATH), v);
                        } else {
                            pending_whatsnew_seen = Some(v);
                        }
                    }
                    owe_draw = false;
                    draw(&mut c, &mut s, &home, &glance, &mut screen);
                } else if wn.animating(now) || whats_new_boil_last.elapsed() >= Duration::from_millis(260) {
                    whats_new_boil_last = now;
                    let all = c.bounds();
                    if wn.offset_y(now) > 0.0 {
                        home.draw(&mut c, &fonts, &s, all);
                    }
                    wn.draw(&mut c, &home.fonts, now);
                    show(&mut c, &mut screen, all, &home, &s);
                }
            }
        }
        if focused && !home.searching && !home.editing && s.sheet.is_none() && s.offer_sheet.is_none() && hold.is_none() && renaming.is_none() && whats_new_screen.is_none() && !grid.moving() && drag.is_none() && pull.is_none() && !showed_frame {
            if owe_draw || !layout_matches_canvas(&home, &s) {
                // Never stamp partial icon patches onto a surface drawn for a different layout/grid_y.
                owe_draw = false;
                home.motion_ms = boot_at.elapsed().as_secs_f64() * 1000.0;
                draw_settled(&mut c, &mut s, &home, &glance, &mut screen, &mut stage);
            } else {
            let pictures_began = Instant::now();
            let before = home.motion_ms;
            home.motion_ms = boot_at.elapsed().as_secs_f64() * 1000.0;
            let mut dirty = Rect::new(0, 0, 0, 0);
            // Sound levels are polled on the background `home-sound-poll` thread; consume the
            // latest sample here without blocking the UI thread.
            let sample = sound_latest.try_lock().ok().and_then(|mut g| g.take());
            let (sampled_at, levels) = match sample {
                Some((at, lv)) => (Some(at), lv),
                None => (None, Vec::new()),
            };
            let dt = sampled_at.map_or(0.0, |at| at.saturating_duration_since(last_sound).as_secs_f32());
            if let Some(at) = sampled_at {
                last_sound = at;
            }
            for i in 0..s.apps.len() {
                let name = s.apps[i].name.as_str();
                // (the tile an application is landing in is drawn by its landing; one going down
                // or up under a finger by its press)
                if landing.as_ref().is_some_and(|l| l.name == name) || press.as_ref().is_some_and(|p| p.moving() && p.name == name) {
                    continue;
                }
                let moved = if let Some((_, level)) = levels.iter().find(|(n, _)| n == name) {
                    match *level {
                        Some(level) => {
                            home.live.entry(name.to_string()).or_default().push(level, dt);
                            true
                        }
                        None => home.live.remove(name).is_some(),
                    }
                } else if tells(name) && !s.running.contains(&s.apps[i].path()) {
                    home.live.remove(name).is_some()
                } else {
                    false
                };
                let area = if moved { home.picture_rect(i) } else { home.changed_picture(&s, i, before) };
                if let Some(r) = area {
                    unblur_if_touched(&mut c, r);
                    home.draw(&mut c, &fonts, &s, r);
                    dirty = dirty.union(r);
                }
            }
            // (9 Dec) the build on Home's picture, drawn by a pen round and round, or growing
            if let Some(r) = home.changed_update(&s, before) {
                unblur_if_touched(&mut c, r);
                home.draw(&mut c, &fonts, &s, r);
                dirty = dirty.union(r);
            }
            if let Some(r) = home.changed_build(&s, before) {
                unblur_if_touched(&mut c, r);
                home.draw(&mut c, &fonts, &s, r);
                dirty = dirty.union(r);
            }
            // (9 Dec) the agent's key: all of it when what it says changed (the agent's voice,
            // an app built a moment ago), else its ring while it moves
            let says = home.key_stands(&s).then(|| key::doing(&s, Instant::now()));
            if says != key_said {
                // what it says changed: it moves there from where it stands (key.rs `Motion`)
                if let (Some(d), Some(form)) = (says.as_ref(), key::form()) {
                    home.key_motion.go(form, d, &home.fonts, violet::frame::time());
                }
                key_said = says;
                let r = key::area();
                unblur_if_touched(&mut c, r);
                home.draw(&mut c, &fonts, &s, r);
                dirty = dirty.union(r);
            } else if let Some(r) = home.key_moving(&s) {
                // while it moves (its width, its words, its pulse): every frame
                unblur_if_touched(&mut c, r);
                home.draw(&mut c, &fonts, &s, r);
                dirty = dirty.union(r);
            } else if let Some(r) = home.changed_key(&s, before) {
                unblur_if_touched(&mut c, r);
                home.draw(&mut c, &fonts, &s, r);
                dirty = dirty.union(r);
            }
            // (9 Dec) the first run's key while the phone joins a network: its ring turns
            if let Some(r) = home.changed_setup(&s, before) {
                unblur_if_touched(&mut c, r);
                home.draw(&mut c, &fonts, &s, r);
                dirty = dirty.union(r);
            }
            if !dirty.is_empty() {
                // the pictures' films go at their own pace (12 to 20 a second): not a movement for
                // the meter, whose "home: movement" lines are for the tiles under a finger
                violet::frame::paced();
                show(&mut c, &mut screen, dirty, &home, &s);
            }
            let took = pictures_began.elapsed();
            if took > Duration::from_millis(12) {
                println!("home: pictures took {} ms ({} running, area {}x{})", took.as_millis(), s.running.len(), dirty.width(), dirty.height());
            }
            }
        } else {
            // Keep motion_ms current while pictures are suppressed (search, overlays, motion
            // frames) so the first idle frame afterwards doesn't redraw every tile at once.
            home.motion_ms = boot_at.elapsed().as_secs_f64() * 1000.0;
        }
        if last_fetch.elapsed() > Duration::from_secs(if online { 3600 } else { 60 }) {
            last_fetch = Instant::now();
            refresh();
        }
        if let Ok((full, snap_epoch, update)) = snapshots.try_recv() {
            polling = false;
            let setup = s.setup;
            let (wifi_name, wifi_joining) = (s.wifi_name.clone(), s.wifi_joining);
            let (apps, running, shield, wifi, battery, charging, listening, notice, can_lock) = (
                s.apps.clone(),
                s.running.clone(),
                s.shield.clone(),
                s.wifi,
                s.battery,
                s.charging,
                s.listening,
                s.notice.clone(),
                s.can_lock,
            );
            s.agent = update.agent;
            let build = s.build.clone();
            let prev_update = s.update.clone();
            let prev_mac_offer = s.mac_offer.clone();
            let next_offer = filter_dismissed_offer(update.mac_offer, &mut dismissed_offer);
            let had_sheet = s.offer_sheet.is_some();
            let mut moved = take_mac_offer(&mut home, &mut s, next_offer);
            if had_sheet && s.offer_sheet.is_none() {
                unsheeted = Some(Instant::now());
            }
            if full {
                moved |= take_update(&mut home, &mut s, update.update);
                moved |= take_polled_build(&mut home, &mut s, update.build, (snap_epoch, apps_epoch), boot_at);
                if snap_epoch == apps_epoch {
                    installed = update.apps;
                    s.apps = home.layout.visible(&installed, visit);
                } else {
                    last_status = Instant::now() - STATUS_PERIOD;
                }
                s.running = update.running;
                s.shield = update.shield;
                s.wifi = update.wifi;
                s.wifi_name = update.wifi_name;
                s.wifi_joining = update.wifi_joining;
                s.battery = update.battery;
                s.charging = update.charging;
                s.listening = update.listening;
                s.notice = update.notice;
                s.can_lock = update.can_lock;
                s.setup = update.setup;
                if apps != s.apps { art.prepare(&fonts, &s.apps); }
            }
            if apps != s.apps || moved {
                home.arrange_for(&s.apps, &s);
                slid = Some(Instant::now());
                // the tiles moved: a landing's box is not its tile's any more, and the runtime
                // and UI tree are told where they stand now (land.rs)
                drop_landing(&mut landing, &mut stage);
                land::publish(&home, &s);
            }
            if wifi != ui::WifiStatus::Connected && s.wifi == ui::WifiStatus::Connected && glance.is_none() {
                last_fetch = Instant::now();
                refresh();
            }
            let tick = glance.as_ref().and_then(|g| g.now()).map(|t| (t.day, t.hour, t.minute));
            // On the handset, Home's own status bar is a no-op (`draw_own_status` is macOS-only),
            // and shield/charging/listening/notice/can_lock are never drawn by Home. Skip full
            // redraws for invisible status fields, and dirty-rect only changed `running` lamps.
            let full_changed = apps != s.apps
                || moved
                || setup != s.setup
                || (s.setup_shown() && (wifi != s.wifi || wifi_name != s.wifi_name || wifi_joining != s.wifi_joining))
                || build != s.build
                || prev_update != s.update
                || prev_mac_offer != s.mac_offer
                || hand::over(Instant::now())
                || (cfg!(target_os = "macos") && (tick != shown_tick || wifi != s.wifi || battery != s.battery));
            let running_changed = running != s.running;
            let _ = (&shield, charging, listening, &notice, can_lock);
            if full_changed {
                shown_tick = tick;
                if hold.is_some() || renaming.is_some() || whats_new_screen.is_some() {
                    // (under the hold menu, Rename sheet, or What's new screen: once they are gone)
                    owe_draw = true;
                } else if home.editing && s.sheet.is_none() {
                    // edit mode's frames draw the tiles: Home's rows above them are drawn here,
                    // and its still picture anew only if the tiles show something else now (Home
                    // drawn whole, every minute as the clock turned, was 50 ms on the phone)
                    s.now = glance.as_ref().and_then(|g| g.now());
                    if apps != s.apps || running_changed || moved {
                        drop_still(&mut flat, &mut stage);
                    }
                    let band = Rect::new(0, 0, violet::W as i32, violet::faceplate::px(bento::FIELD_Y));
                    home.still = true;
                    home.draw(&mut c, &fonts, &s, band);
                    home.still = false;
                    show(&mut c, &mut screen, band, &home, &s);
                    // (what a card says may have changed: Home is drawn whole once at Done)
                    owe_draw = true;
                } else {
                    // (behind an application, or under one closing over it)
                    draw_settled(&mut c, &mut s, &home, &glance, &mut screen, &mut stage);
                }
                // (a tile still taking its landing is drawn at its size of the moment again)
                if let Some(l) = landing.as_mut() {
                    let r = l.rect;
                    l.frame(&mut c, violet::frame::time());
                    over_key(&mut c, &home, &s, r);
                    show(&mut c, &mut screen, r, &home, &s);
                }
            } else if running_changed {
                if hold.is_some() || renaming.is_some() || whats_new_screen.is_some() {
                    owe_draw = true;
                } else if home.editing && s.sheet.is_none() {
                    drop_still(&mut flat, &mut stage);
                } else if !home.searching && s.sheet.is_none() {
                    let screen_bounds = c.bounds();
                    let mut dirty = Rect::new(0, 0, 0, 0);
                    let mut apart = stage.screen();
                    for (i, app) in s.apps.iter().enumerate() {
                        let path = app.path();
                        if running.contains(&path) == s.running.contains(&path) {
                            continue;
                        }
                        if landing.as_ref().is_some_and(|l| l.name == app.name) {
                            continue;
                        }
                        if let Some(r) = home.tile_rect(i) {
                            let r = r.intersect(screen_bounds);
                            if !r.is_empty() {
                                unblur_if_touched(&mut c, r);
                                land::draw_apart(&mut c, &mut apart, r, |cv, part| home.draw(cv, &fonts, &s, part));
                                over_key(&mut c, &home, &s, r);
                                dirty = dirty.union(r);
                            }
                        }
                    }
                    stage.keep_screen(apart);
                    if !dirty.is_empty() {
                        show(&mut c, &mut screen, dirty, &home, &s);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod preview {
    use super::ui;

    #[test]
    fn the_glass_is_on_home_once_scrolled_and_frost_alone_lays_the_tone() {
        let _look = violet::faceplate::look::hold_worn();
        use std::sync::atomic::Ordering::Relaxed;
        // round 27: always there on Home (edit mode too) once it has scrolled; round 4: in
        // search and while Home is pulled too (the field passes under it); not under the power
        // sheet. On the Mac at rest Home's own status is under it: left sharp.
        let mut s = state(0);
        let mut home = super::bento::Home::new();
        let rest = if cfg!(target_os = "macos") { None } else { Some(0.0) };
        assert_eq!(super::edge_scroll(&home, &s), rest);
        super::PULLING.store(true, Relaxed);
        assert_eq!(super::edge_scroll(&home, &s), Some(0.0));
        super::PULLING.store(false, Relaxed);
        home.scroll = 14.0;
        assert_eq!(super::edge_scroll(&home, &s), Some(14.0));
        home.editing = true;
        assert_eq!(super::edge_scroll(&home, &s), Some(14.0));
        home.searching = true;
        assert_eq!(super::edge_scroll(&home, &s), Some(14.0));
        home.searching = false;
        s.sheet = Some(Default::default());
        assert_eq!(super::edge_scroll(&home, &s), None);
        // topEdge by name: frost the tone, glass (and round 24's blur, read as glass) none
        use violet::faceplate::look::settings_from;
        assert_eq!(super::tint_of(&settings_from(&[("topEdge", "frost")]), 0xff12_3456), Some(0xff12_3456));
        assert_eq!(super::tint_of(&settings_from(&[("topEdge", "glass")]), 0xff12_3456), None);
        assert_eq!(super::tint_of(&settings_from(&[("topEdge", "blur")]), 0xff12_3456), None);
        assert_eq!(super::tint_of(&settings_from(&[]), 0xff12_3456), None);
    }

    /// How long one frame takes to draw on the processor (the software path), for the
    /// report on smoothness: `cargo test -p home --release -- --ignored --nocapture frame_time`.
    #[test]
    #[ignore]
    fn frame_time() {
        use std::time::Instant;
        use violet::{Canvas, Fonts, Rect, H, W};
        violet::faceplate::look::wear(violet::faceplate::look::Settings::default());
        let fonts = Fonts::faceplate();
        let s = state(0);
        let mut home = super::bento::Home::new();
        home.arrange(&s.apps);
        let mut cv = Canvas::new(W, H);
        let whole = Rect::new(0, 0, W as i32, H as i32);
        home.draw(&mut cv, &fonts, &s, whole);
        let time = |label: &str, frames: usize, mut frame: Box<dyn FnMut(usize) + '_>| {
            let start = Instant::now();
            for i in 0..frames {
                frame(i);
            }
            println!("{label}: {:.2} ms a frame", start.elapsed().as_secs_f64() * 1000.0 / frames as f64);
        };
        time("Home, the whole screen drawn", 200, Box::new(|_| home.draw(&mut cv, &fonts, &s, whole)));
        let tile = home.tile_rect(1).unwrap();
        time("Home, one tile drawn (a press)", 2000, Box::new(|_| home.draw(&mut cv, &fonts, &s, tile)));
        let presented = Canvas::new(W, H);
        let mut pull = super::pull::Pull::begin(&mut home, &s, &fonts, &presented);
        pull.follow(30.0);
        pull.draw(&mut cv, &mut home, &s, &fonts);
        time("Home pulled, following the finger (tiles and field moved)", 300, Box::new(|i| {
            pull.follow(20.0 + (i % 60) as f32);
            pull.draw(&mut cv, &mut home, &s, &fonts);
        }));
        time("Home making room for search (tiles receding and fading, results arriving)", 300, Box::new(|i| {
            pull.at(1.0, 0.1 + 0.8 * (i % 30) as f32 / 30.0);
            pull.draw(&mut cv, &mut home, &s, &fonts);
        }));
        // a frame at each moment of the pull (diag-pull pull-5's states): made row by row with
        // rows copied and rows without ink left out, and every pixel made (as before round 4)
        for (sp, go) in [(0.2, 0.0), (0.4, 0.0), (0.5, 0.0), (0.62, 0.0), (0.7, 0.0), (0.8, 0.0), (1.0, 0.0), (1.5, 0.0), (1.0, 0.3), (1.0, 1.0)] {
            let mut each = |opt: bool| {
                pull.set_opt(opt);
                pull.at(sp, go);
                pull.draw(&mut cv, &mut home, &s, &fonts);
                let start = Instant::now();
                for _ in 0..200 {
                    pull.draw(&mut cv, &mut home, &s, &fonts);
                }
                start.elapsed().as_secs_f64() * 1000.0 / 200.0
            };
            let (quick, whole) = (each(true), each(false));
            println!("  sp {sp:.2} go {go:.1}: {quick:.3} ms a frame (every pixel made: {whole:.3} ms)");
        }
        pull.set_opt(true);
        // search's stretch (round 4): the field and what was found, the keyboard left alone
        let mut searching = Canvas::new(W, H);
        home.searching = true;
        home.draw(&mut searching, &fonts, &s, whole);
        let mut stretch = super::pull::Pull::stretch(&mut home, &s, &fonts, &searching, 400.0, 1_000_000);
        time("search stretched by a finger", 300, Box::new(|i| {
            stretch.stretch_to(400.0 + (i % 60) as f32 * 2.0 - 60.0, 1_000_000 + 8_000 * (i as u64 + 1));
            stretch.draw(&mut cv, &mut home, &s, &fonts);
        }));
        // the glass over the band while the field passes under it
        let mut glass = violet::faceplate::soft::Glass::new();
        let mut sharp = vec![0u32; W * violet::faceplate::soft::rows_at(0.0)];
        let mut pulled = super::pull::Pull::begin(&mut home, &s, &fonts, &presented);
        pulled.follow(14.0);
        pulled.draw(&mut cv, &mut home, &s, &fonts);
        let n = sharp.len();
        sharp.copy_from_slice(&cv.px[..n]);
        time("the glass over the field under the band", 500, Box::new(|_| {
            glass.draw(&sharp, &mut cv.px[..n], W, 0.0, None);
        }));
        let plain = vec![violet::faceplate::look().ground.chassis; n];
        time("the glass over the plain ground (search at rest)", 500, Box::new(|_| {
            glass.draw(&plain, &mut cv.px[..n], W, 0.0, None);
        }));
        // a pull's first frame: begun on the screen as it is, search's picture drawn ahead lent
        // to it and given back at its end (round 4; it was copied, 4.6 MB, on this frame)
        drop((pull, stretch, pulled));
        home.searching = false;
        super::pull::forget();
        while !super::pull::prepare(&mut home, &s, &fonts) {}
        let mut screen = Canvas::new(W, H);
        home.draw(&mut screen, &fonts, &s, whole);
        time("a pull's first frame (begun, search's picture lent, drawn)", 100, Box::new(|_| {
            let mut p = super::pull::Pull::begin(&mut home, &s, &fonts, &screen);
            p.follow(6.0);
            p.draw(&mut cv, &mut home, &s, &fonts);
        }));
        let mut copy = Canvas::new(W, H);
        time("  (the copy of search's picture it no longer makes)", 100, Box::new(|_| copy.px.copy_from_slice(&screen.px)));
    }

    /// 18-app Studio scroll + glaze benchmark: `cargo test -p home --release -- --ignored --nocapture scroll_frame_time`.
    #[test]
    #[ignore]
    fn scroll_frame_time() {
        use std::time::Instant;
        use violet::{Canvas, Fonts, Rect, H, W};
        let _look = violet::faceplate::look::hold_worn();
        violet::faceplate::look::wear(violet::faceplate::look::settings_from(violet::faceplate::look::PHONE_BASE));
        let fonts = Fonts::faceplate();
        let s = many();
        let mut home = super::bento::Home::new();
        home.arrange(&s.apps);
        let max = home.max_scroll();
        let whole = Rect::new(0, 0, W as i32, H as i32);
        let mut cv = Canvas::new(W, H);
        home.draw(&mut cv, &fonts, &s, whole);
        let t0 = Instant::now();
        let frames = 120usize;
        for f in 0..frames {
            let was = home.scroll;
            let next = ((f as f32 * 7.5) % max).max(0.0);
            home.scroll = super::bento::snap_within(next, max);
            super::unblur(&mut cv);
            super::move_tiles(&mut cv, &home, &s, &fonts, was, false);
            super::glaze(&mut cv, whole, &home, &s);
        }
        println!("18-app Studio scroll+glaze (cached): {:.3} ms a frame", t0.elapsed().as_secs_f64() * 1000.0 / frames as f64);
        let mut s_wifi = many();
        s_wifi.setup = super::ui::Setup::Wifi;
        home.scroll = 0.0;
        home.clear_tile_cache();
        home.draw(&mut cv, &fonts, &s_wifi, whole);
        let t_w = Instant::now();
        for f in 0..frames {
            let was = home.scroll;
            let next = ((f as f32 * 7.5) % max).max(0.0);
            home.scroll = super::bento::snap_within(next, max);
            super::unblur(&mut cv);
            super::move_tiles(&mut cv, &home, &s_wifi, &fonts, was, false);
            super::glaze(&mut cv, whole, &home, &s_wifi);
        }
        println!("18-app Studio+WifiSetup scroll+glaze (cached): {:.3} ms a frame", t_w.elapsed().as_secs_f64() * 1000.0 / frames as f64);
        let t1 = Instant::now();
        for _ in 0..frames {
            home.clear_tile_cache();
            home.draw(&mut cv, &fonts, &s, whole);
        }
        println!("18-app Studio whole redraw (cold uncached): {:.3} ms a frame", t1.elapsed().as_secs_f64() * 1000.0 / frames as f64);
        let t2 = Instant::now();
        for _ in 0..frames {
            home.draw(&mut cv, &fonts, &s, whole);
        }
        println!("18-app Studio whole redraw (warm TileCache): {:.3} ms a frame", t2.elapsed().as_secs_f64() * 1000.0 / frames as f64);
    }

    #[test]
    fn move_tiles_with_studio_setup_matches_whole_draw() {
        use violet::{Canvas, Fonts, Rect, H, W};
        let _look = violet::faceplate::look::hold_worn();
        violet::faceplate::look::wear(violet::faceplate::look::settings_from(violet::faceplate::look::PHONE_BASE));
        let fonts = Fonts::faceplate();
        let mut s = many();
        s.setup = super::ui::Setup::Wifi;
        let mut home = super::bento::Home::new();
        home.arrange(&s.apps);
        let max = home.max_scroll_for(&s);
        let whole = Rect::new(0, 0, W as i32, H as i32);
        let mut strip_cv = Canvas::new(W, H);
        let mut whole_cv = Canvas::new(W, H);
        home.draw(&mut strip_cv, &fonts, &s, whole);
        super::glaze(&mut strip_cv, whole, &home, &s);
        for next in [6.0, 14.0, 28.0, 48.0, 96.0, 40.0, 10.0, 0.0] {
            let was = home.scroll;
            home.scroll = super::bento::snap_within(next, max);
            super::unblur(&mut strip_cv);
            assert!(super::move_tiles(&mut strip_cv, &home, &s, &fonts, was, false) || home.scroll == was);
            super::glaze(&mut strip_cv, whole, &home, &s);
            home.draw(&mut whole_cv, &fonts, &s, whole);
            super::glaze(&mut whole_cv, whole, &home, &s);
            assert!(strip_cv.px[..] == whole_cv.px[..], "pixel mismatch at scroll {}", home.scroll);
        }
    }

    /// The pull to search filmed frame by frame on the Mac, as the phone would show it: slow
    /// pulls, a fast throw, a reversal, a pull let go short, repeated pulls, and the close.
    /// Every frame is compared with the one before: a flash is a frame that differs from both
    /// its neighbours much more than they differ from each other. `FILM_DIR=/abs/path cargo
    /// test -p home -- --ignored --nocapture pull_film` also writes every frame (PPM).
    #[test]
    #[ignore]
    fn pull_film() {
        use std::time::{Duration, Instant};
        use violet::{Canvas, Fonts, Rect, H, W};
        let _look = violet::faceplate::look::hold_worn();
        violet::faceplate::look::wear(violet::faceplate::look::Settings::default());
        let fonts = Fonts::faceplate();
        let s = state(0);
        let dir = std::env::var("FILM_DIR").ok();
        let whole = Rect::new(0, 0, W as i32, H as i32);
        // one changed fraction between two frames, over the area the pull draws
        let diff = |a: &Vec<u32>, b: &Vec<u32>| -> f32 {
            let top = super::pull::area().y0 as usize * W;
            let n = a[top..].iter().zip(&b[top..]).filter(|(x, y)| x != y).count();
            n as f32 / (a.len() - top) as f32
        };
        let save = |name: &str, i: usize, px: &Vec<u32>| {
            let Some(dir) = &dir else { return };
            let mut out = format!("P6\n{W} {H}\n255\n").into_bytes();
            for &p in px {
                out.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, p as u8]);
            }
            std::fs::write(format!("{dir}/{name}-{i:03}.ppm"), out).unwrap();
        };
        // (name, finger distances one a frame, then let go with this speed px/s)
        let fingers: Vec<(&str, Vec<f32>, f32)> = vec![
            ("slow", (0..60).map(|i| i as f32 * 1.5).collect(), 60.0),
            ("throw", (0..6).map(|i| i as f32 * 9.0).collect(), 1600.0),
            ("short", (0..14).map(|i| i as f32 * 1.5).collect(), 0.0),
            ("reversal", (0..30).map(|i| i as f32 * 3.0).chain((0..30).map(|i| 90.0 - i as f32 * 3.0)).collect(), -200.0),
            ("far", (0..50).map(|i| i as f32 * 6.0).collect(), 400.0),
        ];
        let mut report = Vec::new();
        for (name, path, speed) in fingers {
            let mut home = super::bento::Home::new();
            home.arrange(&s.apps);
            let mut cv = Canvas::new(W, H);
            home.draw(&mut cv, &fonts, &s, whole);
            // search's picture drawn ahead in strips, as Home does while idle
            super::pull::forget();
            let mut strips = 1;
            while !super::pull::prepare(&mut home, &s, &fonts) {
                strips += 1;
            }
            assert!(strips > 10, "{strips}");
            let mut frames = vec![cv.px.to_vec()];
            let mut pull = super::pull::Pull::begin(&mut home, &s, &fonts, &cv);
            for d in path {
                pull.follow(d);
                pull.draw(&mut cv, &mut home, &s, &fonts);
                frames.push(cv.px.to_vec());
            }
            let t0 = Instant::now();
            pull.release_at(speed, t0);
            let opened = pull.target == Some(1.0);
            for f in 1..200 {
                let done = pull.step_at(t0 + Duration::from_micros(16_667 * f));
                // (as Home does: the frame at rest is drawn too)
                pull.draw(&mut cv, &mut home, &s, &fonts);
                frames.push(cv.px.to_vec());
                if done {
                    break;
                }
            }
            // what Home draws once the pull is over (open: the caret comes over the last frame)
            home.searching = opened;
            if opened {
                home.draw_caret(&mut cv);
                let last = frames.len() - 1;
                frames[last] = cv.px.to_vec();
            }
            home.draw(&mut cv, &fonts, &s, whole);
            frames.push(cv.px.to_vec());
            let d: Vec<f32> = frames.windows(2).map(|w| diff(&w[0], &w[1])).collect();
            let mut worst = (0.0f32, 0usize);
            for i in 1..d.len().saturating_sub(1) {
                // a frame unlike both neighbours: back-and-forth
                let flash = (d[i] - d[i - 1].max(d[i + 1])).max(0.0);
                if flash > worst.0 {
                    worst = (flash, i);
                }
            }
            let last = *d.last().unwrap();
            println!("{name}: {} frames, opened {opened}, largest single change {:.3} at {:?}, worst flash {:.3} at frame {}, last pull frame against Home {:.4}",
                frames.len(), d.iter().cloned().fold(0.0, f32::max), d.iter().position(|&x| x == d.iter().cloned().fold(0.0, f32::max)), worst.0, worst.1, last);
            for (i, f) in frames.iter().enumerate() {
                save(name, i, f);
            }
            report.push((name, last));
        }
        // search's own stretch (round 4): pulled down, let go thrown, pulled up, let go still;
        // its last frame is search at rest with its caret
        for (name, path, up_after) in [("stretch-down", (1..=30).map(|k| k as f32 * 4.0).collect::<Vec<f32>>(), 8u64), ("stretch-up", (1..=20).map(|k| -(k as f32) * 4.0).collect(), 80)] {
            let mut home = super::bento::Home::new();
            home.arrange(&s.apps);
            home.searching = true;
            let mut cv = Canvas::new(W, H);
            home.draw(&mut cv, &fonts, &s, whole);
            let mut frames = vec![cv.px.to_vec()];
            let t = 1_000_000u64;
            let mut p = super::pull::Pull::stretch(&mut home, &s, &fonts, &cv, 400.0, t);
            let mut at = t;
            for d in &path {
                at += 8_000;
                p.stretch_to(400.0 + d, at);
                p.draw(&mut cv, &mut home, &s, &fonts);
                frames.push(cv.px.to_vec());
            }
            let t0 = Instant::now();
            p.stretch_up(at + up_after * 1000, t0);
            for f in 1..200 {
                let done = p.step_at(t0 + Duration::from_micros(16_667 * f));
                p.draw(&mut cv, &mut home, &s, &fonts);
                frames.push(cv.px.to_vec());
                if done {
                    break;
                }
            }
            home.draw_caret(&mut cv);
            let k = frames.len() - 1;
            frames[k] = cv.px.to_vec();
            home.draw(&mut cv, &fonts, &s, whole);
            frames.push(cv.px.to_vec());
            let d: Vec<f32> = frames.windows(2).map(|w| diff(&w[0], &w[1])).collect();
            let worst = (1..d.len().saturating_sub(1)).map(|i| (d[i] - d[i - 1].max(d[i + 1])).max(0.0)).fold(0.0f32, f32::max);
            let last = *d.last().unwrap();
            println!("{name}: {} frames, worst flash {worst:.3}, last frame against search drawn whole {last:.4}", frames.len());
            for (i, f) in frames.iter().enumerate() {
                save(name, i, f);
            }
            report.push((name, last));
        }
        for (name, last) in report {
            assert!(last < 0.002, "{name}: the frame after the pull differs from its last frame by {last}");
        }
    }

    /// What a frame of edit mode costs while tiles glide to new places and sizes (Round 24):
    /// `cargo test -p home --release -- --ignored --nocapture glide_frame_time`. Compass is
    /// stepped through its three sizes; each glide is drawn frame by frame at 60 a second.
    #[test]
    #[ignore]
    fn glide_frame_time() {
        use std::time::{Duration, Instant};
        use violet::{Canvas, Fonts, Rect, H, W};
        violet::faceplate::look::wear(violet::faceplate::look::Settings::default());
        let fonts = Fonts::faceplate();
        let mut s = state(0);
        s.apps = "music recorder calculator compass notes maps chess health pixels store settings"
            .split(' ')
            .map(|n| ui::App { name: n.into(), title: n.into() })
            .collect();
        let mut home = super::bento::Home::new();
        home.layout = Default::default();
        home.editing = true;
        home.arrange(&s.apps);
        let tiles = Rect::new(0, violet::faceplate::px(super::bento::FIELD_Y), W as i32, H as i32);
        let mut cv = Canvas::new(W, H);
        let mut stage = super::glide::Stage::default();
        let still_of = |home: &mut super::bento::Home, s: &ui::State| {
            let mut still = Canvas::new(W, H);
            home.still = true;
            home.draw(&mut still, &fonts, s, tiles);
            home.still = false;
            super::glide::Still { canvas: still, rects: home.rects(&s.apps) }
        };
        let began = Instant::now();
        let full = still_of(&mut home, &s);
        println!("edit mode's still picture drawn anew: {:.2} ms", began.elapsed().as_secs_f64() * 1000.0);
        let mut still = Some(full);
        for step in 0..3 {
            let i = s.apps.iter().position(|a| a.name == "compass").unwrap();
            let from = home.rects(&s.apps);
            let next = home.next_size(i);
            home.resize_in_place(&s.apps.clone(), "compass", next);
            let order = home.layout.order.clone();
            s.apps.sort_by_key(|a| order.iter().position(|n| *n == a.name).unwrap_or(usize::MAX));
            home.arrange(&s.apps);
            let began = Instant::now();
            let mut g = super::glide::Glide::start(&home, &s, &fonts, &mut stage, tiles, from, Some("compass".into()), still.take(), None, Instant::now());
            let start = began.elapsed();
            let phases = home.phases_of(&s.apps);
            let t0 = Instant::now();
            let mut times = Vec::new();
            for f in 0..40 {
                let now = t0 + Duration::from_micros(16_667 * f);
                let drawing = Instant::now();
                let done = g.frame(&mut cv, &mut stage, &home, &s, tiles, &phases, f as f64 * 16.7, now);
                times.push(drawing.elapsed().as_secs_f64() * 1000.0);
                if let Some(st) = done {
                    still = Some(st);
                    break;
                }
            }
            let mean = times.iter().sum::<f64>() / times.len() as f64;
            let most = times.iter().cloned().fold(0.0, f64::max);
            println!("compass to {next:?}: the glide's start {:.2} ms; {} frames, a frame {mean:.2} ms on average, {most:.2} ms at most", start.as_secs_f64() * 1000.0, times.len());
        }
        // the trembling alone, for comparison (tremble.rs, the same picture)
        let st = still.unwrap();
        let phases = home.phases_of(&s.apps);
        let mut rects = vec![Rect::new(0, 0, 0, 0); phases.len()];
        for (i, p) in phases.iter().enumerate() {
            rects[*p] = home.tile_rect(i).unwrap();
        }
        let began = Instant::now();
        for f in 0..60 {
            super::tremble::compose(&mut cv, &st.canvas, &rects, tiles, f as f64 * 16.7, violet::faceplate::g().chassis);
        }
        println!("a frame of trembling alone: {:.2} ms", began.elapsed().as_secs_f64() * 1000.0 / 60.0);
        let began = Instant::now();
        for _ in 0..60 {
            home.draw_done(&mut cv);
        }
        println!("the key at the foot: {:.3} ms", began.elapsed().as_secs_f64() * 1000.0 / 60.0);
    }

    pub(crate) fn state(extra: usize) -> ui::State {
        let t = super::clock::parse_http_date("Thu, 26 Nov 2026 02:47:33 GMT");
        let g = super::Glance { utc: t, offset: -8 * 3600, at: std::time::Instant::now(), city: "Oakland".into() };
        let mut listing: String = ui::BUILT_IN.iter().map(|(n, t)| format!("{n}\t{t}\n")).collect();
        for (n, t) in [("scorekeeper", "Scorekeeper"), ("tips", "Tip Calculator"), ("dice", "Dice")].iter().take(extra) {
            listing += &format!("{n}\t{t}\n");
        }
        ui::State {
            now: g.now(),
            apps: ui::apps(&listing),
            running: ["/apps/music".to_string()].into_iter().collect(),
            pressed: None,
            launch_error: None,
            notice: None,
            can_lock: true,
            shield: ui::Shield { known: true, on: true, linked: true, warnings: 0 },
            wifi: ui::WifiStatus::Connected,
            wifi_name: String::new(),
            wifi_joining: false,
            battery: 84,
            charging: true,
            listening: true,
            agent: Default::default(),
            setup: ui::Setup::Ready,
            anim_tick: 0,
            row_scroll: [0; ui::CATEGORY_COUNT],
            sheet: None,
            build: None,
            built: None,
            update: None,
            mac_offer: None,
            offer_sheet: None,
        }
    }

    /// (9 Dec) The build on Home (owner-building-ring.json): the black tile 12, 40, 336 × 84 first
    /// on Home, the tiles from 128 under it; it scrolls with them, a touch on it is the build's,
    /// and when it goes the tiles stand where they did.
    #[test]
    fn the_build_on_home_stands_first_and_the_tiles_under_it() {
        use violet::faceplate::{self as fp, building::{Build, Stage}};
        use violet::{Canvas, Fonts, Rect, H, W};
        let _look = violet::faceplate::look::hold_worn();
        let mut s = state(0);
        let mut home = super::bento::Home::new();
        let _ = super::build::show(None);
        home.arrange(&s.apps);
        let first = home.tile_rect(0).unwrap();
        assert_eq!(first.y0, fp::px(40.0));
        assert_eq!(home.build_rect(), None);
        assert_eq!(home.tile_rect(ui::BUILD), None);
        let at = std::time::Instant::now();
        assert!(super::take_build(&mut home, &mut s, Some(Build { title: "Rounds".into(), stage: Stage::Queued }), at));
        let tile = fp::bounds(12.0, 40.0, 336.0, 84.0);
        assert_eq!(home.build_rect(), Some(tile));
        assert_eq!(home.tile_rect(ui::BUILD), Some(tile));
        assert_eq!(home.tile_rect(0).unwrap(), first.offset(0, fp::px(88.0)));
        let mid = |r: Rect| ((r.x0 + r.x1) / 2, (r.y0 + r.y1) / 2);
        let (x, y) = mid(tile);
        assert_eq!(home.hit_with(&s, x, y), Some(ui::BUILD));
        let (x0, y0) = mid(home.tile_rect(0).unwrap());
        assert_eq!(home.hit_with(&s, x0, y0), Some(0));
        // the stage moves on: nothing moves
        assert!(!super::take_build(&mut home, &mut s, Some(Build { title: "Rounds".into(), stage: Stage::Installing }), at));
        // drawn: black, its words white, its line at its foot a sixth white at the first stage
        let fonts = Fonts::faceplate();
        let mut cv = Canvas::new(W, H);
        let whole = Rect::new(0, 0, W as i32, H as i32);
        s.build = Some(Build { title: "Rounds".into(), stage: Stage::Queued });
        home.draw(&mut cv, &fonts, &s, whole);
        assert_eq!(cv.get(fp::px(300.0), fp::px(50.0)) & 0xFFFFFF, 0x000000);
        assert_eq!(cv.get(fp::px(40.0), fp::px(110.0)) & 0xFFFFFF, 0xFFFFFF, "the line filled");
        assert_eq!(cv.get(fp::px(300.0), fp::px(110.0)) & 0xFFFFFF, 0x383838, "the line still to come");
        // pressed, it is the pressed black
        s.pressed = Some(ui::BUILD);
        home.draw(&mut cv, &fonts, &s, tile);
        assert_eq!(cv.get(fp::px(300.0), fp::px(50.0)) & 0xFFFFFF, 0x262626);
        s.pressed = None;
        // its Mac away: no line
        s.build = Some(Build { title: "Rounds".into(), stage: Stage::Waiting });
        home.draw(&mut cv, &fonts, &s, tile);
        assert_eq!(cv.get(fp::px(40.0), fp::px(110.0)) & 0xFFFFFF, 0x000000);
        // it scrolls with the tiles
        home.scroll = 20.0;
        assert_eq!(home.build_rect(), Some(tile.offset(0, -fp::px(20.0))));
        home.scroll = 0.0;
        // in edit mode only the tiles are touched
        home.editing = true;
        assert_ne!(home.hit_with(&s, x, y), Some(ui::BUILD));
        home.editing = false;
        // installed: the tile goes and the tiles stand where they did
        let done = Build { title: "Rounds".into(), stage: Stage::Installed };
        assert!(super::take_build(&mut home, &mut s, Some(done.clone()), at));
        assert_eq!(home.build_rect(), None);
        assert_eq!(s.built.as_ref().map(|(title, _)| title.as_str()), Some("Rounds"));
        // the agent still says so at the next look: it is not announced again
        s.built = None;
        assert!(!super::take_build(&mut home, &mut s, Some(done), at));
        assert!(s.built.is_none());
        // a poll from before the install comes in after it: it brings nothing back
        let late = || Some(Build { title: "Rounds".into(), stage: Stage::Installing });
        assert!(!super::take_polled_build(&mut home, &mut s, late(), (4, 5), at));
        assert_eq!(home.build_rect(), None);
        assert!(super::take_polled_build(&mut home, &mut s, late(), (5, 5), at));
        assert!(super::take_polled_build(&mut home, &mut s, None, (5, 5), at));
        // failed or stopped, the tile goes and nothing is announced
        assert!(super::take_build(&mut home, &mut s, Some(Build { title: "Rounds".into(), stage: Stage::Building }), at));
        assert!(super::take_build(&mut home, &mut s, None, at));
        assert!(s.built.is_none());
        assert_eq!(home.tile_rect(0).unwrap(), first);
    }

    #[test]
    fn setup_asks_for_wifi_then_pairing_and_hits_card() {
        use ui::Setup;
        let off = violet::wifi::State { link: "down".into(), ..Default::default() };
        let joining = violet::wifi::State { link: "connecting".into(), busy: Some("joining".into()), ..Default::default() };
        let up = violet::wifi::State { link: "up".into(), connected: 3, rssi: Some(-55), ..Default::default() };
        let hosting = violet::wifi::State { link: "down".into(), hosting: true, ..Default::default() };
        let no_radio = violet::wifi::State::default();
        let unavailable = violet::wifi::State { link: "unavailable".into(), ..Default::default() };

        assert_eq!(Setup::needed(&off, Some(false)), Setup::Wifi);
        assert_eq!(Setup::needed(&off, Some(true)), Setup::Wifi);
        assert_eq!(Setup::needed(&joining, None), Setup::Wifi);
        assert_eq!(Setup::needed(&up, Some(false)), Setup::Pair);
        assert_eq!(Setup::needed(&up, Some(true)), Setup::Ready);
        assert_eq!(Setup::needed(&up, None), Setup::Ready);
        assert_eq!(Setup::needed(&no_radio, Some(true)), Setup::Ready);
        assert_eq!(Setup::needed(&unavailable, Some(false)), Setup::Pair);
        assert_eq!(Setup::needed(&hosting, Some(true)), Setup::Ready);

        // QEMU/emulator mode suppresses physical-handset Wi-Fi and pairing onboarding cards
        // while leaving real handset onboarding (`emulator == false`) intact.
        assert_eq!(Setup::needed_for(&off, Some(false), true), Setup::Ready);
        assert_eq!(Setup::needed_for(&joining, None, true), Setup::Ready);
        assert_eq!(Setup::needed_for(&up, Some(false), true), Setup::Ready);
        assert_eq!(Setup::needed_for(&off, Some(false), false), Setup::Wifi);
        assert_eq!(Setup::needed_for(&up, Some(false), false), Setup::Pair);

        let _look = violet::faceplate::look::hold_worn();
        let mut s = state(0);
        let mut home = super::bento::Home::new();
        home.arrange(&s.apps);
        let card = super::bento::Home::setup_card_rect();
        let btn = super::bento::Home::setup_button_rect();
        assert!(btn.width() >= 600 && btn.height() >= 90);
        assert!(card.contains(btn.x0, btn.y0) && card.contains(btn.x1 - 1, btn.y1 - 1));
        assert_ne!(home.hit_with(&s, (btn.x0 + btn.x1) / 2, (btn.y0 + btn.y1) / 2), Some(ui::SETUP));

        for setup in [Setup::Wifi, Setup::Pair] {
            s.setup = setup;
            assert_eq!(home.hit_with(&s, (btn.x0 + btn.x1) / 2, (btn.y0 + btn.y1) / 2), Some(ui::SETUP));
            assert_eq!(home.tile_rect(ui::SETUP), Some(card));
        }
        // Hidden while an agent voice turn is active
        s.setup = Setup::Wifi;
        s.agent.phase = ui::AgentPhase::Listening;
        assert!(!s.setup_shown());
        assert_ne!(home.hit_with(&s, (btn.x0 + btn.x1) / 2, (btn.y0 + btn.y1) / 2), Some(ui::SETUP));
    }

    #[test]
    fn five_categories_and_horizontal_row_scroll() {
        let _look = violet::faceplate::look::hold_worn();
        let listing = concat!(
            "locomo\tLocomo\n",
            "afterglow\tAfterglow\n",
            "kino\tKino\n",
            "podcasts\tPodcasts\n",
            "books\tBooks\n",
            "hypernova\tHypernova\n",
            "moonlander\tMoon Lander\n",
            "orbit\tOrbit\n",
            "stack\tStack\n",
            "meld\tMeld\n",
            "bastion\tBastion\n",
            "agent\tAgent\n",
            "violet-repos\tApp Store\n",
            "obskura\tCamera\n",
            "settings\tSettings\n",
            "buzz\tChat\n",
        );
        let mut s = state(0);
        s.apps = ui::apps(listing);

        let secs = ui::layout(&s.apps, &s.row_scroll);
        let labels: Vec<&str> = secs.iter().map(|sec| sec.label).collect();
        assert_eq!(labels, ["LISTEN, WATCH & LEARN", "PLAY", "WORK", "PERSONAL", "PEOPLE"]);

        // 5 media apps & 6 games scroll horizontally; 2-item and 1-item rows stay unscrollable.
        assert!(secs[0].max_scroll > 0, "LISTEN, WATCH & LEARN should scroll horizontally");
        assert!(secs[1].max_scroll > 0, "PLAY should scroll horizontally");
        assert_eq!(secs[2].max_scroll, 0);
        assert_eq!(secs[3].max_scroll, 0);
        assert_eq!(secs[4].max_scroll, 0);

        // All 5 category bands stay strictly above the dedicated Agent status strip above the mic.
        let status = ui::transcript_rect();
        assert!(secs[4].band.y1 <= status.y0 + 24, "PEOPLE row must clear Agent status card");
        assert!(status.y1 < ui::mic_rect().y0, "Agent status card must sit above the mic dial");

        // Scrolling PLAY horizontally shifts only PLAY tiles and updates hit-testing cleanly.
        let play_idx = ui::Category::Play.index();
        let bastion_i = s.apps.iter().position(|a| a.name == "bastion").unwrap();
        let before = ui::tile_rect_scrolled(bastion_i, &s.apps, &s.row_scroll);
        assert!(before.x0 >= violet::W as i32, "6th game starts off-screen right");
        s.row_scroll[play_idx] = secs[1].max_scroll;
        let after = ui::tile_rect_scrolled(bastion_i, &s.apps, &s.row_scroll);
        assert!(after.x1 <= violet::W as i32, "6th game scrolls cleanly on-screen");
        assert_eq!(ui::hit(&s, (after.x0 + after.x1) / 2, (after.y0 + after.y1) / 2), Some(bastion_i));
        // Row 0 (LISTEN, WATCH & LEARN) did not move when PLAY scrolled.
        assert_eq!(s.row_scroll[ui::Category::ListenWatchLearn.index()], 0);
    }

    #[test]
    fn notices() {
        let _look = violet::faceplate::look::hold_worn();
        assert_eq!(super::latest_notice("DICE\trolled 6\nCHAT\tnew message\n").as_deref(), Some("CHAT · new message"));
        assert_eq!(super::latest_notice("error not allowed"), None);
        assert_eq!(super::latest_notice(""), None);
    }

    #[test]
    fn lock_button() {
        let _look = violet::faceplate::look::hold_worn();
        let mut s = state(3);
        let r = ui::lock_rect();
        let (x, y) = ((r.x0 + r.x1) / 2, (r.y0 + r.y1) / 2);
        assert_eq!(ui::hit(&s, x, y), Some(ui::LOCK));
        assert!(r.y0 >= ui::pill_rect().y1, "below the pill");
        for i in 0..s.apps.len() {
            assert!(ui::tile_rect(i, &s.apps).y0 >= r.y1, "above tile {i}");
        }
        s.can_lock = false;
        assert_eq!(ui::hit(&s, x, y), None, "no passcode: no Lock");
    }

    /// A Home of 28 tiles, as the owner's (it scrolls far).
    fn many() -> ui::State {
        let mut s = state(0);
        let names = "music recorder calculator compass notes maps arcade chess meld health pixels store settings community ladybird camera weather messages calendar scorekeeper dice tips x1 x2 x3 x4 x5 x6";
        s.apps = names.split(' ').map(|n| ui::App { name: n.into(), title: n.into() }).collect();
        s.running = ["/apps/music".to_string(), "/apps/notes".to_string()].into_iter().collect();
        // (no status of Home's own, which the Mac alone prints in Home's rows: the band prints
        // it on the phone, and moved with the rows it would be a Mac's ghost)
        s.now = None;
        s.wifi = ui::WifiStatus::Off;
        s.battery = -1;
        s
    }

    /// Home moved by its strips as it coasts (`move_tiles`) is Home drawn whole where it has
    /// come to (diag-perf perf-3: 733 to 4473 pixels differed, names torn at the strip's edge,
    /// and they jumped a pixel when Home was next drawn whole). Rows under the band are left
    /// out: on the Mac Home prints its own status there, which the band prints on the phone.
    #[test]
    fn a_coast_drawn_strip_by_strip_is_home_drawn_whole() {
        use violet::{Canvas, Fonts, Rect, H, W};
        let _look = violet::faceplate::look::hold_worn();
        violet::faceplate::look::wear(violet::faceplate::look::Settings::default());
        let fonts = Fonts::faceplate();
        let s = many();
        let mut home = super::bento::Home::new();
        home.arrange(&s.apps);
        let max = home.max_scroll();
        assert!(max > 300.0, "{max}");
        let whole = Rect::new(0, 0, W as i32, H as i32);
        let band = violet::faceplate::px(violet::faceplate::tokens::device::HANDSET.safe_top) as usize;
        for step in [4.0f32, 3.5, 3.75, 2.6, 7.3, 1.25, -2.6, -3.75] {
            let mut exact = if step > 0.0 { 0.0 } else { max };
            home.scroll = super::bento::snap_within(exact, max);
            let mut c = Canvas::new(W, H);
            home.draw(&mut c, &fonts, &s, whole);
            for _ in 0..40 {
                let was = home.scroll;
                exact = (exact + step).clamp(0.0, max);
                home.scroll = super::bento::snap_within(exact, max);
                super::move_tiles(&mut c, &home, &s, &fonts, was, false);
            }
            let mut fresh = Canvas::new(W, H);
            home.draw(&mut fresh, &fonts, &s, whole);
            // (a level or two of a round dot's edge, set at another sub-pixel place in floats, is
            // not a seam: more than two levels in any channel is)
            let off = |a: u32, b: u32| [0, 8, 16].iter().any(|&k| (((a >> k) & 0xff) as i32 - ((b >> k) & 0xff) as i32).abs() > 2);
            let differ = c.px[band * W..].iter().zip(&fresh.px[band * W..]).filter(|(a, b)| off(**a, **b)).count();
            let exact = c.px[band * W..].iter().zip(&fresh.px[band * W..]).filter(|(a, b)| a != b).count();
            println!("coast at {step} pt a frame: {exact} pixels differ, {differ} by more than two levels");
            assert!(differ <= 8 && exact <= 64, "{step} pt a frame: {exact} pixels differ, {differ} by more than two levels");
        }
    }

    /// (9 Dec, on the phone: white bands through the tiles and the first-run card copied up the
    /// screen as Home scrolled) the same coast in the phone's own look, Studio, with and without
    /// the card at the foot: strip by strip it is Home drawn whole.
    #[test]
    fn a_coast_in_studio_on_the_phone_is_home_drawn_whole() {
        use violet::{Canvas, Fonts, Rect, H, W};
        let _look = violet::faceplate::look::hold_worn();
        violet::faceplate::look::wear(violet::faceplate::look::settings_from(violet::faceplate::look::PHONE_BASE));
        let fonts = Fonts::faceplate();
        for setup in [ui::Setup::Ready, ui::Setup::Wifi] {
            let mut s = many();
            s.setup = setup;
            let mut home = super::bento::Home::new();
            home.arrange(&s.apps);
            let max = home.max_scroll();
            let whole = Rect::new(0, 0, W as i32, H as i32);
            let band = violet::faceplate::px(violet::faceplate::tokens::device::HANDSET.safe_top) as usize;
            for step in [4.0f32, 7.3, 12.5, -3.75, -9.0] {
                let mut exact = if step > 0.0 { 0.0 } else { max };
                home.scroll = super::bento::snap_within(exact, max);
                let mut c = Canvas::new(W, H);
                home.draw(&mut c, &fonts, &s, whole);
                for _ in 0..40 {
                    let was = home.scroll;
                    exact = (exact + step).clamp(0.0, max);
                    home.scroll = super::bento::snap_within(exact, max);
                    super::move_tiles(&mut c, &home, &s, &fonts, was, false);
                }
                let mut fresh = Canvas::new(W, H);
                home.draw(&mut fresh, &fonts, &s, whole);
                let off = |a: u32, b: u32| [0, 8, 16].iter().any(|&k| (((a >> k) & 0xff) as i32 - ((b >> k) & 0xff) as i32).abs() > 2);
                let rows: Vec<usize> = (band..H).filter(|&y| (0..W).any(|x| off(c.px[y * W + x], fresh.px[y * W + x]))).collect();
                println!("studio coast, {setup:?}, {step} pt a frame: {} rows differ {:?} .. {:?}; card {:?}", rows.len(), rows.first(), rows.last(), super::bento::Home::setup_card_rect());
                assert!(rows.len() <= 2, "{setup:?} {step} pt a frame: {} rows differ, first {:?}", rows.len(), &rows[..rows.len().min(12)]);
            }
        }
    }

    /// Edit mode's scroll under a carried tile moves its still picture by whole device pixels
    /// and draws the strip that comes into view (diag-perf M4): the picture is the still
    /// picture drawn whole where Home has come to.
    #[test]
    fn edit_modes_scroll_under_a_carried_tile_has_no_seam() {
        use violet::{Canvas, Fonts, Rect, H, W};
        let _look = violet::faceplate::look::hold_worn();
        violet::faceplate::look::wear(violet::faceplate::look::Settings::default());
        let fonts = Fonts::faceplate();
        let s = many();
        let mut home = super::bento::Home::new();
        home.editing = true;
        home.arrange(&s.apps);
        let max = home.max_scroll();
        let tiles = Rect::new(0, violet::faceplate::px(super::bento::FIELD_Y), W as i32, H as i32);
        let still_at = |home: &mut super::bento::Home| {
            let mut canvas = Canvas::new(W, H);
            home.still = true;
            home.draw(&mut canvas, &fonts, &s, tiles);
            home.still = false;
            super::glide::Still { canvas, rects: home.rects(&s.apps) }
        };
        for by in [0.3f32, 1.7, 2.25, 6.1] {
            home.scroll = 0.0;
            let mut st = still_at(&mut home);
            let mut exact = 0.0f32;
            for _ in 0..30 {
                let was = home.scroll;
                exact = (exact + by).clamp(0.0, max);
                home.scroll = super::bento::snap_within(exact, max);
                let shift = violet::faceplate::px(home.scroll) - violet::faceplate::px(was);
                if shift != 0 {
                    super::shift_still(&mut st, shift, &mut home, &s, &fonts, tiles);
                }
            }
            assert!(home.scroll > 0.0);
            let fresh = still_at(&mut home);
            let at = tiles.y0 as usize * W;
            let differ = st.canvas.px[at..].iter().zip(&fresh.canvas.px[at..]).filter(|(a, b)| a != b).count();
            assert!(differ <= 64, "{by} pt a frame: {differ} pixels differ");
        }
    }

    /// The field passes under the band through the glass (round 4, the preview's `.os-soft`
    /// over the field): the rows under the band are blurred while it is there, and the plain
    /// ground exactly once it is below them (no step at the band's foot).
    #[test]
    fn the_pulled_field_passes_under_the_glass() {
        use std::sync::atomic::Ordering::Relaxed;
        use violet::{Canvas, Fonts, H, W};
        let _look = violet::faceplate::look::hold_worn();
        violet::faceplate::look::wear(violet::faceplate::look::Settings::default());
        let fonts = Fonts::faceplate();
        let mut s = state(0);
        s.now = None;
        s.wifi = ui::WifiStatus::Off;
        s.battery = -1;
        let mut home = super::bento::Home::new();
        home.arrange(&s.apps);
        let mut c = Canvas::new(W, H);
        let all = c.bounds();
        home.draw(&mut c, &fonts, &s, all);
        super::PULLING.store(true, Relaxed);
        let band = violet::faceplate::px(violet::faceplate::tokens::device::HANDSET.safe_top) as usize;
        let chassis = violet::faceplate::look().ground.chassis;
        let mut p = super::begin_pull(&mut c, &mut home, &s, &fonts);
        p.follow(14.0);
        let r = p.draw(&mut c, &mut home, &s, &fonts);
        let sharp: Vec<u32> = c.px[..band * W].to_vec();
        assert!(sharp.iter().any(|&x| x != chassis), "the field is under the band");
        let shown = super::glaze(&mut c, r, &home, &s);
        assert_eq!(shown.y0, 0);
        assert_ne!(&c.px[..band * W], &sharp[..], "blurred under the band");
        // below the band: the rows there are the ground, every pixel
        p.follow(70.0);
        for _ in 0..2 {
            let r = p.draw(&mut c, &mut home, &s, &fonts);
            super::glaze(&mut c, r, &home, &s);
        }
        assert!(c.px[..band * W].iter().all(|&x| x == chassis));
        drop(p);
        super::unblur(&mut c);
        super::PULLING.store(false, Relaxed);
    }

    /// Round 29: Community is installed, not the system's own: after the Store and Settings
    /// (os/shell.js's CORE leaves it out; the reference's home-dark: Store, Settings, then
    /// Community).
    #[test]
    fn community_comes_after_the_store_and_settings() {
        let _look = violet::faceplate::look::hold_worn();
        violet::faceplate::look::wear(violet::faceplate::look::Settings::default());
        let apps = ui::apps("community\tCommunity\nsettings\tSettings\nstore\tStore\nmusic\tMusic\nladybird\tBrowser\n");
        let names: Vec<&str> = apps.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["music", "store", "settings", "community", "ladybird"]);
    }

    /// Home's search field is in the tiles' own tone (the owner, 3 December), light and dark,
    /// not the field tone the applications keep.
    #[test]
    fn the_search_field_is_in_the_tiles_tone() {
        use violet::{Canvas, Fonts, W};
        let _look = violet::faceplate::look::hold_worn();
        for settings in [violet::faceplate::look::settings_from(&[]), violet::faceplate::look::settings_from(&[("appearance", "dark")])] {
            violet::faceplate::look::wear(settings);
            let fonts = Fonts::faceplate();
            let s = state(0);
            let mut home = super::bento::Home::new();
            home.arrange(&s.apps);
            home.searching = true;
            let mut c = Canvas::new(W, violet::H);
            let all = c.bounds();
            home.draw(&mut c, &fonts, &s, all);
            let field = super::bento::field();
            // inside the field's plate, clear of its words, and inside the first found tile
            let at = |x: i32, y: i32| c.px[y as usize * W + x as usize];
            let in_field = at(field.x1 - 40, field.y0 + 6);
            let tile_y = field.y1 + violet::faceplate::px(4.0) + 6;
            let in_tile = at(field.x0 + 6, tile_y + 4);
            assert_eq!(in_field, violet::faceplate::look().boxes.key);
            assert_eq!(in_field, in_tile);
        }
        violet::faceplate::look::wear(violet::faceplate::look::Settings::default());
    }

    #[test]
    fn grid_order() {
        let _look = violet::faceplate::look::hold_worn();
        violet::faceplate::look::wear(violet::faceplate::look::Settings::default());
        let apps = ui::apps("scorekeeper\tScorekeeper\nsettings\tSettings\nhome\tHome\nmusic\tMusic\nladybird\tLadybird\n");
        let names: Vec<&str> = apps.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["music", "settings", "ladybird", "scorekeeper"]);
        assert_eq!(apps[1].title, "Settings");
    }

    #[test]
    fn studio_starter_layout_matches_owner_spec() {
        let _look = violet::faceplate::look::hold_worn();
        violet::faceplate::look::wear(violet::faceplate::look::settings_from(&[("form", "studio")]));
        let apps = ui::apps("settings\tSettings\narcade\tArcade\nstore\tStore\nmissions\tMissions\n");
        let names: Vec<&str> = apps.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["missions", "store", "arcade", "settings"]);
        assert_eq!(ui::display_label(&apps[1]), "Apps");
        let cells = super::bento::pack(&apps, &std::collections::HashMap::new(), false);
        assert_eq!(cells[0], super::bento::Cell { column: 0, row: 0, width: 2, height: 2 });
        assert_eq!(cells[1], super::bento::Cell { column: 2, row: 0, width: 2, height: 2 });
        assert_eq!(cells[2], super::bento::Cell { column: 0, row: 2, width: 2, height: 2 });
        assert_eq!(cells[3], super::bento::Cell { column: 2, row: 2, width: 2, height: 2 });
        violet::faceplate::look::wear(violet::faceplate::look::Settings::default());
    }

    #[test]
    fn enter_and_leave_edit_clear_and_restore_agent_key_and_preserve_setup_scroll() {
        use violet::{Canvas, Fonts, Rect, H, W};
        let _look = violet::faceplate::look::hold_worn();
        violet::faceplate::look::wear(violet::faceplate::look::settings_from(&[
            ("form", "studio"),
            ("theme", "studio"),
            ("agentKey", "bar"),
        ]));
        let fonts = Fonts::faceplate();
        let mut s = many();
        let mut home = super::bento::Home::new();
        home.arrange_for(&s.apps, &s);
        let tiles = Rect::new(0, violet::faceplate::px(super::bento::FIELD_Y), W as i32, H as i32);

        // Render resting Home with the black `Ask Violet` bar at the bottom.
        let mut c = Canvas::new(W, H);
        let all = c.bounds();
        home.draw(&mut c, &fonts, &s, all);
        let bar_px = home.key_layout(&s).unwrap().key_rect();
        assert_eq!(
            c.get((bar_px.x0 + bar_px.x1) / 2, (bar_px.y0 + bar_px.y1) / 2),
            0xFF00_0000
        );

        // `enter_edit` clears `key::area()` before capturing edit mode's `Still` canvas.
        let mut stage = super::glide::Stage::default();
        let still = super::enter_edit(&mut c, &mut home, &s, &fonts, &mut stage, &[], tiles);
        assert!(home.editing);
        let mut edit_ref = Canvas::new(W, H);
        let edit_all = edit_ref.bounds();
        home.still = true;
        home.draw(&mut edit_ref, &fonts, &s, edit_all);
        home.still = false;
        let row_start = tiles.y0 as usize * W;
        assert_eq!(still.canvas.px[row_start..], edit_ref.px[row_start..], "edit still canvas must not contain Ask Violet pill/fade");

        // Edit frames place remove buttons above the first tiles, including in the
        // top margin outside the still canvas. Done must erase those tips at scroll=0.
        for i in 0..2 {
            let (x, y) = super::remove::middle(home.tile_rect(i).unwrap());
            super::remove::draw(&mut c, x, y, 1.0, 1.0, all);
        }
        let top_rows = tiles.y0 as usize * W;
        let mut rest_ref = Canvas::new(W, H);
        home.editing = false;
        home.draw(&mut rest_ref, &fonts, &s, all);
        assert_ne!(c.px[..top_rows], rest_ref.px[..top_rows], "badge tips must exercise the top margin");

        // `leave_edit` with the Done foot already retracted restores the resting `Ask Violet` bar.
        home.editing = false;
        home.foot.place(false);
        super::leave_edit(&mut c, &mut home, &s, &fonts, &still, tiles);
        assert_eq!(c.px[..top_rows], rest_ref.px[..top_rows], "Done must clear remove buttons above the first row");
        assert_eq!(
            c.get((bar_px.x0 + bar_px.x1) / 2, (bar_px.y0 + bar_px.y1) / 2),
            0xFF00_0000
        );

        // `arrange_for` keeps scroll inside `setup_clearance()` rather than truncating to `max_scroll()`,
        // and `max_scroll_for` does not double-count `key::room()` when setup is visible.
        s.setup = ui::Setup::Wifi;
        assert!(home.max_scroll_for(&s) < home.max_scroll(), "setup replaces agentKey (104 < 124) without double-counting");
        violet::faceplate::look::wear(violet::faceplate::look::settings_from(&[
            ("form", "studio"),
            ("theme", "studio"),
            ("agentKey", "off"),
        ]));
        home.arrange_for(&s.apps, &s);
        let max_with_setup = home.max_scroll_for(&s);
        assert!(max_with_setup > home.max_scroll());
        home.scroll = max_with_setup;
        home.arrange_for(&s.apps, &s);
        assert_eq!(home.scroll, max_with_setup);
    }

    #[test]
    fn frame_zero_pixels_are_identical_when_nonvisual_status_fields_are_deferred() {
        use violet::{Canvas, Fonts, W, H};
        let _look = violet::faceplate::look::hold_worn();
        violet::faceplate::look::wear(violet::faceplate::look::settings_from(&[("form", "studio")]));
        let fonts = Fonts::faceplate();
        let full = state(0);
        let mut deferred = full.clone();
        deferred.notice = Some("deferred notice".into());
        deferred.can_lock = true;
        deferred.charging = true;
        deferred.shield = ui::Shield { known: true, on: true, linked: true, warnings: 3 };
        let mut full_with_diffs = full.clone();
        full_with_diffs.notice = None;
        full_with_diffs.can_lock = false;
        full_with_diffs.charging = false;
        full_with_diffs.shield = ui::Shield::default();

        let mut home = super::bento::Home::new();
        home.arrange(&deferred.apps);
        let all = violet::Rect::new(0, 0, W as i32, H as i32);

        let mut c1 = Canvas::new(W, H);
        home.draw(&mut c1, &fonts, &full_with_diffs, all);
        let mut c2 = Canvas::new(W, H);
        home.draw(&mut c2, &fonts, &deferred, all);
        assert!(c1.px[..] == c2.px[..], "deferring non-visual status fields must produce identical frame-0 pixels");
        violet::faceplate::look::wear(violet::faceplate::look::Settings::default());
    }

    #[test]
    fn mac_offer_room_change_invalidates_drawn_layout_signature() {
        let _look = violet::faceplate::look::hold_worn();
        let _ = super::mac_offer::show(None);
        let _ = super::update_card::show(None);
        let _ = super::build::show(None);
        let mut s = state(0);
        let mut home = super::bento::Home::new();
        home.arrange(&s.apps);
        super::mark_layout_drawn(&home, &s);
        assert!(super::layout_matches_canvas(&home, &s));

        // Showing a mac_offer shifts grid_y even though home.cells is unchanged.
        let cells_before = home.cells.clone();
        let ready = super::mac_offer::Offer::parse_setting("app|ready|0|Pomodoro").unwrap();
        assert!(super::take_mac_offer(&mut home, &mut s, Some(ready)));
        assert_eq!(home.cells, cells_before, "grid cell coords stay identical while pixel grid_y shifts");
        assert!(!super::layout_matches_canvas(&home, &s), "drawn layout must be stale after mac_offer appears");
        assert!(!super::layout_matches_except_scroll(&home, &s));

        super::mark_layout_drawn(&home, &s);
        assert!(super::layout_matches_canvas(&home, &s));

        // Transitioning Ready (76 pt) -> Installing (86 pt) shifts grid_y by 10 pt.
        let installing = super::mac_offer::Offer::parse_setting("app|installing|20|Pomodoro").unwrap();
        assert!(super::take_mac_offer(&mut home, &mut s, Some(installing)));
        assert!(!super::layout_matches_canvas(&home, &s), "drawn layout must be stale after height growth");

        super::mark_layout_drawn(&home, &s);
        // Clearing mac_offer shifts grid_y back up by 90 pt.
        assert!(super::take_mac_offer(&mut home, &mut s, None));
        assert!(!super::layout_matches_canvas(&home, &s), "drawn layout must be stale after mac_offer clears");

        super::mark_layout_drawn(&home, &s);
        // Adding a new app invalidates layout signature even without banner changes.
        s.apps.push(ui::App { name: "pomodoro".into(), title: "Pomodoro".into() });
        home.arrange(&s.apps);
        assert!(!super::layout_matches_canvas(&home, &s));
    }

    #[test]
    fn filter_dismissed_offer_suppresses_inflight_poll_and_allows_new_offer() {
        let mut dismissed = Some((String::from("off-1"), String::from("Pomodoro"), std::time::Instant::now()));
        let mut same = super::mac_offer::Offer::parse_setting("app|installing|20|Pomodoro").unwrap();
        same.offer_id = "off-1".into();
        assert!(super::filter_dismissed_offer(Some(same), &mut dismissed).is_none());

        let mut newer = super::mac_offer::Offer::parse_setting("app|ready|0|Timer").unwrap();
        newer.offer_id = "off-2".into();
        let kept = super::filter_dismissed_offer(Some(newer), &mut dismissed);
        assert_eq!(kept.as_ref().map(|o| o.offer_id.as_str()), Some("off-2"));
        assert!(dismissed.is_none());
    }

    #[test]
    fn a_pressed_tile_stays_the_same_app_as_others_come_and_go() {
        let apps = |names: &[&str]| names.iter().map(|n| ui::App { name: n.to_string(), title: n.to_string() }).collect::<Vec<_>>();
        let (was, now) = (apps(&["missions", "a", "b"]), apps(&["missions", "new", "a"]));
        assert_eq!([0, 1, 2, ui::AGENT_KEY].map(|i| super::still_the_tile(i, &was, &now)), [Some(0), Some(2), None, Some(ui::AGENT_KEY)]);
    }

    #[test]
    fn a_card_that_just_slid_under_the_finger_is_not_pressed() {
        let t = std::time::Instant::now();
        let late = t + super::SLID_FOR;
        for i in [0, 7, ui::UPDATE, ui::MAC_OFFER, ui::MAC_OFFER_DISMISS, ui::BUILD] {
            assert!(super::slid_under(i, Some(t), None, t) && super::slid_under(i, Some(t), None, late - std::time::Duration::from_millis(1)));
            assert!(!super::slid_under(i, Some(t), None, late) && !super::slid_under(i, None, None, t));
        }
        // what stands over the tiles did not move
        for i in [ui::AGENT_KEY, ui::AGENT_MIC, ui::LOCK, ui::SETUP, super::bento::SEARCH, super::bento::ASK, super::bento::CLEAR] {
            assert!(!super::slid_under(i, Some(t), None, t));
            // but a sheet that closed by itself had its keys over it
            assert!(super::slid_under(i, None, Some(t), t) && !super::slid_under(i, None, Some(t), late));
        }
    }

    #[test]
    fn a_system_just_kept_is_not_shown_as_being_tried() {
        let offer = |setting: &str, id: &str| super::mac_offer::Offer { offer_id: id.into(), ..super::mac_offer::Offer::parse_setting(setting).unwrap() };
        assert!(super::still_trying(&offer("os|trying|100|Mine", "o1"), Some("o1")));
        assert!(!super::still_trying(&offer("os|trying|100|Mine", "o1"), None));
        assert!(!super::still_trying(&offer("os|trying|100|Mine", "o2"), Some("o1")));
        assert!(!super::still_trying(&offer("os|trying|100|Mine", ""), Some("")));
        assert!(!super::still_trying(&offer("os|ready|0|Mine", "o1"), Some("o1")), "offered anew");
    }

    #[test]
    fn disjoint_partial_redraw_in_top_edge_does_not_bake_blur_into_clean() {
        let _look = violet::faceplate::look::hold_worn();
        violet::faceplate::look::wear(violet::faceplate::look::Settings::default());
        let s = state(0);
        let mut home = super::bento::Home::new();
        home.scroll = 120.0;
        let mut c = violet::Canvas::new(violet::W, violet::H);
        // Paint a high-contrast sharp pattern in the top edge so blur visibly changes pixels.
        for y in 0..240 {
            for x in 0..violet::W {
                c.px[y * violet::W + x] = if (x / 8 + y / 8) % 2 == 0 { 0xFF10_1010 } else { 0xFFF0_F0F0 };
            }
        }
        let sharp_snapshot = c.px[..240 * violet::W].to_vec();
        let bounds = c.bounds();
        super::glaze(&mut c, bounds, &home, &s);

        // Simulate two disjoint partial redraws: one in the top-right blur band, one lower-left.
        // Without `unblur_if_touched`, `dirty = r_top_right.union(r_bottom_left)` spans the
        // untouched top-left blurred region and bakes blurred pixels into `EDGE.clean`.
        let r_top_right = violet::Rect::new(500, 10, 650, 90);
        let r_bottom_left = violet::Rect::new(20, 400, 200, 520);
        super::unblur_if_touched(&mut c, r_top_right);
        c.fill(r_top_right, 0xFF38_B2AC);
        super::unblur_if_touched(&mut c, r_bottom_left);
        c.fill(r_bottom_left, 0xFF38_B2AC);
        let dirty = r_top_right.union(r_bottom_left);
        super::glaze(&mut c, dirty, &home, &s);

        // Unblur for scroll: untouched top-left pixels (x=20..400, y=10..90) must remain 100% sharp!
        super::unblur(&mut c);
        for y in 10..90 {
            for x in 20..400 {
                let idx = y * violet::W + x;
                assert_eq!(c.px[idx], sharp_snapshot[idx], "top-edge pixel ({x},{y}) was corrupted by blur during disjoint partial redraw");
            }
        }
    }

    #[test]
    fn home_visual_snapshot_detects_sizes_names_badges_recent_games_and_look_diffs() {
        let _look = violet::faceplate::look::hold_worn();
        violet::faceplate::look::wear(violet::faceplate::look::settings_from(&[("form", "studio")]));
        let mut s = state(0);
        s.apps = vec![
            ui::App { name: "missions".into(), title: "Missions".into() },
            ui::App { name: "store".into(), title: "Store".into() },
            ui::App { name: "ladybird".into(), title: "Browser".into() },
        ];
        let mut home = super::bento::Home::new();
        home.layout = crate::edit::Layout::default();
        home.arrange(&s.apps);
        let base = super::HomeVisualSnapshot::of(&home, &s);
        assert!(!base.differs_from(&home, &s, false));

        // 1. Tile size change (while `s.apps` stays identical).
        home.layout.sizes.insert("ladybird".into(), super::bento::TileSize::Full);
        assert!(base.differs_from(&home, &s, false));
        home.layout.sizes.clear();

        // 2. Custom tile rename (`fp.names.*`) change (while `s.apps` stays identical).
        home.layout.names.insert("ladybird".into(), "Fast Web".into());
        assert!(base.differs_from(&home, &s, false));
        home.layout.names.clear();

        // 3. New badge / recent / Arcade games / index / look change.
        home.layout.new_apps.insert("ladybird".into());
        assert!(base.differs_from(&home, &s, false));
        home.layout.new_apps.clear();

        home.layout.recent.push("ladybird".into());
        assert!(base.differs_from(&home, &s, false));
        home.layout.recent.clear();

        home.layout.games.push("chess".into());
        assert!(base.differs_from(&home, &s, false));
        home.layout.games.clear();

        home.index = !home.index;
        assert!(base.differs_from(&home, &s, false));
        home.index = !home.index;

        assert!(base.differs_from(&home, &s, true));

        // 4. Custom rename publication invalidates both `pull::results_sig` and `pull::tiles_sig` and `LayoutSig`.
        super::mark_layout_drawn(&home, &s);
        let r_sig_before = super::pull::results_sig(&home, &s);
        let t_sig_before = super::pull::tiles_sig(&home, &s);
        home.layout.names.insert("ladybird".into(), "Web".into());
        home.layout.publish_names();
        assert_ne!(super::pull::results_sig(&home, &s), r_sig_before);
        assert_ne!(super::pull::tiles_sig(&home, &s), t_sig_before);
        assert!(!super::layout_matches_canvas(&home, &s));
    }

    #[test]
    fn deferred_layout_reload_flushes_when_normal_drag_ends_and_rearranges_tiles() {
        let _look = violet::faceplate::look::hold_worn();
        violet::faceplate::look::wear(violet::faceplate::look::settings_from(&[("form", "studio")]));
        // Notes is visible in Studio on both the phone (including Linux host tests)
        // and the Mac. Internal image apps such as Ladybird are filtered on phones.
        let installed = vec![
            ui::App { name: "missions".into(), title: "Missions".into() },
            ui::App { name: "store".into(), title: "Store".into() },
            ui::App { name: "notes".into(), title: "Notes".into() },
        ];
        let mut s = state(0);
        s.apps = installed.clone();
        let mut home = super::bento::Home::new();
        home.layout = crate::edit::Layout::default();
        home.arrange(&s.apps);
        let fonts = violet::Fonts::faceplate();
        let mut art = ui::Art::new();
        let mut landing = None;
        let mut stage = super::glide::Stage::default();

        // While dragging (`!editing, has_drag == true`), reload is deferred.
        assert!(super::should_defer_layout_reload(false, true));
        assert!(super::should_defer_layout_reload(true, false));
        // Once normal `TOUCH_UP` clears `drag` (`!editing, has_drag == false`), reload runs immediately.
        assert!(!super::should_defer_layout_reload(false, false));

        let mut synced = crate::edit::Layout::default();
        synced.sizes.insert("notes".into(), super::bento::TileSize::Full);
        let changed = super::apply_reloaded_layout(
            &mut home,
            &mut s,
            &installed,
            0,
            &mut art,
            &fonts,
            &mut landing,
            &mut stage,
            synced,
            true,
            &mut |layout, _| {
                layout.names.insert("notes".into(), "My Notes".into());
                layout.publish_names();
            },
        );
        assert!(changed);
        assert_eq!(home.layout.sizes.get("notes"), Some(&super::bento::TileSize::Half));
        assert_eq!(home.tile_rect(2).map(|r| r.width()), home.tile_rect(0).map(|r| r.width()));
        assert_eq!(crate::edit::renamed("notes").as_deref(), Some("My Notes"));
    }
}
