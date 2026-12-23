//! Host tests for the compositor (system/compositor), run by `make test-unit`:
//! the real scene rules, blits and composition code over arrays in place of
//! the framebuffer and the apps' surfaces. No files, ports or globals: every
//! test builds its own screen.
#![allow(dead_code)]

#[path = "../blit.rs"]
mod blit;
#[path = "../display.rs"]
mod display;
#[path = "../gate.rs"]
mod gate;
#[path = "../planes.rs"]
mod planes;
#[path = "../scene.rs"]
mod scene;
#[path = "../trusted.rs"]
mod trusted;
#[path = "../ui.rs"]
mod ui;
#[path = "../server.rs"]
mod server;
#[path = "../../../runtime/protocol.rs"]
mod protocol;
/// Display's requests (server.rs) over a fake board.
#[path = "server.rs"]
mod server_tests;

// protocol.rs's IPC and clock, which nothing here calls.
#[no_mangle]
extern "C" fn ipc_call(_slot: u32, _m: &mut protocol::Message) {}
#[no_mangle]
extern "C" fn ipc_receive(_slot: u32, _m: &mut protocol::Message) -> u32 {
    0
}
#[no_mangle]
extern "C" fn ipc_reply(_m: &mut protocol::Message) {}
#[no_mangle]
extern "C" fn ticks() -> u32 {
    0
}
#[no_mangle]
#[allow(non_upper_case_globals)]
static ticks_per_ms: u32 = 1000;
#[no_mangle]
extern "C" fn delay_ms(_ms: u32) {}
#[no_mangle]
extern "C" fn hold_cpu(_on: u32) {}

use display::{Compositor, Hardware, CLASSIC_H, CLASSIC_W, PIXELS, STATS_AT, TAIL_WORDS};
use scene::*;

/// A screen, sixteen built-in surfaces and a clock that advances `step`
/// ticks each time it is read (1000 ticks a millisecond).
struct Fake {
    screen: Vec<u32>,
    surfaces: Vec<Vec<u32>>,
    /// The Open Runtime's surface.
    open: Vec<u32>,
    /// Rows cleaned to memory.
    cleaned: Vec<(u32, u32)>,
    /// The Open Runtime's rows copied (true) and cleaned (false), in order.
    log: Vec<(bool, u32, u32)>,
    clock: u32,
    step: u32,
    rows_read: usize,
}

impl Fake {
    fn new() -> Fake {
        let mut seed = 0x1234_5678u32;
        let surfaces = (0..16)
            .map(|_| (0..CLASSIC_W * CLASSIC_H).map(|_| next(&mut seed)).collect())
            .collect();
        Fake { screen: vec![0xdead_0000; PIXELS + TAIL_WORDS], surfaces, open: vec![0; PIXELS], cleaned: Vec::new(), log: Vec::new(), clock: 0, step: 500, rows_read: 0 }
    }
    fn tail(&self) -> &[u32] {
        &self.screen[PIXELS..]
    }
}

impl Hardware for Fake {
    fn classic_row(&mut self, client: u32, y: usize, out: &mut [u32; CLASSIC_W]) {
        self.rows_read += 1;
        out.copy_from_slice(&self.surfaces[client as usize - 1][y * CLASSIC_W..(y + 1) * CLASSIC_W]);
    }
    fn scanout(&mut self) -> &mut [u32] {
        &mut self.screen
    }
    fn ticks(&mut self) -> u32 {
        self.clock = self.clock.wrapping_add(self.step);
        self.clock
    }
    fn ticks_per_ms(&mut self) -> u32 {
        1000
    }
    fn open_rows(&mut self, _buf: usize, r: Rect) {
        self.log.push((true, r.y0, r.y1));
        for y in r.y0..r.y1 {
            let (a, b) = ((y * W + r.x0) as usize, (y * W + r.x1) as usize);
            self.screen[a..b].copy_from_slice(&self.open[a..b]);
        }
    }
    fn clean(&mut self, y0: u32, y1: u32) {
        self.cleaned.push((y0, y1));
        self.log.push((false, y0, y1));
    }
}

/// The Open Runtime's surface is `surface` and it names `r` of it.
fn present(c: &mut Compositor, hw: &mut Fake, client: u32, surface: &[u32], r: Rect) -> Result<Rect, Refusal> {
    hw.open.copy_from_slice(surface);
    c.present_open(hw, client, r, 0)
}
fn compose(c: &mut Compositor, hw: &mut Fake, surface: &[u32]) {
    hw.open.copy_from_slice(surface);
    // The client handed this frame over (its surface 0).
    c.front.get_or_insert(0);
    c.compose_open(hw);
}

fn next(seed: &mut u32) -> u32 {
    *seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
    *seed ^ (*seed >> 15)
}

/// What the Display process did before it was the compositor: every pixel of
/// rows first..end three wide and four high.
fn old_display(screen: &mut [u32], surface: &[u32], first: usize, end: usize) {
    for y in first..end {
        for x in 0..240 {
            let color = surface[y * 240 + x];
            for dy in 0..4 {
                let pos = (4 * y + dy) * 720 + 3 * x;
                for dx in 0..3 {
                    screen[pos + dx] = color;
                }
            }
        }
    }
}

// ---- rectangles and damage ----

#[test]
fn rect_basics() {
    let a = Rect::new(10, 10, 20, 20);
    assert_eq!(a.area(), 100);
    assert!(Rect::new(5, 5, 5, 9).is_empty());
    assert_eq!(Rect::new(5, 5, 5, 9).area(), 0);
    assert_eq!(a.intersect(&Rect::new(15, 0, 30, 12)), Rect::new(15, 10, 20, 12));
    assert!(a.intersect(&Rect::new(20, 10, 30, 20)).is_empty());
    assert_eq!(a.bound(&Rect::new(0, 0, 0, 0)), a);
    assert_eq!(a.bound(&Rect::new(30, 5, 40, 12)), Rect::new(10, 5, 40, 20));
    // Sharing an edge counts as touching; a gap of one pixel does not.
    assert!(a.touches(&Rect::new(20, 10, 30, 20)));
    assert!(!a.touches(&Rect::new(21, 10, 30, 20)));
    assert!(a.contains(10, 10) && a.contains(19, 19));
    assert!(!a.contains(20, 10) && !a.contains(-1, 12) && !a.contains(12, -1));
}

#[test]
fn damage_covers_everything_added_and_stays_small() {
    let mut seed = 7u32;
    for round in 0..300 {
        let mut damage = Damage::new();
        // A coarse map of the screen: one cell for 8x8 pixels.
        let (cw, ch) = (W as usize / 8, H as usize / 8);
        let mut map = vec![false; cw * ch];
        for _ in 0..(1 + round % 40) {
            let x0 = next(&mut seed) % 90;
            let y0 = next(&mut seed) % 200;
            let w = 1 + next(&mut seed) % 12;
            let h = 1 + next(&mut seed) % 20;
            // Some rectangles hang over the screen's edge.
            let r = Rect::new(x0 * 8, y0 * 8, (x0 + w) * 8, (y0 + h) * 8);
            damage.add(r);
            let c = r.intersect(&SCREEN);
            for y in c.y0 / 8..c.y1 / 8 {
                for x in c.x0 / 8..c.x1 / 8 {
                    map[y as usize * cw + x as usize] = true;
                }
            }
        }
        let rects = damage.rects();
        assert!(rects.len() <= DAMAGE_RECTS);
        for (i, a) in rects.iter().enumerate() {
            assert!(!a.is_empty() && a.intersect(&SCREEN) == *a, "inside the screen: {a:?}");
            for b in &rects[i + 1..] {
                assert!(!a.touches(b), "{a:?} and {b:?} should be one");
            }
        }
        for y in 0..ch {
            for x in 0..cw {
                if map[y * cw + x] {
                    assert!(rects.iter().any(|r| r.contains(x as i32 * 8, y as i32 * 8)), "cell {x},{y} lost in round {round}");
                }
            }
        }
        assert!(damage.area() <= SCREEN.area());
    }
}

#[test]
fn damage_keeps_far_apart_changes_apart() {
    let mut d = Damage::new();
    d.add(Rect::new(0, 0, 720, 32)); // the band
    d.add(Rect::new(300, 1500, 420, 1560)); // a button near the bottom
    assert_eq!(d.rects().len(), 2);
    assert_eq!(d.area(), 720 * 32 + 120 * 60);
    // Not the 720 x 1560 a single bounding rectangle would redraw.
    let taken = d.take();
    assert!(d.is_empty() && taken.rects().len() == 2);
    // Empty and off-screen rectangles add nothing.
    d.add(Rect::new(5, 5, 5, 5));
    d.add(Rect::new(800, 0, 900, 10));
    assert!(d.is_empty());
}

// ---- the built-in apps' path, as the Display process runs it ----

#[test]
fn classic_present_matches_the_old_display_pixel_for_pixel() {
    let mut seed = 99u32;
    for client in [1u32, 2, 10, 14] {
        let mut hw = Fake::new();
        let mut c = Compositor::new();
        let mut want = hw.screen.clone();
        for _ in 0..12 {
            let first = next(&mut seed) % 400;
            let end = first + 1 + next(&mut seed) % (400 - first);
            let shown = c.present_classic(&mut hw, client, first, end).unwrap();
            assert_eq!(shown, Rect::new(0, 4 * first, 720, 4 * end));
            old_display(&mut want, &hw.surfaces[client as usize - 1].clone(), first as usize, end as usize);
            assert!(hw.screen[..PIXELS] == want[..PIXELS], "client {client} rows {first}..{end}");
        }
        // The whole surface.
        c.present_classic(&mut hw, client, 0, 400).unwrap();
        old_display(&mut want, &hw.surfaces[client as usize - 1].clone(), 0, 400);
        assert!(hw.screen[..PIXELS] == want[..PIXELS]);
    }
}

#[test]
fn classic_present_reads_each_source_row_once() {
    let mut hw = Fake::new();
    let mut c = Compositor::new();
    c.present_classic(&mut hw, 1, 100, 150).unwrap();
    assert_eq!(hw.rows_read, 50);
}

#[test]
fn classic_present_refuses_what_is_not_a_band_of_the_surface() {
    let mut hw = Fake::new();
    let mut c = Compositor::new();
    let before = hw.screen.clone();
    assert_eq!(c.present_classic(&mut hw, 1, 10, 10), Err(Refusal::Invalid));
    assert_eq!(c.present_classic(&mut hw, 1, 20, 10), Err(Refusal::Invalid));
    assert_eq!(c.present_classic(&mut hw, 1, 0, 401), Err(Refusal::Invalid));
    assert_eq!(c.present_classic(&mut hw, 0, 0, 10), Err(Refusal::NotFront));
    assert!(hw.screen == before, "a refused present drew");
    assert_eq!(c.budget.frames, 0);
}

#[test]
fn the_dirty_record_tells_the_viewer_which_rows_changed() {
    let mut hw = Fake::new();
    hw.screen[PIXELS..].fill(0);
    let mut c = Compositor::new();
    c.present_classic(&mut hw, 1, 10, 20).unwrap();
    assert_eq!(&hw.tail()[..4], &[0x5452_4944, 40, 80, 1]);
    // The viewer has not copied them yet: the next rows are merged in.
    c.present_classic(&mut hw, 1, 100, 110).unwrap();
    assert_eq!(&hw.tail()[..4], &[0x5452_4944, 40, 440, 2]);
    // The viewer caught up (it stores the sequence it copied in word 4).
    hw.screen[PIXELS + 4] = 2;
    c.present_classic(&mut hw, 1, 300, 301).unwrap();
    assert_eq!(&hw.tail()[..4], &[0x5452_4944, 1200, 1204, 3]);
    c.clear(&mut hw);
    assert_eq!(&hw.tail()[..4], &[0x5452_4944, 0, 1600, 4]);
    assert!(hw.screen[..PIXELS].iter().all(|&p| p == 0));
}

// ---- system rows are never a client's ----

fn full_surface(seed: &mut u32) -> Vec<u32> {
    (0..PIXELS).map(|_| next(seed) | 1).collect()
}

#[test]
fn no_submission_changes_a_band_row() {
    let mut seed = 5u32;
    let mut hw = Fake::new();
    let mut c = Compositor::new();
    const BAND: u32 = 32;
    c.scene.set_band(BAND);
    c.scene.set_front(9, 1, 1).unwrap();
    c.scene.damage.take();
    // The system draws its band.
    assert_eq!(c.system_fill(&mut hw, Rect::new(0, 0, W, BAND), 0xff0c_0a10), Rect::new(0, 0, W, BAND));
    let surface = full_surface(&mut seed);
    for _ in 0..200 {
        let x0 = next(&mut seed) % W;
        let y0 = next(&mut seed) % 120; // often inside or across the band
        let r = Rect::new(x0, y0, x0 + 1 + next(&mut seed) % (W - x0), y0 + 1 + next(&mut seed) % 200);
        match present(&mut c, &mut hw, 9, &surface, r) {
            Ok(shown) => {
                assert!(shown.y0 >= BAND && shown == r.intersect(&Rect::new(0, BAND, W, H)));
                for y in shown.y0..shown.y1 {
                    let (a, b) = ((y * W + shown.x0) as usize, (y * W + shown.x1) as usize);
                    assert!(hw.screen[a..b] == surface[a..b]);
                }
            }
            Err(e) => {
                assert_eq!(e, Refusal::SystemRows);
                assert!(r.y1 <= BAND);
            }
        }
        assert!(hw.screen[..(BAND * W) as usize].iter().all(|&p| p == 0xff0c_0a10), "a client drew on the band with {r:?}");
    }
    // The same for a built-in app's scaled surface: its first eight rows
    // would land on the band, and are not drawn.
    c.scene.set_front(1, 3, 4).unwrap();
    c.scene.damage.take();
    assert_eq!(c.present_classic(&mut hw, 1, 0, 8), Err(Refusal::SystemRows));
    assert_eq!(c.present_classic(&mut hw, 1, 0, 400).unwrap(), Rect::new(0, BAND, W, H));
    assert!(hw.screen[..(BAND * W) as usize].iter().all(|&p| p == 0xff0c_0a10));
    let mut want = vec![0; PIXELS];
    old_display(&mut want, &hw.surfaces[0], 0, 400);
    assert!(hw.screen[(BAND * W) as usize..PIXELS] == want[(BAND * W) as usize..]);
}

#[test]
fn nothing_is_shown_from_a_client_while_system_ui_covers_the_screen() {
    let mut seed = 11u32;
    let mut hw = Fake::new();
    let mut c = Compositor::new();
    c.scene.set_band(32);
    c.scene.set_front(9, 1, 1).unwrap();
    let surface = full_surface(&mut seed);
    compose(&mut c, &mut hw, &surface);
    assert!(hw.screen[(32 * W) as usize..PIXELS] == surface[(32 * W) as usize..]);

    // A prompt comes up: the system may draw anywhere, the client nowhere.
    c.scene.set_cover(true);
    compose(&mut c, &mut hw, &surface);
    assert_eq!(c.system_fill(&mut hw, Rect::new(40, 500, 680, 1100), 0xff22_2222), Rect::new(40, 500, 680, 1100));
    let covered = hw.screen[..PIXELS].to_vec();
    let other = full_surface(&mut seed);
    assert_eq!(present(&mut c, &mut hw, 9, &other, SCREEN), Err(Refusal::Covered));
    assert_eq!(present(&mut c, &mut hw, 9, &other, Rect::new(100, 600, 200, 700)), Err(Refusal::Covered));
    compose(&mut c, &mut hw, &other);
    assert!(hw.screen[..PIXELS] == covered[..], "a client drew over system UI");

    // It goes: the client's rows are damaged and drawn again from its surface.
    c.scene.set_cover(false);
    assert!(!c.scene.damage.is_empty());
    compose(&mut c, &mut hw, &other);
    assert!(hw.screen[(32 * W) as usize..PIXELS] == other[(32 * W) as usize..]);
    // Uncovered, the system has only its band again.
    assert_eq!(c.system_fill(&mut hw, Rect::new(40, 500, 680, 1100), 0xff22_2222), Rect::default());
    assert_eq!(c.system_fill(&mut hw, Rect::new(700, 10, 900, 100), 7), Rect::new(700, 10, 720, 32));
    assert!(hw.screen[(32 * W) as usize..PIXELS] == other[(32 * W) as usize..]);
}

#[test]
fn only_the_client_in_front_is_shown() {
    let mut seed = 3u32;
    let mut hw = Fake::new();
    let mut c = Compositor::new();
    let surface = full_surface(&mut seed);
    let before = hw.screen.clone();
    // No one is in front; then client 9 is, and client 3 is not.
    assert_eq!(present(&mut c, &mut hw, 9, &surface, SCREEN), Err(Refusal::NotFront));
    c.scene.set_front(9, 1, 1).unwrap();
    c.scene.damage.take();
    assert_eq!(present(&mut c, &mut hw, 3, &surface, SCREEN), Err(Refusal::NotFront));
    assert_eq!(present(&mut c, &mut hw, 0, &surface, SCREEN), Err(Refusal::NotFront));
    assert!(hw.screen == before);
    // A rectangle outside its surface is refused whole.
    assert_eq!(present(&mut c, &mut hw, 9, &surface, Rect::new(0, 0, 721, 10)), Err(Refusal::Invalid));
    assert_eq!(present(&mut c, &mut hw, 9, &surface, Rect::new(0, 1590, 10, 1601)), Err(Refusal::Invalid));
    assert!(hw.screen == before);
    assert!(present(&mut c, &mut hw, 9, &surface, SCREEN).is_ok());
    // A scale of nothing, or beyond MAX_SCALE, is no surface.
    assert_eq!(c.scene.set_front(4, 0, 4), Err(Refusal::Invalid));
    assert_eq!(c.scene.set_front(4, 3, 9), Err(Refusal::Invalid));
    // Coordinates chosen to overflow the bounds arithmetic are refused too.
    assert_eq!(present(&mut c, &mut hw, 9, &surface, Rect::new(0, 0, u32::MAX, 10)), Err(Refusal::Invalid));
    assert_eq!(present(&mut c, &mut hw, 9, &surface, Rect::new(0, 0, 10, 0x8000_0001)), Err(Refusal::Invalid));
    assert_eq!(c.scene.front(), 9);
    // With the screen off nothing is shown either.
    c.scene.set_power(false);
    assert_eq!(present(&mut c, &mut hw, 9, &surface, SCREEN), Err(Refusal::Off));
    assert!(c.scene.client_region().is_empty());
}

#[test]
fn the_open_runtimes_rows_reach_memory_band_by_band() {
    // The Open Runtime checked the beam just before it asked
    // (runtime/open/scanout.rs): each band of rows is cleaned to memory as
    // soon as it is copied, top down, so the copy stays ahead of the panel.
    let mut seed = 11u32;
    let mut hw = Fake::new();
    let mut c = Compositor::new();
    let surface = full_surface(&mut seed);
    c.scene.set_front(9, 1, 1).unwrap();
    c.scene.damage.take();
    present(&mut c, &mut hw, 9, &surface, Rect::new(40, 500, 680, 1337)).unwrap();
    let mut want = Vec::new();
    let mut y = 500;
    while y < 1337 {
        let end = (y + crate::display::OPEN_BAND).min(1337);
        want.push((true, y, end));
        want.push((false, y, end));
        y = end;
    }
    assert_eq!(hw.log, want);
    assert!(hw.screen[(500 * W + 40) as usize..(500 * W + 680) as usize] == surface[(500 * W + 40) as usize..(500 * W + 680) as usize]);
    // Nothing is cleaned twice (`finish` does not clean the rows again).
    assert_eq!(hw.cleaned.iter().map(|(a, b)| b - a).sum::<u32>(), 1337 - 500);
}

// ---- touches ----

#[test]
fn a_gesture_belongs_to_whoever_owned_the_rows_it_started_on() {
    let mut s = Scene::new();
    s.set_band(32);
    s.set_front(9, 1, 1).unwrap();
    // On the app: all of it goes to the app, even when it slides onto the band.
    assert_eq!(s.route(100, 500, true, false, false), Route::Client(9));
    assert_eq!(s.route(100, 10, true, false, false), Route::Client(9));
    assert_eq!(s.route(100, 10, false, false, false), Route::Client(9));
    // On the band: none of it reaches the app, even when it slides off.
    assert_eq!(s.route(100, 10, true, false, false), Route::System);
    assert_eq!(s.route(100, 500, true, false, false), Route::System);
    assert_eq!(s.route(100, 500, false, false, false), Route::System);
    // A lift with no finger down is nobody's.
    assert_eq!(s.route(0, 0, false, false, false), Route::Nowhere);
    // No app in front: the system (its app list) has the screen.
    s.set_front(0, 0, 0).unwrap();
    assert_eq!(s.route(100, 500, true, false, false), Route::System);
    assert_eq!(s.route(100, 500, false, false, false), Route::System);
}

#[test]
fn system_ui_takes_every_touch_and_never_the_tail_of_an_apps_gesture() {
    let mut s = Scene::new();
    s.set_band(32);
    s.set_front(9, 1, 1).unwrap();
    assert_eq!(s.route(300, 900, true, false, false), Route::Client(9));
    // A prompt appears under the finger: the app is told its gesture ended,
    // and the finger still down does not press the prompt's button.
    assert_eq!(s.set_cover(true), Some(9));
    assert_eq!(s.route(300, 900, true, false, false), Route::Nowhere);
    assert_eq!(s.route(300, 900, false, false, false), Route::Nowhere);
    // The next touch is the system's, wherever it lands.
    assert_eq!(s.route(300, 900, true, false, false), Route::System);
    // The prompt goes while the finger is down: the app does not get the lift.
    assert_eq!(s.set_cover(false), None);
    assert_eq!(s.route(300, 900, true, false, false), Route::System);
    assert_eq!(s.route(300, 900, false, false, false), Route::System);
    assert_eq!(s.route(300, 900, true, false, false), Route::Client(9));
    // Another app comes to the front under the finger.
    assert_eq!(s.set_front(3, 3, 4), Ok(Some(9)));
    assert_eq!(s.route(300, 900, true, false, false), Route::Nowhere);
    assert_eq!(s.route(300, 900, false, false, false), Route::Nowhere);
    assert_eq!(s.route(300, 900, true, false, false), Route::Client(3));
    // The screen goes off: the gesture is dropped, and the touch that wakes
    // the phone is the system's.
    s.set_power(false);
    assert_eq!(s.route(300, 900, true, false, false), Route::System);
}

#[test]
fn synthetic_touches_never_reach_system_ui() {
    let mut s = Scene::new();
    s.set_band(32);
    s.set_front(9, 1, 1).unwrap();
    // Every combination: who made it, where, and what is on screen.
    for trusted in [false, true] {
        for covered in [false, true] {
            for (x, y) in [(100, 10), (100, 500), (-5, 500), (100, 1600)] {
                s.set_cover(covered);
                let to = s.route(x, y, true, true, trusted);
                let expect = if trusted && !covered && (x, y) == (100, 500) { Route::Client(9) } else { Route::Nowhere };
                assert_eq!(to, expect, "trusted {trusted} covered {covered} at {x},{y}");
                assert_ne!(to, Route::System);
            }
        }
    }
    s.set_cover(false);
    // Not while a real finger is on system rows, and not with no app in front.
    assert_eq!(s.route(100, 10, true, false, false), Route::System);
    assert_eq!(s.route(100, 500, true, true, true), Route::Nowhere);
    assert_eq!(s.route(100, 10, false, false, false), Route::System);
    assert_eq!(s.route(100, 500, true, true, true), Route::Client(9));
    s.set_front(0, 0, 0).unwrap();
    assert_eq!(s.route(100, 500, true, true, true), Route::Nowhere);
    s.set_front(9, 1, 1).unwrap();
    s.set_power(false);
    assert_eq!(s.route(100, 500, true, true, true), Route::Nowhere);
}

// ---- the frame budget ----

#[test]
fn compositions_are_measured_against_the_budget() {
    let mut hw = Fake::new();
    hw.screen[PIXELS..].fill(0);
    let mut c = Compositor::new();
    // The fake clock moves 500 ticks a reading at 1000 a millisecond: a
    // composition reads it at its start and its end.
    c.present_classic(&mut hw, 1, 0, 100).unwrap();
    assert_eq!(c.budget.budget(), 8_000);
    assert_eq!((c.budget.frames, c.budget.over, c.budget.last), (1, 0, 500));
    hw.step = 9_000;
    c.present_classic(&mut hw, 1, 0, 400).unwrap();
    assert_eq!((c.budget.frames, c.budget.over, c.budget.last, c.budget.max), (2, 1, 9_000, 9_000));
    assert_eq!(c.budget.pixels, 720 * 400 + 720 * 1600);
    // Published after the frame for whoever measures (magic "CMPS").
    let stats = &hw.tail()[STATS_AT..STATS_AT + STATS_WORDS];
    assert_eq!(stats, &[0x5350_4d43, 1_000, 2, 1, 9_000, 9_000, 9_500, 1_406]);
    // The dirty record before it is untouched by it.
    assert_eq!(hw.tail()[0], 0x5452_4944);
    assert!(hw.tail()[5..STATS_AT].iter().all(|&w| w == 0));
    // Exactly the budget is within it; the counter may wrap during a frame.
    let mut b = Budget::new();
    b.record(u32::MAX - 3_999, 4_000, 1_000, 10);
    assert_eq!((b.last, b.over), (8_000, 0));
    b.record(0, 8_001, 1_000, 10);
    assert_eq!((b.last, b.over, b.max, b.total), (8_001, 1, 8_001, 16_001));
    b.record(0, u32::MAX, 1_000, 0);
    assert_eq!(b.total, u32::MAX);
}

#[test]
fn ticks_as_microseconds() {
    assert_eq!(ticks_us(13_000, 13_000), 1_000);
    assert_eq!(ticks_us(0, 13_000), 0);
    // QEMU's 62.5 MHz counter and the phone's 13 MHz one.
    assert_eq!(ticks_us(62_500 * 8, 62_500), 8_000);
    assert_eq!(ticks_us(6_500, 13_000), 500);
    // A rate not yet known (0) divides by nothing; a huge gap does not overflow.
    assert_eq!(ticks_us(5, 0), 5_000);
    assert_eq!(ticks_us(u32::MAX, 1), u32::MAX);
}

// ---- blits ----

#[test]
fn blits_match_the_plain_loops_at_every_length() {
    let mut seed = 21u32;
    for n in 0..200usize {
        let src: Vec<u32> = (0..n).map(|_| next(&mut seed)).collect();
        let (mut a, mut b) = (vec![1u32; n + 2], vec![1u32; n + 2]);
        blit::copy(&mut a[1..n + 1], &src);
        blit::plain::copy(&mut b[1..n + 1], &src);
        assert!(a == b && a[0] == 1 && a[n + 1] == 1, "copy {n}");
        blit::fill(&mut a[1..n + 1], 0xabcd_0000 + n as u32);
        blit::plain::fill(&mut b[1..n + 1], 0xabcd_0000 + n as u32);
        assert!(a == b && a[0] == 1 && a[n + 1] == 1, "fill {n}");
        let (mut a, mut b) = (vec![2u32; 3 * n + 2], vec![2u32; 3 * n + 2]);
        blit::widen3(&mut a[1..3 * n + 1], &src);
        blit::plain::widen3(&mut b[1..3 * n + 1], &src);
        assert!(a == b && a[0] == 2 && a[3 * n + 1] == 2, "widen3 {n}");
        for (i, p) in src.iter().enumerate() {
            assert_eq!(&a[1 + 3 * i..4 + 3 * i], &[*p; 3]);
        }
    }
    // The shorter side decides.
    let mut d = [0u32; 4];
    blit::copy(&mut d, &[1, 2, 3, 4, 5, 6]);
    assert_eq!(d, [1, 2, 3, 4]);
    blit::widen3(&mut d, &[9, 8, 7]);
    assert_eq!(d, [9, 9, 9, 4]);
}

// ---- locked: what Runtime refuses (gate.rs) ----

#[test]
fn locked_nothing_else_comes_to_the_front_or_changes_the_system() {
    use gate::*;
    const GET: u32 = 2;
    // runtime/protocol.rs: FOCUS, SAVE, RADIO, POWER, FILE_WRITE.
    let (focus, save, radio, power, file_write) = (3u32, 5u32, 7u32, 8u32, 23u32);
    for from_open in [false, true] {
        // The focus cannot move, whoever asks.
        assert!(locked_refuses(EXECUTE, OPEN, from_open));
        assert!(locked_refuses(EXECUTE, QUIT, from_open));
        // Reading is never refused, nor are files, sleep and wake, or the
        // radio switch (the launcher's one-shot restore and USB Wi-Fi jobs).
        for key in [OPEN, QUIT, INSTALL, REMOVE, radio, RELAY, PRESENT, MICROPHONE, focus, power] {
            assert!(!locked_refuses(GET, key, from_open));
        }
        for key in [power, save, file_write, focus, radio] {
            assert!(!locked_refuses(EXECUTE, key, from_open));
        }
    }
    // Anyone but the Open Runtime (whose lock screen it is) draws nothing,
    // makes no sound, listens to nothing, and installs, removes and relays
    // nothing; the Open Runtime's own requests go on.
    for key in [PRESENT, VOLUME, PLAYBACK, MICROPHONE, INSTALL, REMOVE, RELAY] {
        assert!(locked_refuses(EXECUTE, key, false), "key {key}");
        assert!(!locked_refuses(EXECUTE, key, true), "key {key}");
    }
}

#[test]
fn the_hardware_layer_is_allowed_only_on_the_clients_rows_while_nothing_covers_them() {
    use planes::open_layer_rows;
    let mut s = Scene::new();
    assert_eq!(open_layer_rows(&s, 7), None, "no one in front");
    s.set_front(7, 1, 1).unwrap();
    s.set_band(32);
    assert_eq!(open_layer_rows(&s, 7), Some(Rect::new(0, 32, W, H)));
    assert_eq!(open_layer_rows(&s, 0), None);
    assert_eq!(open_layer_rows(&s, 8), None, "another client's layer");
    s.set_cover(true);
    assert_eq!(open_layer_rows(&s, 7), None, "under system UI");
    s.set_cover(false);
    s.set_power(false);
    assert_eq!(open_layer_rows(&s, 7), None, "screen off");
    s.set_power(true);
    s.set_front(7, 3, 4).unwrap();
    assert_eq!(open_layer_rows(&s, 7), None, "a scaled client is copied");
    s.set_front(7, 1, 1).unwrap();
    s.set_band(H);
    assert_eq!(open_layer_rows(&s, 7), None, "no rows of its own");
}

/// DISP_OVL0 as the bootloader leaves it on the handset (read back over
/// USB, `moto-package display-status`, November 28, 2026): layer 0 showing
/// scanout, layer 1 on (the bootloader's own buffer, transparent), 2 and 3 off.
fn bootloader_engine() -> planes::Engine {
    planes::Engine {
        en: 1,
        roi: 1600 << 16 | 720,
        src_con: 0b0011,
        con0: 0x0000_21ff,
        srckey0: 0,
        size0: 1600 << 16 | 720,
        offset0: 0,
        pitch0: 2880,
        rdma0: 0x006d_0001,
        gmc0: 0x03ff_03ff,
        fifo0: 0x00c0_0000,
        addr: [0x7945_0000, 0x798c_e000, 0, 0],
    }
}

#[test]
fn without_the_m4u_confining_the_engine_display_never_writes_disp_ovl0() {
    // As set up on the phone: a table, a protect page, all four display ports translated.
    let (record, ports) = ([0x40ce_0000, 0x40cf_0000, 0xf], [1, 1, 1, 1]);
    assert!(planes::confined(record, ports));
    // The supervisor could not build or enable the table (it then maps
    // DISP_OVL0 read-only): no layer, the copy path.
    assert!(!planes::confined([0, 0, 0], ports), "no table");
    assert!(!planes::confined([0x40ce_0000, 0x40cf_0000, 0x7], ports), "a display port did not switch");
    assert!(!planes::confined([0x40ce_0000, 0, 0xf], ports), "no protect page");
    // Its record says so, but a port reads physical: still no layer.
    assert!(!planes::confined(record, [1, 1, 0, 1]));
}

#[test]
fn a_layer_an_earlier_display_left_on_over_the_surface_is_turned_off_at_start() {
    use planes::ovl;
    let (pa, bytes) = (0xc600_0000, 720 * 1600 * 4 + 4096);
    // As the bootloader leaves it: nothing to turn off, layer 3 is free.
    let e = bootloader_engine();
    assert_eq!(e.left_on(pa, bytes), 0);
    let (same, writes) = e.reclaim(pa, bytes);
    assert_eq!((same, writes.len), (e, 0));
    // After a restart of every process: layer 3 still shows the surface
    // (as read on the phone with the layer on), and would sit over the new
    // Display's lock screen. It goes, and is the one chosen again.
    let restarted = planes::Engine { src_con: 0b1011, addr: [0x7945_0000, 0x798c_e000, 0, 0xc601_6800], ..e };
    assert_eq!(restarted.left_on(pa, bytes), 0b1000);
    let (after, writes) = restarted.reclaim(pa, bytes);
    let w: Vec<_> = writes.iter().copied().collect();
    assert_eq!(w, vec![(ovl::SRC_CON, 0b0011), (ovl::rdma_ctrl(3), 0)], "SRC_CON first, the bootloader's layers kept");
    assert_eq!(after.free_layer(0x7945_0000, 720, 1600), Some(3));
    // Any layer on over the surface, the last byte included; never layer 0,
    // never the bootloader's own buffer or memory past the surface.
    let both = planes::Engine { src_con: 0b1111, addr: [pa, 0x798c_e000, pa + bytes - 4, pa], ..e };
    assert_eq!(both.left_on(pa, bytes), 0b1100);
    assert_eq!(both.reclaim(pa, bytes).0.src_con, 0b0011);
    let elsewhere = planes::Engine { src_con: 0b1111, addr: [0x7945_0000, 0x798c_e000, pa + bytes, pa - 4], ..e };
    assert_eq!(elsewhere.left_on(pa, bytes), 0);
    // A layer off is left alone, wherever its address points.
    assert_eq!(planes::Engine { addr: [0x7945_0000, 0x798c_e000, pa, pa], ..e }.left_on(pa, bytes), 0);
}

#[test]
fn the_layer_for_the_open_runtime_is_the_highest_free_one_and_never_layer_0() {
    use planes::ovl;
    let e = bootloader_engine();
    assert_eq!(e.free_layer(0x7945_0000, 720, 1600), Some(3));
    assert_eq!(planes::Engine { src_con: 0b1011, ..e }.free_layer(0x7945_0000, 720, 1600), Some(2));
    assert_eq!(planes::Engine { src_con: 0b1111, ..e }.free_layer(0x7945_0000, 720, 1600), None);
    // Anything unexpected: no layer, the copy as before.
    for bad in [
        planes::Engine { addr: [0x7946_0000, 0x798c_e000, 0, 0], ..e },
        planes::Engine { en: 0, ..e },
        planes::Engine { roi: 1280 << 16 | 720, ..e },
        planes::Engine { pitch0: 2944, ..e },
        planes::Engine { offset0: 4, ..e },
        planes::Engine { rdma0: 0, ..e },
    ] {
        assert_eq!(bad.free_layer(0x7945_0000, 720, 1600), None, "{bad:?}");
    }
    // On: layer 3 reads the surface from the band's end, opaque, in layer 0's format.
    let rows = Rect::new(0, 32, 720, 1600);
    let on = e.program(3, Some(rows), 0xc600_0000, e.src_con);
    let w: Vec<_> = on.iter().copied().collect();
    assert!(w.contains(&(ovl::addr(3), 0xc600_0000 + 32 * 2880)));
    assert!(w.contains(&(ovl::src_size(3), 1568 << 16 | 720)));
    assert!(w.contains(&(ovl::offset(3), 32 << 16)));
    assert!(w.contains(&(ovl::pitch(3), 2880)));
    assert!(w.contains(&(ovl::con(3), 0x20ff)), "not layer 0's format, or blended");
    assert!(w.contains(&(ovl::rdma_fifo(3), 0x00c0_0000)) && w.contains(&(ovl::rdma_ctrl(3), 0x006d_0001)));
    assert_eq!(*w.last().unwrap(), (ovl::SRC_CON, 0b1011), "enabled last, the other layers kept");
    let aen = planes::Engine { con0: 0x2000 | ovl::CON_AEN | 0xff, ..e }.program(3, Some(rows), 0xc600_0000, e.src_con);
    assert!(aen.iter().any(|&(r, v)| r == ovl::con(3) && v & ovl::CON_AEN == 0), "the layer must be opaque");
    // Off: disabled first, the other layers kept.
    let off: Vec<_> = e.program(3, None, 0, 0b1011).iter().copied().collect();
    assert_eq!(off, vec![(ovl::SRC_CON, 0b0011), (ovl::rdma_ctrl(3), 0)]);
    // Layer 0 (scanout) and layers past the fourth are never written.
    for n in [0, 4] {
        assert_eq!(e.program(n, Some(rows), 0xc600_0000, e.src_con).len, 0);
        assert_eq!(e.program(n, None, 0, e.src_con).len, 0);
    }
    for n in 1..4 {
        let regs: Vec<_> = e.program(n, Some(rows), 0xc600_0000, e.src_con).iter().map(|&(r, _)| r).collect();
        for r in regs {
            assert!(r == ovl::SRC_CON || !(r == ovl::con(0) || r == ovl::addr(0) || r == ovl::pitch(0) || r == ovl::rdma_ctrl(0) || r == ovl::src_size(0) || r == ovl::offset(0)));
        }
    }
}

#[test]
fn an_overlay_is_always_left_to_its_print() {
    // display-agent-5, and round 4's agent-4: the app's pixels under the liquid (at rest beside
    // the key as much as the agent's screen as its outline) are given back by the liquid's own
    // print with the liquid over them, never copied there bare a moment before (the panel showed
    // the app without the liquid: the flash). (Before round 4 an overlay at rest let the
    // composition copy under it; that case is gone.)
    let mut seed = 11u32;
    let mut hw = Fake::new();
    let mut c = Compositor::new();
    c.scene.set_band(32);
    c.scene.set_front(9, 1, 1).unwrap();
    c.scene.damage.take();
    let ov = Rect::new(200, 300, W, 1300);
    c.overlay = ov;
    for damage in [Rect::new(0, 32, W, H), Rect::new(0, 600, 400, 700)] {
        hw.screen[..PIXELS].fill(0xdead_0000);
        c.overlay_wanted = false;
        c.overlay_left = Rect::new(0, 0, 0, 0);
        let surface = full_surface(&mut seed);
        present(&mut c, &mut hw, 9, &surface, damage).unwrap();
        assert!(c.overlay_wanted, "its print is asked for at once");
        assert_eq!(c.overlay_left, damage.intersect(&ov), "what it left is what the print gives back");
        for (x, y) in [(100u32, 800u32), (199, 300), (300, 1400), (300, 299), (400, 800), (719, 300), (200, 1299), (250, 650), (100, 650)] {
            let at = (y * W + x) as usize;
            if ov.contains(x as i32, y as i32) {
                assert_eq!(hw.screen[at], 0xdead_0000, "left to the print at {x},{y}");
            } else if damage.contains(x as i32, y as i32) {
                assert_eq!(hw.screen[at], surface[at], "copied at {x},{y}");
            }
        }
    }
}

#[test]
fn a_print_starts_only_when_the_beam_will_not_catch_it_up() {
    // round 4 (agent-9): rows y0..y1 written top down reach the panel in one frame when the beam
    // next reaches y0 far enough behind the writer, or once it has left y1; never with the beam
    // on them, never just before it comes round from the blanking to row 0
    use display::{beam_fit, beam_need, BEAM_MARGIN};
    let (lines, line_ns) = (2900u32, 5_747u64);
    // a writer of 128 whole rows, 2 us each (faster than the beam's 5.7 us a line): no lead needed
    // past the margin
    let need = beam_need(line_ns, |_| 2_000, 128);
    assert_eq!(need, 2_000, "only its first row");
    assert_eq!(beam_fit(1700, lines, line_ns, 0, 128, need), None, "in the blanking, far from its end");
    assert_eq!(beam_fit(400, lines, line_ns, 450, 750, need), None, "above, 50 lines ahead");
    // on its rows (or within the margin above them): wait until it has left the last
    assert_eq!(beam_fit(60, lines, line_ns, 0, 128, need), Some(68 * line_ns));
    assert_eq!(beam_fit(450 - BEAM_MARGIN, lines, line_ns, 450, 750, need), Some((750 - 450 + BEAM_MARGIN) as u64 * line_ns));
    // about to come round to row 0 (10 lines): too close; it waits until the beam has passed 128
    assert_eq!(beam_fit(2890, lines, line_ns, 0, 128, need), Some((10 + 128) as u64 * line_ns));
    // a writer slower than the beam (8 us a row) needs the lead it loses over its 128 rows
    let slow = beam_need(line_ns, |_| 8_000, 128);
    assert!(slow > 127 * (8_000 - line_ns) && slow <= 128 * 8_000);
    let lead = (slow.div_ceil(line_ns) as u32) + BEAM_MARGIN;
    assert_eq!(beam_fit(2900 - lead, lines, line_ns, 0, 128, slow), None, "just enough lead");
    assert!(beam_fit(2900 - lead + 2, lines, line_ns, 0, 128, slow).is_some(), "not enough");
    // a whole-screen print of 12 ms: from the start of the blanking it stays ahead of the next
    // frame's beam; begun later in the blanking it would not, and waits for the next frame's
    let full = beam_need(line_ns, |_| 7_500, 1600);
    assert_eq!(beam_fit(1600, lines, line_ns, 0, 1600, full), None);
    assert_eq!(beam_fit(2800, lines, line_ns, 0, 1600, full), Some((100 + 1600) as u64 * line_ns));
    // one no moment could keep ahead of (20 ms) is let go once the beam is off its rows
    let never = beam_need(line_ns, |_| 12_500, 1600);
    assert_eq!(beam_fit(2000, lines, line_ns, 0, 1600, never), None);
    assert_eq!(beam_fit(800, lines, line_ns, 0, 1600, never), Some(800 * line_ns));
    // nothing to write: at once
    assert_eq!(beam_fit(60, lines, line_ns, 128, 128, 0), None);
}

#[test]
fn damage_subtract_preserves_band_and_partial_regions() {
    let mut d = Damage::new();
    d.add(SCREEN);
    d.subtract(Rect::new(0, 72, W, 1600));
    assert_eq!(d.rects(), &[Rect::new(0, 0, W, 72)]);
    d.add(Rect::new(0, 200, W, 600));
    d.subtract(Rect::new(0, 0, W, 72));
    assert_eq!(d.rects(), &[Rect::new(0, 200, W, 600)]);
    d.subtract(Rect::new(0, 300, W, 500));
    assert_eq!(d.rects(), &[Rect::new(0, 200, W, 300), Rect::new(0, 500, W, 600)]);
}

// (the opaque band's case: with the band over the app, Display prints it over the app's frame,
// so a sync with no frame yet draws nothing)
#[cfg(not(band_over_app))]
#[test]
fn double_buffered_scanout_stays_pixel_exact_across_partial_band_and_pending_flips() {
    struct DbBoard {
        fb: [Vec<u32>; 2],
        front: usize,
        back: usize,
        pending: Option<(usize, u32)>,
        dirty: bool,
        stale: [Damage; 2],
        open: [Vec<u32>; 2],
        clock: u32,
        now: u64,
        key_win: [u8; 4096],
    }
    impl DbBoard {
        fn new() -> Self {
            let mut s1 = Damage::new();
            s1.add(SCREEN);
            Self {
                fb: [vec![0; PIXELS + TAIL_WORDS], vec![0xdead_beef; PIXELS + TAIL_WORDS]],
                front: 0,
                back: 1,
                pending: None,
                dirty: false,
                stale: [Damage::new(), s1],
                open: [vec![0; PIXELS], vec![0; PIXELS]],
                clock: 0,
                now: 0,
                key_win: [0; 4096],
            }
        }
        fn vsync(&mut self, d: &mut server::Display) -> bool {
            let Some((buf, _)) = self.pending.take() else { return false };
            self.front = buf;
            self.back = 1 - buf;
            d.comp.flips = d.comp.flips.wrapping_add(1);
            d.tick(self);
            true
        }
        fn fill_open(&mut self, buf: usize, r: Rect, px: u32) {
            for y in r.y0..r.y1 {
                let row = (y * W) as usize;
                self.open[buf][row + r.x0 as usize..row + r.x1 as usize].fill(px);
            }
        }
        fn shown(&self) -> &[u32] {
            &self.fb[self.front][..PIXELS]
        }
    }
    impl Hardware for DbBoard {
        fn classic_row(&mut self, _: u32, _: usize, out: &mut [u32; CLASSIC_W]) {
            out.fill(0);
        }
        fn scanout(&mut self) -> &mut [u32] {
            &mut self.fb[self.back]
        }
        fn ticks(&mut self) -> u32 {
            self.clock
        }
        fn ticks_per_ms(&mut self) -> u32 {
            1000
        }
        fn open_rows(&mut self, buf: usize, r: Rect) {
            for y in r.y0..r.y1 {
                let a = (y * W + r.x0) as usize;
                let b = (y * W + r.x1) as usize;
                self.fb[self.back][a..b].copy_from_slice(&self.open[buf & 1][a..b]);
            }
        }
        fn scanout_double_buffered(&self) -> bool {
            true
        }
        fn scanout_ready(&self) -> bool {
            self.pending.is_none()
        }
        fn wait_scanout_ready(&mut self) {
            if let Some((buf, _)) = self.pending.take() {
                self.front = buf;
                self.back = 1 - buf;
            }
        }
        fn scanout_poll_late(&mut self) -> bool {
            let Some((buf, since)) = self.pending else { return false };
            if self.clock.wrapping_sub(since) < display::FLIP_LATE_MS * 1000 {
                return false;
            }
            self.pending = None;
            self.front = buf;
            self.back = 1 - buf;
            true
        }
        fn scanout_wrote(&mut self, r: Rect) {
            let r = r.intersect(&SCREEN);
            if r.is_empty() {
                return;
            }
            self.stale[self.back].subtract(r);
            self.stale[self.front].add(r);
            self.dirty = true;
        }
        fn scanout_commit(&mut self) {
            if !self.dirty || self.pending.is_some() {
                return;
            }
            let sync = self.stale[self.back].take();
            for p in sync.rects() {
                for y in p.y0..p.y1 {
                    let a = (y * W + p.x0) as usize;
                    let b = (y * W + p.x1) as usize;
                    let slice = self.fb[self.front][a..b].to_vec();
                    self.fb[self.back][a..b].copy_from_slice(&slice);
                }
            }
            self.dirty = false;
            self.pending = Some((self.back, self.clock));
        }
    }
    impl server::Board for DbBoard {
        fn now_ns(&mut self) -> u64 {
            self.now
        }
        fn ring_live(&mut self) -> bool {
            false
        }
        fn ring_next(&mut self) -> Option<(i32, i32, bool)> {
            None
        }
        fn sample(&mut self) -> Option<(i32, i32, bool)> {
            None
        }
        fn key_window(&mut self) -> &mut [u8] {
            &mut self.key_win
        }
        fn key_send(&mut self, len: usize) -> u32 {
            self.key_win[..len].fill(0);
            let info = server::vfsproto::KeyInfo {
                state: server::vfsproto::OPEN,
                pin_set: false,
                alnum: false,
                formatted: false,
                seal: 0,
                failures: 0,
                iterations: 0,
                wait: 0,
                salt: [0; 16],
                usb: false,
            };
            info.encode(&mut self.key_win[server::vfsproto::REPLY..server::vfsproto::REPLY + server::vfsproto::KEYINFO]);
            server::vfsproto::reply(&mut self.key_win, 0, 0, server::vfsproto::OPEN, server::vfsproto::KEYINFO, false);
            protocol::OK
        }
        fn kdf_iterations(&mut self) -> u32 {
            1
        }
    }

    let mut b = DbBoard::new();
    let mut d = server::Display::new();
    let open = server::OPEN;
    let mut sync = protocol::Message::new(protocol::EXECUTE, protocol::SCREEN_SYNC, protocol::SYNC_FOCUSED | protocol::SYNC_APP);
    sync.put_text(b"AppA");
    sync.data[24..28].copy_from_slice(&(0x8000_0000u32 | (10 * 60)).to_le_bytes());

    assert_eq!(d.call(&mut b, open, sync).op, protocol::OK);
    assert!(b.pending.is_some());
    assert!(b.vsync(&mut d));
    assert_eq!(b.front, 1);
    let band_a = b.shown()[..(trusted::BAND_H * W) as usize].to_vec();
    assert!(band_a.iter().any(|&p| p != 0), "status band drawn");

    // Frame 0: full app frame covering rows 0..1600 (band preserves 0..72 on commit).
    b.fill_open(0, SCREEN, 0xff11_2233);
    let mut show = protocol::Message::new(protocol::EXECUTE, protocol::SCREEN_SHOW, 0);
    show.arg = (H << 16) | W;
    show.data[0] = 0;
    let r = d.call(&mut b, open, show);
    assert_eq!(r.op, protocol::OK);
    assert_eq!(r.data[4], 1, "double_buffered flag advertised in SCREEN_SHOW");
    assert_eq!(r.data[1], 1, "back surface is free for pipelined draw once copied to scanout");
    assert!(b.pending.is_some());
    assert!(b.vsync(&mut d));
    assert_eq!(b.front, 0);
    assert_eq!(&b.shown()[..(trusted::BAND_H * W) as usize], band_a.as_slice(), "trusted band carried front to back");
    assert!(b.shown()[(72 * W) as usize..PIXELS].iter().all(|&p| p == 0xff11_2233));

    // Partial update (rows 200..600): back gets 0xff44_5566, rest carried from front; front still clean until VSync.
    b.fill_open(1, Rect::new(0, 200, W, 600), 0xff44_5566);
    let mut show1 = protocol::Message::new(protocol::EXECUTE, protocol::SCREEN_SHOW, 200 << 16);
    show1.arg = (600 << 16) | W;
    show1.data[0] = 1;
    let r1 = d.call(&mut b, open, show1);
    assert_eq!(r1.op, protocol::OK);
    assert_eq!(r1.data[1], 1, "copied partial frame leaves opposite Open surface free");
    assert!(b.pending.is_some());
    assert_eq!(b.shown()[200 * W as usize], 0xff11_2233, "front untouched while flip pending");

    // Second partial update (rows 800..1000) arriving mid-frame BEFORE VSync: deferred and throttles back surface until VSync drains it.
    b.fill_open(0, Rect::new(0, 800, W, 1000), 0xff77_8899);
    let mut show2 = protocol::Message::new(protocol::EXECUTE, protocol::SCREEN_SHOW, 800 << 16);
    show2.arg = (1000 << 16) | W;
    show2.data[0] = 0;
    let r2 = d.call(&mut b, open, show2);
    assert_eq!(r2.op, protocol::OK);
    assert_eq!(r2.data[1], 0, "queued uncopied Open frame throttles until VSync");
    assert!(b.vsync(&mut d), "first flip completes and chains deferred 800..1000 update");
    assert_eq!(b.shown()[200 * W as usize], 0xff44_5566);
    assert_eq!(b.shown()[800 * W as usize], 0xff11_2233, "deferred rows wait for their own VSync");
    assert_eq!(b.shown()[1500 * W as usize], 0xff11_2233);
    assert!(b.pending.is_some(), "deferred damage immediately armed for next VSync");
    let back_after = d.call(&mut b, open, protocol::Message::new(protocol::EXECUTE, protocol::SCREEN_BACK, 0));
    assert_eq!(back_after.data[1], 1, "VSync drained queued Open frame so back surface is immediately ready again");
    assert!(b.vsync(&mut d));
    assert_eq!(b.shown()[800 * W as usize], 0xff77_8899);
    assert_eq!(b.shown()[200 * W as usize], 0xff44_5566, "previously drawn rows carried front -> back");
    assert_eq!(b.shown()[1500 * W as usize], 0xff11_2233, "undamaged bottom rows carried front -> back");

    // Partial status band update (0..72) alone carries all app rows front -> back without tearing or starving Open's back surface.
    let mut sync2 = protocol::Message::new(protocol::EXECUTE, protocol::SCREEN_SYNC, protocol::SYNC_FOCUSED | protocol::SYNC_APP);
    sync2.put_text(b"Home");
    sync2.data[24..28].copy_from_slice(&(0x8000_0000u32 | (11 * 65)).to_le_bytes());
    assert_eq!(d.call(&mut b, open, sync2).op, protocol::OK);
    assert!(b.pending.is_some());
    let back_during_band = d.call(&mut b, open, protocol::Message::new(protocol::EXECUTE, protocol::SCREEN_BACK, 0));
    assert_eq!(back_during_band.data[1], 1, "band-only VSync flip must never starve Open's back surface");
    assert!(b.vsync(&mut d));
    assert!(b.shown()[..(trusted::BAND_H * W) as usize] != band_a, "Home status band updated");
    assert_eq!(b.shown()[200 * W as usize], 0xff44_5566, "band flip preserved 200..600");
    assert_eq!(b.shown()[800 * W as usize], 0xff77_8899, "band flip preserved 800..1000");
    assert_eq!(b.shown()[1500 * W as usize], 0xff11_2233, "band flip preserved bottom rows");
}

#[test]
fn multi_touch_routing_gating_and_security_isolation() {
    struct MtBoard {
        fb: Vec<u32>,
        now: u64,
        key_win: [u8; 4096],
        next: server::TouchSample,
    }
    impl MtBoard {
        fn new() -> Self {
            Self {
                fb: vec![0; PIXELS + TAIL_WORDS],
                now: 1_000_000_000,
                key_win: [0; 4096],
                next: server::TouchSample::default(),
            }
        }
        fn unpack_slots(r: &protocol::Message) -> Vec<(u8, i32, i32, bool, u8, u8)> {
            let n = (r.arg as usize & 0xff).min(protocol::TOUCH_SLOTS);
            let text = r.text();
            (0..n).map(|k| {
                let b = &text[k * 6..k * 6 + 6];
                (b[4], u16::from_le_bytes([b[0], b[1]]) as i32, u16::from_le_bytes([b[2], b[3]]) as i32, b[5] & 1 != 0, (b[5] >> 1) & 7, b[5] & 0xf0)
            }).collect()
        }
    }
    impl Hardware for MtBoard {
        fn classic_row(&mut self, _: u32, _: usize, _: &mut [u32; CLASSIC_W]) {}
        fn scanout(&mut self) -> &mut [u32] { &mut self.fb }
        fn ticks(&mut self) -> u32 { (self.now / 1000) as u32 }
        fn ticks_per_ms(&mut self) -> u32 { 1000 }
        fn open_rows(&mut self, _: usize, _: Rect) {}
        fn glyph(&self, _: u8) -> Option<[u8; 5]> { None }
    }
    impl server::Board for MtBoard {
        fn now_ns(&mut self) -> u64 { self.now }
        fn ring_live(&mut self) -> bool { false }
        fn ring_next(&mut self) -> Option<(i32, i32, bool)> { None }
        fn sample(&mut self) -> Option<(i32, i32, bool)> { Some((self.next.x, self.next.y, self.next.down)) }
        fn sample_multi(&mut self) -> Option<server::TouchSample> { Some(self.next) }
        fn key_window(&mut self) -> &mut [u8] { &mut self.key_win }
        fn key_send(&mut self, len: usize) -> u32 {
            self.key_win[..len].fill(0);
            let info = server::vfsproto::KeyInfo {
                state: server::vfsproto::OPEN,
                pin_set: false,
                alnum: false,
                formatted: false,
                seal: 0,
                failures: 0,
                iterations: 0,
                wait: 0,
                salt: [0; 16],
                usb: false,
            };
            info.encode(&mut self.key_win[server::vfsproto::REPLY..server::vfsproto::REPLY + server::vfsproto::KEYINFO]);
            server::vfsproto::reply(&mut self.key_win, 0, 0, server::vfsproto::OPEN, server::vfsproto::KEYINFO, false);
            protocol::OK
        }
        fn kdf_iterations(&mut self) -> u32 { 1 }
    }

    let mut hw = MtBoard::new();
    let mut d = server::Display::new();
    let open = server::OPEN;
    let sync = protocol::Message::new(protocol::EXECUTE, protocol::SCREEN_SYNC, protocol::SYNC_FOCUSED | protocol::SYNC_APP);
    assert_eq!(d.call(&mut hw, open, sync).op, protocol::OK);

    let touch_req = protocol::Message::new(protocol::EXECUTE, protocol::SCREEN_TOUCH, protocol::TOUCH_SAMPLE);
    let slots_req = protocol::Message::new(protocol::EXECUTE, protocol::SCREEN_TOUCH_SLOTS, 0);

    // 1. Single-finger touch: ST_MULTI stays 0 (zero extra IPCs), primary slot packed in byte 5.
    let mut slots = [server::TouchSlot::default(); protocol::TOUCH_SLOTS];
    slots[0] = server::TouchSlot { id: 3, x: 200, y: 600, ev: 1, p: 0x40, down: true };
    hw.next = server::TouchSample { x: 200, y: 600, down: true, any_down: true, primary_id: 3, count: 1, slots };
    let r1 = d.call(&mut hw, open, touch_req);
    assert_eq!(r1.arg, 1);
    assert_ne!(r1.value & protocol::ST_DOWN, 0);
    assert_eq!(r1.value & protocol::ST_MULTI, 0);
    assert_eq!(r1.data[5], 0x80 | 3);

    // 2. Second finger lands inside client region (and a band touch on id=4 is Dead, never leaked).
    slots[1] = server::TouchSlot { id: 5, x: 500, y: 900, ev: 1, p: 0x80, down: true };
    slots[2] = server::TouchSlot { id: 4, x: 300, y: 20, ev: 1, p: 0x20, down: true };
    hw.next = server::TouchSample { x: 200, y: 600, down: true, any_down: true, primary_id: 3, count: 3, slots };
    let r2 = d.call(&mut hw, open, touch_req);
    assert_ne!(r2.value & protocol::ST_MULTI, 0);
    let s2 = d.call(&mut hw, open, slots_req);
    assert_eq!(s2.value & protocol::ST_MULTI, 0, "SCREEN_TOUCH_SLOTS clears dirty bit");
    let got2 = MtBoard::unpack_slots(&s2);
    assert_eq!(got2, vec![(3, 200, 600, true, 1, 0x40), (5, 500, 900, true, 1, 0x80)]);

    // 3. Primary finger lifts while secondary survives (`2 -> 1`): ST_DOWN & ST_MULTI stay live for surviving slot 5.
    slots = [server::TouchSlot::default(); protocol::TOUCH_SLOTS];
    slots[0] = server::TouchSlot { id: 5, x: 540, y: 940, ev: 2, p: 0x80, down: true };
    slots[1] = server::TouchSlot { id: 3, x: 200, y: 600, ev: 4, p: 0, down: false };
    hw.next = server::TouchSample { x: 200, y: 600, down: false, any_down: true, primary_id: 0, count: 2, slots };
    let r3 = d.call(&mut hw, open, touch_req);
    assert_ne!(r3.value & protocol::ST_DOWN, 0, "any_down keeps ST_DOWN live");
    assert_ne!(r3.value & protocol::ST_MULTI, 0);
    assert_eq!(
        MtBoard::unpack_slots(&d.call(&mut hw, open, slots_req)),
        vec![(5, 540, 940, true, 2, 0x80), (3, 200, 600, false, 4, 0)]
    );

    // 4. Surviving finger moves, then lifts (`1 -> 0`): delivers clean release and resets latch.
    slots = [server::TouchSlot::default(); protocol::TOUCH_SLOTS];
    slots[0] = server::TouchSlot { id: 5, x: 580, y: 980, ev: 2, p: 0x80, down: true };
    hw.next = server::TouchSample { x: 200, y: 600, down: false, any_down: true, primary_id: 0, count: 1, slots };
    let r4 = d.call(&mut hw, open, touch_req);
    assert_ne!(r4.value & protocol::ST_MULTI, 0);
    assert_eq!(MtBoard::unpack_slots(&d.call(&mut hw, open, slots_req)), vec![(5, 580, 980, true, 2, 0x80)]);

    slots[0] = server::TouchSlot { id: 5, x: 580, y: 980, ev: 4, p: 0, down: false };
    hw.next = server::TouchSample { x: 200, y: 600, down: false, any_down: false, primary_id: 0, count: 1, slots };
    let r5 = d.call(&mut hw, open, touch_req);
    assert_eq!(r5.value & protocol::ST_DOWN, 0);
    assert_ne!(r5.value & protocol::ST_MULTI, 0);
    assert_eq!(MtBoard::unpack_slots(&d.call(&mut hw, open, slots_req)), vec![(5, 580, 980, false, 4, 0)]);

    // 5. Security: while covered by a prompt, zero contacts or flags leak to Open Runtime.
    let mut prompt = protocol::Message::new(protocol::EXECUTE, protocol::SCREEN_PROMPT, 1);
    prompt.arg = 42;
    prompt.put_text(b"Maps");
    assert_eq!(d.call(&mut hw, open, prompt).op, protocol::OK);
    slots[0] = server::TouchSlot { id: 0, x: 200, y: 700, ev: 1, p: 0x50, down: true };
    slots[1] = server::TouchSlot { id: 1, x: 400, y: 700, ev: 1, p: 0x50, down: true };
    hw.next = server::TouchSample { x: 200, y: 700, down: true, any_down: true, primary_id: 0, count: 2, slots };
    let rc = d.call(&mut hw, open, touch_req);
    assert_eq!(rc.arg, 0);
    assert_eq!(rc.value & (protocol::ST_DOWN | protocol::ST_MULTI), 0);
    assert_eq!(MtBoard::unpack_slots(&d.call(&mut hw, open, slots_req)), vec![]);
}

#[test]
fn fogona_irq_ring_primary_and_mt_delivery_without_polling_or_dup_down() {
    use std::collections::VecDeque;

    struct RingBoard {
        now: u64,
        screen: Vec<u32>,
        key_win: [u8; 4096],
        primary_q: VecDeque<(i32, i32, bool, u8)>,
        mt_q: VecDeque<server::TouchSample>,
        sample_calls: usize,
        liveness_sample: server::TouchSample,
    }
    impl RingBoard {
        fn new() -> Self {
            Self {
                now: 1_000_000_000,
                screen: vec![0; PIXELS + TAIL_WORDS],
                key_win: [0; 4096],
                primary_q: VecDeque::new(),
                mt_q: VecDeque::new(),
                sample_calls: 0,
                liveness_sample: server::TouchSample::default(),
            }
        }
        fn unpack_slots(m: &protocol::Message) -> Vec<(u8, i32, i32, bool)> {
            let n = (m.arg as usize & 0xff).min(protocol::TOUCH_SLOTS);
            let t = m.text();
            (0..n).map(|k| {
                let b = &t[k * 6..k * 6 + 6];
                (b[4], u16::from_le_bytes([b[0], b[1]]) as i32, u16::from_le_bytes([b[2], b[3]]) as i32, b[5] & 1 != 0)
            }).collect()
        }
    }
    impl Hardware for RingBoard {
        fn classic_row(&mut self, _: u32, _: usize, _: &mut [u32; CLASSIC_W]) {}
        fn scanout(&mut self) -> &mut [u32] { &mut self.screen }
        fn ticks(&mut self) -> u32 { 0 }
        fn ticks_per_ms(&mut self) -> u32 { 1000 }
        fn open_rows(&mut self, _: usize, _: Rect) {}
        fn glyph(&self, _: u8) -> Option<[u8; 5]> { None }
    }
    impl server::Board for RingBoard {
        fn now_ns(&mut self) -> u64 { self.now }
        fn ring_live(&mut self) -> bool { true }
        fn ring_next(&mut self) -> Option<(i32, i32, bool)> {
            self.primary_q.pop_front().map(|(x, y, d, _)| (x, y, d))
        }
        fn ring_next_meta(&mut self) -> Option<(i32, i32, bool, u8)> {
            self.primary_q.pop_front()
        }
        fn ring_mt_next(&mut self) -> Option<server::TouchSample> {
            self.mt_q.pop_front()
        }
        fn sample(&mut self) -> Option<(i32, i32, bool)> {
            self.sample_calls += 1;
            Some((self.liveness_sample.x, self.liveness_sample.y, self.liveness_sample.down))
        }
        fn sample_multi(&mut self) -> Option<server::TouchSample> {
            self.sample_calls += 1;
            Some(self.liveness_sample)
        }
        fn key_window(&mut self) -> &mut [u8] { &mut self.key_win }
        fn key_send(&mut self, len: usize) -> u32 {
            self.key_win[..len].fill(0);
            let info = server::vfsproto::KeyInfo {
                state: server::vfsproto::OPEN,
                pin_set: false, alnum: false, formatted: false, seal: 0,
                failures: 0, iterations: 0, wait: 0, salt: [0; 16], usb: false,
            };
            info.encode(&mut self.key_win[server::vfsproto::REPLY..server::vfsproto::REPLY + server::vfsproto::KEYINFO]);
            server::vfsproto::reply(&mut self.key_win, 0, 0, server::vfsproto::OPEN, server::vfsproto::KEYINFO, false);
            protocol::OK
        }
        fn kdf_iterations(&mut self) -> u32 { 1 }
    }

    let mut hw = RingBoard::new();
    let mut d = server::Display::new();
    let open = server::OPEN;
    let sync = protocol::Message::new(protocol::EXECUTE, protocol::SCREEN_SYNC, protocol::SYNC_FOCUSED | protocol::SYNC_APP);
    let rs = d.call(&mut hw, open, sync);
    assert_eq!(rs.op, protocol::OK);
    assert_ne!(rs.value & protocol::ST_RING, 0);

    // 1. Primary quick tap + 2-finger MT snapshot arrive via IRQ ring; TOUCH_SAMPLE does NOT call sample_multi().
    let mut slots = [server::TouchSlot::default(); protocol::TOUCH_SLOTS];
    slots[0] = server::TouchSlot { id: 1, x: 240, y: 800, ev: 1, p: 0x30, down: true };
    slots[1] = server::TouchSlot { id: 2, x: 520, y: 1100, ev: 1, p: 0x40, down: true };
    let ms = server::TouchSample { x: 240, y: 800, down: true, any_down: true, primary_id: 1, count: 2, slots };
    hw.primary_q.push_back((240, 800, true, 0x80 | 1));
    hw.mt_q.push_back(ms);
    hw.liveness_sample = ms;

    let touch_poll = protocol::Message::new(protocol::EXECUTE, protocol::SCREEN_TOUCH, protocol::TOUCH_SAMPLE);
    let slots_req = protocol::Message::new(protocol::EXECUTE, protocol::SCREEN_TOUCH_SLOTS, 0);
    let r1 = d.call(&mut hw, open, touch_poll);
    assert_eq!(r1.arg, 1, "primary report delivered from ring");
    assert_eq!(r1.data[5], 0x80 | 1, "primary slot metadata preserved through ring");
    assert_ne!(r1.value & protocol::ST_MULTI, 0, "MT ring sets ST_MULTI");
    assert_eq!(hw.sample_calls, 0, "ring activity suppresses redundant sample_multi()");
    assert_eq!(RingBoard::unpack_slots(&d.call(&mut hw, open, slots_req)), vec![(1, 240, 800, true), (2, 520, 1100, true)]);

    // 2. Subsequent 500 ms liveness TOUCH_SAMPLE with same held contact must NOT duplicate DOWN.
    let r2 = d.call(&mut hw, open, touch_poll);
    assert_eq!(hw.sample_calls, 1);
    assert_eq!(r2.arg, 0, "self.sampled was synced from ring so liveness poll emits no dup DOWN");

    // 3. While covered by a prompt, system_touches() drains and discards MT ring entries.
    let mut prompt = protocol::Message::new(protocol::EXECUTE, protocol::SCREEN_PROMPT, 1);
    prompt.arg = 9;
    prompt.put_text(b"Music");
    assert_eq!(d.call(&mut hw, open, prompt).op, protocol::OK);
    hw.primary_q.push_back((300, 900, true, 0x80));
    hw.mt_q.push_back(ms);
    assert!(!d.touch_arrived(&mut hw), "covered touch stays in Display");
    assert!(hw.primary_q.is_empty() && hw.mt_q.is_empty(), "covered tick drains both rings");
}

#[test]
fn fogona_zerocopy_dual_pipe_app_band_and_covered_transitions() {
    use scene::Damage;

    struct ZcBoard {
        fb: [Vec<u32>; 2],
        open: [Vec<u32>; 2],
        fb_front: usize,
        fb_back: usize,
        fb_pending: Option<(usize, u32)>,
        fb_dirty: bool,
        fb_stale: [Damage; 2],
        zc_hw_active: bool,
        zc_vig0_buf: usize,
        zc_target: Option<(Rect, usize)>,
        zc_dirty: bool,
        zc_pending: Option<(usize, u32)>,
        zc_flips: u32,
        open_rows_calls: usize,
        blit_open_calls: usize,
        fb_copy_calls: usize,
        cleaned_open: Vec<(usize, Rect)>,
        clock: u32,
        now: u64,
        key_win: [u8; 4096],
        next_tap: Option<(i32, i32, bool)>,
    }
    impl ZcBoard {
        fn new() -> Self {
            let mut s1 = Damage::new();
            s1.add(SCREEN);
            Self {
                fb: [vec![0; PIXELS + TAIL_WORDS], vec![0; PIXELS + TAIL_WORDS]],
                open: [vec![0; PIXELS], vec![0; PIXELS]],
                fb_front: 0,
                fb_back: 1,
                fb_pending: None,
                fb_dirty: false,
                fb_stale: [Damage::new(), s1],
                zc_hw_active: false,
                zc_vig0_buf: 0,
                zc_target: None,
                zc_dirty: false,
                zc_pending: None,
                zc_flips: 0,
                open_rows_calls: 0,
                blit_open_calls: 0,
                fb_copy_calls: 0,
                cleaned_open: Vec::new(),
                clock: 0,
                now: 1_000_000_000,
                key_win: [0; 4096],
                next_tap: None,
            }
        }
        fn fill_open(&mut self, buf: usize, r: Rect, px: u32) {
            for y in r.y0..r.y1 {
                let a = (y * W + r.x0) as usize;
                let b = (y * W + r.x1) as usize;
                self.open[buf & 1][a..b].fill(px);
            }
        }
        fn shown_pixel(&self, x: u32, y: u32) -> u32 {
            if self.zc_hw_active && y >= 72 {
                self.open[self.zc_vig0_buf & 1][(y * W + x) as usize]
            } else {
                self.fb[self.fb_front & 1][(y * W + x) as usize]
            }
        }
        fn vsync(&mut self, d: &mut server::Display) -> bool {
            let fb_done = self.fb_pending.take();
            let zc_done = self.zc_pending.take();
            if fb_done.is_none() && zc_done.is_none() {
                return false;
            }
            if let Some((buf, _)) = fb_done {
                self.fb_front = buf;
                self.fb_back = 1 - buf;
            }
            let mut comp_done = false;
            if let Some((open_buf, _)) = zc_done {
                if open_buf != 0xff {
                    self.zc_vig0_buf = open_buf & 1;
                    comp_done = d.comp.frame_done(self, false);
                }
                self.zc_flips += 1;
            }
            if !comp_done {
                d.comp.flips = d.comp.flips.wrapping_add(1);
            }
            d.tick(self);
            true
        }
    }
    impl Hardware for ZcBoard {
        fn classic_row(&mut self, _: u32, _: usize, _: &mut [u32; CLASSIC_W]) {}
        fn scanout(&mut self) -> &mut [u32] {
            &mut self.fb[self.fb_back & 1]
        }
        fn ticks(&mut self) -> u32 {
            self.clock
        }
        fn ticks_per_ms(&mut self) -> u32 {
            1000
        }
        fn open_rows(&mut self, buf: usize, r: Rect) {
            self.open_rows_calls += 1;
            let dst = self.fb_back & 1;
            for y in r.y0..r.y1 {
                let a = (y * W + r.x0) as usize;
                let b = (y * W + r.x1) as usize;
                self.fb[dst][a..b].copy_from_slice(&self.open[buf & 1][a..b]);
            }
        }
        fn blit_open(&mut self, buf: usize, r: Rect) -> bool {
            self.blit_open_calls += 1;
            let dst = self.fb_back & 1;
            for y in r.y0..r.y1 {
                let a = (y * W + r.x0) as usize;
                let b = (y * W + r.x1) as usize;
                self.fb[dst][a..b].copy_from_slice(&self.open[buf & 1][a..b]);
            }
            true
        }
        fn glyph(&self, c: u8) -> Option<[u8; 5]> {
            (c != b' ').then_some([0x7f; 5])
        }
        fn has_open_layer(&mut self) -> bool {
            true
        }
        fn open_layer_shadow_latched(&self) -> bool {
            true
        }
        fn open_layer(&mut self, rows: Option<Rect>, buf: usize) -> bool {
            match rows {
                Some(r) => {
                    let want = Some((r, buf & 1));
                    if !self.zc_hw_active || self.zc_target != want {
                        self.zc_target = want;
                        self.zc_dirty = true;
                    }
                    true
                }
                None => {
                    self.wait_scanout_ready();
                    if self.zc_hw_active || self.zc_target.is_some() {
                        self.zc_target = None;
                        self.zc_dirty = true;
                    }
                    true
                }
            }
        }
        fn clean_open(&mut self, buf: usize, r: Rect) {
            self.cleaned_open.push((buf & 1, r));
        }
        fn scanout_double_buffered(&self) -> bool {
            true
        }
        fn scanout_ready(&self) -> bool {
            self.fb_pending.is_none() && self.zc_pending.is_none()
        }
        fn wait_scanout_ready(&mut self) {
            if let Some((buf, _)) = self.fb_pending.take() {
                self.fb_front = buf;
                self.fb_back = 1 - buf;
            }
            if let Some((open_buf, _)) = self.zc_pending.take() {
                if open_buf != 0xff {
                    self.zc_vig0_buf = open_buf & 1;
                }
            }
        }
        fn scanout_wrote(&mut self, r: Rect) {
            let r = r.intersect(&SCREEN);
            if r.is_empty() {
                return;
            }
            self.fb_stale[self.fb_back & 1].subtract(r);
            self.fb_stale[self.fb_front & 1].add(r);
            self.fb_dirty = true;
        }
        fn scanout_commit(&mut self) {
            if self.fb_pending.is_some() || self.zc_pending.is_some() || (!self.fb_dirty && !self.zc_dirty) {
                return;
            }
            let (front, back) = (self.fb_front & 1, self.fb_back & 1);
            if let Some((rows, open_buf)) = self.zc_target {
                let fb_update = self.fb_dirty;
                if fb_update {
                    let band_rect = Rect::new(0, 0, W, rows.y0);
                    let mut band_sync = Damage::new();
                    for piece in self.fb_stale[back].rects() {
                        let hit = piece.intersect(&band_rect);
                        if !hit.is_empty() {
                            band_sync.add(hit);
                        }
                    }
                    self.fb_stale[back].subtract(band_rect);
                    for p in band_sync.rects() {
                        self.fb_copy_calls += 1;
                        for y in p.y0..p.y1 {
                            let a = (y * W + p.x0) as usize;
                            let b = (y * W + p.x1) as usize;
                            let slice = self.fb[front][a..b].to_vec();
                            self.fb[back][a..b].copy_from_slice(&slice);
                        }
                    }
                    self.fb_dirty = false;
                }
                let zc_update = self.zc_dirty;
                self.zc_dirty = false;
                if !self.zc_hw_active {
                    self.zc_hw_active = true;
                    self.zc_pending = Some((open_buf & 1, self.clock));
                    if fb_update {
                        self.fb_pending = Some((back, self.clock));
                    }
                } else {
                    if zc_update {
                        self.zc_pending = Some((open_buf & 1, self.clock));
                    }
                    if fb_update {
                        self.fb_pending = Some((back, self.clock));
                    }
                }
                return;
            }
            let fb_update = self.fb_dirty;
            if fb_update {
                let sync = self.fb_stale[back].take();
                for p in sync.rects() {
                    self.fb_copy_calls += 1;
                    for y in p.y0..p.y1 {
                        let a = (y * W + p.x0) as usize;
                        let b = (y * W + p.x1) as usize;
                        let slice = self.fb[front][a..b].to_vec();
                        self.fb[back][a..b].copy_from_slice(&slice);
                    }
                }
                self.fb_dirty = false;
            }
            self.zc_dirty = false;
            if self.zc_hw_active {
                self.zc_hw_active = false;
                if fb_update {
                    self.fb_pending = Some((back, self.clock));
                } else {
                    self.zc_pending = Some((0xff, self.clock));
                }
            } else if fb_update {
                self.fb_pending = Some((back, self.clock));
            }
        }
    }
    impl server::Board for ZcBoard {
        fn now_ns(&mut self) -> u64 { self.now }
        fn ring_live(&mut self) -> bool { false }
        fn ring_next(&mut self) -> Option<(i32, i32, bool)> { None }
        fn sample(&mut self) -> Option<(i32, i32, bool)> { self.next_tap }
        fn key_window(&mut self) -> &mut [u8] { &mut self.key_win }
        fn key_send(&mut self, len: usize) -> u32 {
            self.key_win[..len].fill(0);
            let info = server::vfsproto::KeyInfo {
                state: server::vfsproto::OPEN,
                pin_set: false, alnum: false, formatted: false, seal: 0,
                failures: 0, iterations: 0, wait: 0, salt: [0; 16], usb: false,
            };
            info.encode(&mut self.key_win[server::vfsproto::REPLY..server::vfsproto::REPLY + server::vfsproto::KEYINFO]);
            server::vfsproto::reply(&mut self.key_win, 0, 0, server::vfsproto::OPEN, server::vfsproto::KEYINFO, false);
            protocol::OK
        }
        fn kdf_iterations(&mut self) -> u32 { 1 }
    }

    let mut b = ZcBoard::new();
    let mut d = server::Display::new();
    let open = server::OPEN;
    let mut sync = protocol::Message::new(protocol::EXECUTE, protocol::SCREEN_SYNC, protocol::SYNC_FOCUSED | protocol::SYNC_APP);
    sync.put_text(b"Scroll");
    sync.data[24..28].copy_from_slice(&(0x8000_0000u32 | (10 * 60)).to_le_bytes());
    assert_eq!(d.call(&mut b, open, sync).op, protocol::OK);
    assert!(b.vsync(&mut d));
    let band_pixel = b.shown_pixel(5, 40);

    // 1. Frame 0 enters zero-copy dual-pipe mode with ZERO GPU blits / row copies.
    b.fill_open(0, SCREEN, 0xff11_2233);
    let mut show0 = protocol::Message::new(protocol::EXECUTE, protocol::SCREEN_SHOW, 0);
    show0.arg = (H << 16) | W;
    show0.data[0] = 0;
    let r0 = d.call(&mut b, open, show0);
    assert_eq!(r0.op, protocol::OK);
    assert_eq!(r0.data[2], 1, "hardware layer advertised");
    assert_eq!(r0.data[4], 1, "double_buffered advertised");
    assert!(b.vsync(&mut d));
    assert!(b.zc_hw_active, "dual-pipe VIG0+DMA0 active");
    assert_eq!(b.open_rows_calls, 0);
    assert_eq!(b.blit_open_calls, 0);
    assert_eq!(b.shown_pixel(360, 800), 0xff11_2233);
    assert_eq!(b.shown_pixel(5, 40), band_pixel, "DMA0 keeps the trusted band intact");

    // 2. Partial scroll (rows 200..1500) on buf 1: cleans ONLY dirty rows, 0 GPU blits, 0 DMA0 flips!
    b.cleaned_open.clear();
    let fb_copies_before = b.fb_copy_calls;
    let flips_before = d.comp.flips;
    b.fill_open(1, SCREEN, 0xff11_2233);
    b.fill_open(1, Rect::new(0, 200, W, 1500), 0xff44_5566);
    let mut show1 = protocol::Message::new(protocol::EXECUTE, protocol::SCREEN_SHOW, 200 << 16);
    show1.arg = (1500 << 16) | W;
    show1.data[0] = 1;
    let r1 = d.call(&mut b, open, show1);
    assert_eq!(r1.op, protocol::OK);
    assert_eq!(r1.data[1], 0, "buf 0 still scanned by VIG0 until VSync");
    assert!(b.zc_pending.is_some(), "VIG0 flip armed");
    assert!(b.fb_pending.is_none(), "DMA0 untouched when band 0..72 unchanged");
    assert_eq!(b.cleaned_open, vec![(1, Rect::new(0, 200, W, 1500))]);
    assert_eq!(b.open_rows_calls, 0);
    assert_eq!(b.blit_open_calls, 0);
    assert_eq!(b.fb_copy_calls, fb_copies_before);
    assert_eq!(b.shown_pixel(360, 800), 0xff11_2233, "old front intact before VSync");
    assert!(b.vsync(&mut d));
    assert_eq!(d.comp.flips, flips_before + 1, "single flip counted");
    assert_eq!(b.shown_pixel(360, 800), 0xff44_5566, "VIG0 flipped to buf 1 on VSync");
    let back1 = d.call(&mut b, open, protocol::Message::new(protocol::EXECUTE, protocol::SCREEN_BACK, 0));
    assert_eq!((back1.data[0], back1.data[1]), (0, 1), "buf 0 immediately free after VSync");

    // 3. Full-screen scroll (0..1600) on buf 0: atomic VIG0 + DMA0 flip on ONE VSync, 0 GPU blits!
    b.cleaned_open.clear();
    let flips_before2 = d.comp.flips;
    b.fill_open(0, SCREEN, 0xff77_8899);
    let mut show2 = protocol::Message::new(protocol::EXECUTE, protocol::SCREEN_SHOW, 0);
    show2.arg = (H << 16) | W;
    show2.data[0] = 0;
    assert_eq!(d.call(&mut b, open, show2).op, protocol::OK);
    assert_eq!(b.cleaned_open, vec![(0, Rect::new(0, 72, W, H))]);
    assert_eq!(b.open_rows_calls, 0);
    assert_eq!(b.blit_open_calls, 0);
    assert_eq!(b.fb_copy_calls, fb_copies_before);
    assert!(b.vsync(&mut d));
    assert_eq!(d.comp.flips, flips_before2 + 1, "dual VIG0+DMA0 flip counted once");
    assert_eq!(b.shown_pixel(360, 800), 0xff77_8899);
    assert_eq!(b.shown_pixel(5, 40), band_pixel, "DMA0 keeps the trusted band intact");

    // 4. Band-only update on DMA0 never starves OpenRT's back surface, and concurrent SHOW chains cleanly.
    let mut sync2 = protocol::Message::new(protocol::EXECUTE, protocol::SCREEN_SYNC, protocol::SYNC_FOCUSED | protocol::SYNC_APP);
    sync2.put_text(b"Scroll2");
    sync2.data[24..28].copy_from_slice(&(0x8000_0000u32 | (11 * 65)).to_le_bytes());
    assert_eq!(d.call(&mut b, open, sync2).op, protocol::OK);
    assert!(b.fb_pending.is_some() && b.zc_pending.is_none());
    let back_during_band = d.call(&mut b, open, protocol::Message::new(protocol::EXECUTE, protocol::SCREEN_BACK, 0));
    assert_eq!(back_during_band.data[1], 1, "DMA0-only band flip must not starve OpenRT");
    // Concurrent SHOW arrives before band VSync finishes: defers to next VSync cleanly.
    b.fill_open(1, SCREEN, 0xffaa_bbcc);
    let mut show3 = protocol::Message::new(protocol::EXECUTE, protocol::SCREEN_SHOW, 0);
    show3.arg = (H << 16) | W;
    show3.data[0] = 1;
    let r3 = d.call(&mut b, open, show3);
    assert_eq!(r3.op, protocol::OK);
    assert_eq!(r3.data[1], 0);
    assert!(b.vsync(&mut d), "VSync 1 completes DMA0 band flip and arms deferred buf 1");
    assert_eq!(b.shown_pixel(360, 800), 0xff77_8899, "deferred buf 1 waits for its own VSync");
    assert!(b.zc_pending.is_some(), "deferred buf 1 immediately armed for VSync 2");
    assert!(b.vsync(&mut d), "VSync 2 latches buf 1");
    assert_eq!(b.shown_pixel(360, 800), 0xffaa_bbcc);
    assert_eq!(b.blit_open_calls, 0, "entire steady-state scroll used 0 GPU blits");

    // 5. App -> Prompt (Covered) -> App cleanly exits and re-enters dual-pipe mode.
    let mut prompt = protocol::Message::new(protocol::EXECUTE, protocol::SCREEN_PROMPT, 1);
    prompt.arg = 77;
    prompt.put_text(b"Camera");
    assert_eq!(d.call(&mut b, open, prompt).op, protocol::OK);
    assert!(!b.zc_hw_active, "Covered prompt transitions back to single-pipe SCANOUT");
    assert_eq!(b.blit_open_calls, 1, "one background copy on layer->covered prompt transition");
    assert!(b.vsync(&mut d));
    assert_eq!(b.shown_pixel(10, 100), 0xffaa_bbcc, "copied app background surrounds prompt");
    assert_ne!(b.shown_pixel(360, trusted::PROMPT_Y + 40), 0xffaa_bbcc, "trusted prompt visible over app");
    // Dismiss prompt by tapping Deny (center of trusted::prompt_rect(DENY)) after QUIET_NS.
    let [bx, by, bw, bh] = trusted::prompt_rect(trusted::DENY);
    let (tx, ty) = ((bx + bw / 2) as i32, (by + bh / 2) as i32);
    b.now += 1_000_000_000;
    b.next_tap = Some((tx, ty, true));
    d.tick(&mut b);
    let _ = b.vsync(&mut d);
    b.now += 50_000_000;
    b.next_tap = Some((tx, ty, false));
    d.tick(&mut b);
    let _ = b.vsync(&mut d);
    assert!(b.zc_hw_active, "returning to Mode::App re-enables zero-copy dual-pipe mode");
    assert_eq!(b.shown_pixel(360, 800), 0xffaa_bbcc);
}

// ---- the band's status (Faceplate 7be4554: bars.js FpBand) ----

/// The band printed over white by `word` (runtime/open/trusted_ui.rs `band_status`).
fn band_over_white(word: u32, studio: bool) -> Fake {
    let mut hw = Fake::new();
    hw.screen[..(trusted::BAND_H * W) as usize].fill(0xffff_ffff);
    let ink = ui::band_ink(|_, _| 0xffff_ffff, 0);
    let mut pen = ui::Pen::new(&mut hw, Rect::new(0, 0, W, trusted::BAND_H));
    ui::paint_over(&mut pen, word, 0, &ui::VoiceRender::ZERO, ink, studio);
    hw
}
fn band_word(wifi: bool, cell: u32, percent: u32, words: u32) -> u32 {
    (1 << 31) | 46 | (wifi as u32) << 16 | 1 << 17 | percent << 18 | (cell & 7) << 25 | words
}
/// How many pixels of x0..x1 x y0..y1 are not white.
fn inked(hw: &Fake, x0: u32, x1: u32, y0: u32, y1: u32) -> usize {
    (y0..y1).flat_map(|y| (x0..x1).map(move |x| (x, y))).filter(|&(x, y)| hw.screen[(y * W + x) as usize] != 0xffff_ffff).count()
}

#[test]
fn the_band_status_bits_are_the_protocols() {
    assert_eq!((ui::ST_LTE, ui::ST_CHARGING, ui::ST_NO_SIM), (protocol::BAND_LTE, protocol::BAND_CHARGING, protocol::BAND_NO_SIM));
    // above the signal's three bits (25..28), below the valid bit
    assert_eq!((ui::ST_LTE | ui::ST_CHARGING | ui::ST_NO_SIM) & (7 << 25 | 1 << 31 | 0x7f << 18 | 3 << 16 | 0xffff), 0);
}

#[test]
fn lte_stands_after_the_bars_only_while_the_data_goes_over_the_mobile_network() {
    // owner-band-cell (e5e53c9) with Studio's battery 25 wide (9 Dec, the owner: "more sleek"):
    // the bars from 525 to 558, "LTE" from 566 to 602, the battery at 618
    let lte = band_over_white(band_word(false, 5, 91, ui::ST_LTE), true);
    assert!(inked(&lte, 568, 602, 20, 44) > 100, "LTE printed");
    assert!(inked(&lte, 525, 558, 22, 42) > 300, "the four bars");
    assert_eq!(inked(&lte, 478, 525, 0, 64), 0, "nothing left of the bars");
    let bars_only = band_over_white(band_word(false, 5, 91, 0), true);
    assert_eq!(inked(&bars_only, 525, 558, 0, 64), 0, "without LTE the bars move to its place");
    assert!(inked(&bars_only, 569, 602, 22, 42) > 300, "the bars end 8 left of the battery");
    // the bars stand on row 42, the tallest 20 high, each 6 wide, crisp at whole logical px
    assert_eq!(lte.screen[(41 * W + 554) as usize], ui::STUDIO_INK);
    assert_eq!(lte.screen[(42 * W + 554) as usize], 0xffff_ffff);
    assert_eq!(lte.screen[(30 * W + 525) as usize], 0xffff_ffff);
    assert_eq!(lte.screen[(30 * W + 551) as usize], 0xffff_ffff);
}

#[test]
fn unlit_bars_are_a_quarter_of_the_ink() {
    let one = band_over_white(band_word(false, 2, 50, ui::ST_LTE), true);
    let lit = one.screen[(38 * W + 528) as usize] & 0xff;
    let ghost = one.screen[(38 * W + 554) as usize] & 0xff;
    assert_eq!(lit, 0x0f);
    assert!((185..=200).contains(&ghost), "ghost {ghost}");
}

#[test]
fn no_sim_is_said_in_words_where_the_bars_stand_and_wifi_stands_beside_it() {
    let w = band_over_white(band_word(true, 0, 45, ui::ST_NO_SIM), true);
    // "No SIM" ends 8 left of Wi-Fi (574..604), in the ink at 56 %: no pixel of it darker than that
    assert!(inked(&w, 486, 558, 20, 44) > 150, "No SIM printed");
    let darkest = (20..44).flat_map(|y| (486..558).map(move |x| (x, y))).map(|(x, y)| w.screen[(y * W + x) as usize] & 0xff).min().unwrap();
    assert!((105..=125).contains(&darkest), "the words at 56 %: {darkest}");
    assert!(inked(&w, 574, 604, 22, 44) > 100, "Wi-Fi's arcs");
    // no bars even with a signal in the cell bits (the words win): nothing in the full ink
    let w = band_over_white(band_word(false, 5, 45, ui::ST_NO_SIM), true);
    let darkest = (0..64).flat_map(|y| (440..604).map(move |x| (x, y))).map(|(x, y)| w.screen[(y * W + x) as usize] & 0xff).min().unwrap();
    assert!(darkest >= 105, "no bar: {darkest}");
}

#[test]
fn a_low_battery_fills_in_the_red_and_a_charging_one_shows_its_bolt() {
    let red = 0xffb8_402f;
    // (Studio's battery, 25 wide whatever the figure: ui::battery_box_in)
    let at = ui::battery_box_in(ui::LOW, false, true).0 as u32 + 2;
    let low = band_over_white(band_word(false, 0, ui::LOW, 0), true);
    assert_eq!(low.screen[(32 * W + at) as usize], red, "15 % fills in red");
    let ok = band_over_white(band_word(false, 0, ui::LOW + 1, 0), true);
    assert_eq!(ok.screen[(32 * W + at) as usize], ui::STUDIO_INK, "16 % in the ink");
    // (9 Dec, the owner: charging shows the charging icon only, not the percentage) the bolt alone,
    // in the middle of the pill, in the number's white; no figures beside it
    let bolt = band_over_white(band_word(false, 0, 45, ui::ST_CHARGING), true);
    let (left, _, w, _) = ui::battery_box_in(45, true, true);
    let mid = (left + w / 2.0).round() as u32;
    let white = |hw: &Fake, x0: u32, x1: u32| (26..40).flat_map(|y| (x0..x1).map(move |x| (x, y))).filter(|&(x, y)| hw.screen[(y * W + x) as usize] == 0xffff_ffff).count();
    assert!(white(&bolt, mid - 6, mid + 6) > 12, "the bolt in the middle");
    let edge = left.round() as u32;
    assert_eq!(white(&bolt, edge + 2, mid - 8) + white(&bolt, mid + 8, edge + w as u32 - 2), 0, "no figures while it charges");
}

/// (9 Dec, faceplate e5e53c9: owner-band-cell, owner-band-nosim) the pill is as wide as its
/// figure and 4 each side, never under 28, its right end where it stands: two figures 28, three
/// wider, the bolt alone 28.
#[test]
fn the_battery_is_as_wide_as_its_figure_and_room_each_side() {
    let (x, _, w, _) = ui::battery_box(91, false);
    assert_eq!((x, w), (612.0, 56.0), "owner-band-cell: 306, 28 wide");
    // charging: the bolt alone, so the least pill (owner-band-nosim, 9 Dec b81749f)
    let (x, _, w, _) = ui::battery_box(45, true);
    assert!((w - 56.0).abs() < 0.01 && (x + w - 668.0).abs() < 0.01, "charging: 28 wide: {x} {w}");
    let (x, _, w, _) = ui::battery_box(100, false);
    assert!(w > 56.0 && x + w == 668.0, "three figures: {w}");
    let (_, _, w, _) = ui::battery_box(7, false);
    assert_eq!(w, 56.0, "never under 28");
}

#[test]
fn studio_s_battery_is_round_at_its_ends_and_its_number_white() {
    let (x, y, _, h) = ui::BATTERY;
    let studio = band_over_white(band_word(false, 0, 91, 0), true);
    let old = band_over_white(band_word(false, 0, 91, 0), false);
    // one px in from the corner: inside the old look's corner of 6, outside Studio's of 12
    assert_ne!(old.screen[((y + 2) * W + x + 2) as usize], 0xffff_ffff);
    assert_eq!(studio.screen[((y + 2) * W + x + 2) as usize], 0xffff_ffff);
    let whites = |hw: &Fake| (y..y + h).flat_map(|r| (x..x + 48).map(move |c| (c, r))).filter(|&(c, r)| hw.screen[(r * W + c) as usize] == 0xffff_ffff).count();
    assert!(whites(&studio) > whites(&old) + 40, "the figures in white");
}

// ---- the system's questions (Faceplate 7be4554: os/system.js `allow`) ----

#[test]
fn every_question_is_a_sentence_as_the_design_asks_it() {
    use trusted::*;
    for (cap, words) in [
        (CAP_LOCATION, "use where you are"),
        (CAP_USB_SERIAL, "read and write the serial port"),
        (CAP_NET, "use the internet"),
        (CAP_MIC, "use the microphone"),
        (CAP_CAMERA, "use the camera"),
        (CAP_BLUETOOTH, "use Bluetooth"),
        (CAP_INSTALL_APPS, "install apps"),
        (CAP_JIT, "run code it writes"),
        (CAP_LLM, "use the paired agent"),
    ] {
        assert_eq!(cap_words(cap), Some(words));
    }
    // no word in capitals, in any question the trusted UI asks
    for bit in 0..32 {
        if let Some(w) = cap_words(1 << bit) {
            assert!(w.split(' ').all(|word| word.len() < 2 || word.bytes().any(|b| b.is_ascii_lowercase())), "{w}");
            assert!(w.as_bytes()[0].is_ascii_lowercase(), "{w}: it follows \"Allow Compass to\"");
        }
    }
}

#[test]
fn credential_migration_words_fit_the_classic_prompt() {
    let words = trusted::cap_words(trusted::CAP_CREDENTIAL_MIGRATION).unwrap();
    assert_eq!(words, "keep protected data when updated");
    // Classic prompt uses 6-pixel advance at scale 3, with a 628-pixel panel.
    assert!(words.len() * 6 * 3 <= 628);
}

/// (9 Dec) In Studio a pairing prompt is the Allow card (Faceplate owner-pair): Pair is tapped
/// where Allow is (40, 1300, 640 x 126) and Cancel where Don't allow is (1434); the keys of the
/// old pairing card (24, 1312 and 1448, 672 wide) are no keys at their edges any more.
#[test]
fn in_studio_a_pairing_is_answered_on_the_allow_card_s_keys() {
    use trusted::*;
    assert_eq!(studio_rect(ALLOW), [40, 1300, 640, 126]);
    assert_eq!(studio_rect(DENY), [40, 1434, 640, 126]);
    let answer = |x: i32, y: i32| {
        let mut ui = Ui::new();
        ui.studio = true;
        assert!(ui.ask(Ask::pair(7, b"Braun LE 1", b"482913", PAIR_NUMERIC)));
        ui.arm(0, false);
        let t = QUIET_NS + 1;
        ui.touch(x, y, true, t);
        ui.touch(x, y, false, t + 50_000_000);
        ui.answer
    };
    assert_eq!(answer(360, 1363), Some((7, true)), "Pair");
    assert_eq!(answer(60, 1310), Some((7, true)), "Pair, near its corner");
    assert_eq!(answer(360, 1497), Some((7, false)), "Cancel");
    assert_eq!(answer(670, 1550), Some((7, false)), "Cancel, near its corner");
    // beside the keys, in the card's margin (the old pairing keys reached there)
    assert_eq!(answer(30, 1363), None);
    assert_eq!(answer(690, 1497), None);
    assert_eq!(answer(360, 1430), None, "between the keys");
}

#[test]
fn in_studio_the_screenshots_keys_are_where_its_card_draws_them() {
    use trusted::*;
    for b in [ALLOW, DENY] {
        let [x, y, w, h] = studio_rect(b);
        assert_eq!(snapshot_hit((x + w / 2) as i32, (y + h / 2) as i32, true), Some(b));
        let [x, y, w, h] = snapshot_rect(b);
        assert_eq!(snapshot_hit((x + w / 2) as i32, (y + h / 2) as i32, false), Some(b));
    }
    // the old look's Share is not a key of Studio's card
    let [x, y, w, h] = snapshot_rect(ALLOW);
    assert_eq!(snapshot_hit((x + w / 2) as i32, (y + h / 2) as i32, true), None);
}

#[test]
fn closing_mask_matches_the_full_painter() {
    let mut hw = Fake::new();
    let mut d = ui::Droplet::new();
    d.tone = 0xffdc_caff;
    for way in [0.0, -0.04, -0.128, -0.29, -0.51, -0.819, -0.98] {
        d.track(way, false);
        let o = d.outline();
        hw.screen[..PIXELS].fill(0);
        let mut pen = ui::Pen::new(&mut hw, SCREEN);
        ui::paint_droplet(&mut pen, &d, &o, None, false, true);
        for y in trusted::BAND_H..H {
            let mut row = [0xdead_beef; W as usize];
            ui::side_mask(&mut row, 0, y, &d, &o);
            let at = (y * W) as usize;
            assert!(row == hw.screen[at..at + W as usize], "way={way} row={y}");
        }
    }
}

#[test]
fn alpha_overlay_porter_duff_and_head_fade() {
    let mut hw = Fake::new();
    // Transparent DMA0 canvas (`0x0000_0000` background).
    hw.screen[..PIXELS].fill(0x0000_0000);
    // White clock/status ink over dark background (status bit 31 active + 85% battery + Wi-Fi).
    let status = 0x8000_0000u32 | (1 << 16) | (1 << 17) | (85 << 18) | (10 * 60 + 25);
    let mut pen = ui::Pen::new(&mut hw, Rect::new(0, 0, W, trusted::BAND_H));
    ui::paint_over(&mut pen, status, 0, &ui::VoiceRender::ZERO, ui::LIGHT_INK, false);
    // Background pixel between glyphs must remain fully transparent so VIG0 shows through.
    assert_eq!(hw.screen[(40 * W + 394) as usize], 0x0000_0000);
    // Notice battery soft outline and anti-aliased glyph pixels carry real alpha in bits 31:24.
    let mut saw_semi = false;
    let mut saw_opaque = false;
    for y in 16..52 {
        for x in 16..704 {
            let a = hw.screen[(y * W + x) as usize] >> 24;
            saw_semi |= a > 0 && a < 255;
            saw_opaque |= a == 255;
        }
    }
    assert!(saw_semi && saw_opaque, "expected both anti-aliased and opaque ink pixels");

    // Verify `head_fade` followed by dark Studio ink over transparent buffer composites via `overlay_blend`.
    hw.screen[..(trusted::BAND_H * W) as usize].fill(0x0000_0000);
    for y in 0..trusted::BAND_H {
        let mut p = ui::Pen::new(&mut hw, Rect::new(0, y, W, y + 1));
        ui::head_fade(&mut p, y);
        ui::paint_over(&mut p, status, 0, &ui::VoiceRender::ZERO, ui::LIGHT_INK, true);
    }
    let fade_only = hw.screen[360];
    assert_eq!(fade_only & 0x00ff_ffff, 0x00ff_ffff, "top fade holds white color");
    assert!((fade_only >> 24) >= 200, "top edge fade near 94%");
    let fade_foot = hw.screen[((trusted::BAND_H - 1) * W + 360) as usize];
    assert!((fade_foot >> 24) < 16, "bottom of band fades to near zero");
    // Straight-alpha hardware blend over a dark blue app pixel at row 0 must lighten strongly.
    let app_bg = 0xff10_2040;
    let shown_top = ui::overlay_blend(app_bg, fade_only);
    assert!(((shown_top >> 16) & 255) > 200);
    let shown_foot = ui::overlay_blend(app_bg, fade_foot);
    assert!(((shown_foot >> 16) & 255) < 32);
}

#[cfg(band_over_app)]
#[test]
fn fogona_alpha_blended_dma0_full_vig0_and_decoupled_flips() {
    use scene::Damage;

    struct ZcAlphaBoard {
        fb: [Vec<u32>; 2],
        open: [Vec<u32>; 2],
        fb_front: usize,
        fb_back: usize,
        fb_pending: Option<(usize, u32)>,
        fb_dirty: bool,
        fb_stale: [Damage; 2],
        alpha_clean_h: [u32; 2],
        copied_pixels: u64,
        zc_hw_active: bool,
        zc_vig0_rect: Option<Rect>,
        zc_vig0_buf: usize,
        zc_target: Option<(Rect, usize)>,
        zc_dirty: bool,
        zc_pending: Option<(usize, u32)>,
        zc_dma_want_h: u32,
        zc_dma_hw_h: u32,
        open_ro_stale: [Damage; 2],
        ro_invalidations: Vec<(usize, u32, u32)>,
        open_rows_calls: usize,
        blit_open_calls: usize,
        cleaned_open: Vec<(usize, Rect)>,
        clock: u32,
        now: u64,
        key_win: [u8; 4096],
        pin: Option<([u8; 32], [u8; 16], u32)>,
        pin_failures: u32,
        next_tap: Option<(i32, i32, bool)>,
    }
    impl ZcAlphaBoard {
        fn new() -> Self {
            let mut s1 = Damage::new();
            s1.add(SCREEN);
            Self {
                fb: [vec![0xffff_00ff; PIXELS + TAIL_WORDS], vec![0xffff_00ff; PIXELS + TAIL_WORDS]],
                open: [vec![0; PIXELS], vec![0; PIXELS]],
                fb_front: 0,
                fb_back: 1,
                fb_pending: None,
                fb_dirty: false,
                fb_stale: [Damage::new(), s1],
                alpha_clean_h: [0; 2],
                copied_pixels: 0,
                zc_hw_active: false,
                zc_vig0_rect: None,
                zc_vig0_buf: 0,
                zc_target: None,
                zc_dirty: false,
                zc_pending: None,
                zc_dma_want_h: trusted::BAND_H,
                zc_dma_hw_h: 0,
                open_ro_stale: [Damage::new(), Damage::new()],
                ro_invalidations: Vec::new(),
                open_rows_calls: 0,
                blit_open_calls: 0,
                cleaned_open: Vec::new(),
                clock: 0,
                now: 1_000_000_000,
                key_win: [0; 4096],
                pin: None,
                pin_failures: 0,
                next_tap: None,
            }
        }
        fn fill_open_gpu(&mut self, buf: usize, r: Rect, px: u32) {
            for y in r.y0..r.y1 {
                let a = (y * W + r.x0) as usize;
                let b = (y * W + r.x1) as usize;
                self.open[buf & 1][a..b].fill(px);
            }
        }
        fn shown_pixel(&self, x: u32, y: u32) -> u32 {
            if self.zc_hw_active {
                let bg = self.open[self.zc_vig0_buf & 1][(y * W + x) as usize];
                if y < self.zc_dma_hw_h {
                    let ov = self.fb[self.fb_front & 1][(y * W + x) as usize];
                    ui::overlay_blend(bg, ov)
                } else {
                    bg
                }
            } else {
                self.fb[self.fb_front & 1][(y * W + x) as usize]
            }
        }
        fn sync_fb_back(&mut self, max_h: u32) {
            let (front, back) = (self.fb_front & 1, self.fb_back & 1);
            let max_h = max_h.min(H);
            if self.zc_target.is_some() {
                let copy_limit = self.alpha_clean_h[front].min(max_h);
                if max_h > copy_limit {
                    let y0 = planes::alpha_clear_start(trusted::BAND_H, copy_limit, self.alpha_clean_h[back], self.fb_dirty);
                    if y0 < max_h {
                        let clear_r = Rect::new(0, y0, W, max_h);
                        self.fb[back][(y0 * W) as usize..(max_h * W) as usize].fill(0);
                        self.fb_stale[back].subtract(clear_r);
                        self.fb_stale[front].add(clear_r);
                    }
                }
                let back_clean = self.alpha_clean_h[back];
                if back_clean < copy_limit {
                    let dirty_y0 = back_clean.max(trusted::BAND_H.min(copy_limit));
                    if dirty_y0 < copy_limit {
                        self.fb_stale[back].add(Rect::new(0, dirty_y0, W, copy_limit));
                    }
                }
                let copy_rect = Rect::new(0, 0, W, copy_limit);
                let mut sync = Damage::new();
                for p in self.fb_stale[back].rects() {
                    let hit = p.intersect(&copy_rect);
                    if !hit.is_empty() {
                        sync.add(hit);
                    }
                }
                self.fb_stale[back].subtract(copy_rect);
                for p in sync.rects() {
                    self.copied_pixels += p.area();
                    for y in p.y0..p.y1 {
                        let a = (y * W + p.x0) as usize;
                        let b = (y * W + p.x1) as usize;
                        let s = self.fb[front][a..b].to_vec();
                        self.fb[back][a..b].copy_from_slice(&s);
                    }
                }
                self.alpha_clean_h[back] = max_h;
                return;
            }
            let sync = self.fb_stale[back].take();
            for p in sync.rects() {
                for y in p.y0..p.y1 {
                    let a = (y * W + p.x0) as usize;
                    let b = (y * W + p.x1) as usize;
                    let s = self.fb[front][a..b].to_vec();
                    self.fb[back][a..b].copy_from_slice(&s);
                }
            }
        }
        fn vsync(&mut self, d: &mut server::Display) -> bool {
            let fb_done = self.fb_pending.take();
            let zc_done = self.zc_pending.take();
            if fb_done.is_none() && zc_done.is_none() {
                return false;
            }
            if let Some((buf, _)) = fb_done {
                self.fb_front = buf;
                self.fb_back = 1 - buf;
            }
            let mut comp_done = false;
            if let Some((open_buf, _)) = zc_done {
                if open_buf != 0xff {
                    self.zc_vig0_buf = open_buf & 1;
                    comp_done = d.comp.frame_done(self, false);
                }
            }
            if !comp_done {
                d.comp.flips = d.comp.flips.wrapping_add(1);
            }
            d.tick(self);
            true
        }
    }
    impl Hardware for ZcAlphaBoard {
        fn classic_row(&mut self, _: u32, _: usize, _: &mut [u32; CLASSIC_W]) {}
        fn scanout(&mut self) -> &mut [u32] {
            &mut self.fb[self.fb_back & 1]
        }
        fn scanout_row(&mut self, y: usize) -> &[u32] {
            let at = y * W as usize;
            &self.fb[self.fb_front & 1][at..at + W as usize]
        }
        fn ticks(&mut self) -> u32 { self.clock }
        fn ticks_per_ms(&mut self) -> u32 { 1000 }
        fn set_open_gpu_dma(&mut self, buf: usize, gpu_dma: bool) {
            if gpu_dma {
                self.open_ro_stale[buf & 1].add(SCREEN);
            }
        }
        fn open_surface(&mut self, buf: usize) -> Option<&[u32]> {
            self.open_surface_rows(buf, 0, H)
        }
        fn open_surface_rows(&mut self, buf: usize, y0: u32, y1: u32) -> Option<&[u32]> {
            let idx = buf & 1;
            if y0 < y1 {
                let want = Rect::new(0, y0, W, y1.min(H));
                let mut hit = Damage::new();
                for p in self.open_ro_stale[idx].rects() {
                    let sub = p.intersect(&want);
                    if !sub.is_empty() {
                        hit.add(sub);
                    }
                }
                for p in hit.rects() {
                    self.open_ro_stale[idx].subtract(*p);
                    self.ro_invalidations.push((idx, p.y0, p.y1));
                }
            }
            Some(&self.open[idx])
        }
        fn open_rows(&mut self, buf: usize, r: Rect) {
            self.open_rows_calls += 1;
            let _ = self.open_surface_rows(buf, r.y0, r.y1);
            let dst = self.fb_back & 1;
            for y in r.y0..r.y1 {
                let a = (y * W + r.x0) as usize;
                let b = (y * W + r.x1) as usize;
                self.fb[dst][a..b].copy_from_slice(&self.open[buf & 1][a..b]);
            }
        }
        fn blit_open(&mut self, buf: usize, r: Rect) -> bool {
            self.blit_open_calls += 1;
            let _ = self.open_surface_rows(buf, r.y0, r.y1);
            let dst = self.fb_back & 1;
            for y in r.y0..r.y1 {
                let a = (y * W + r.x0) as usize;
                let b = (y * W + r.x1) as usize;
                self.fb[dst][a..b].copy_from_slice(&self.open[buf & 1][a..b]);
            }
            true
        }
        fn glyph(&self, c: u8) -> Option<[u8; 5]> {
            (c != b' ').then_some([0x7f; 5])
        }
        fn has_open_layer(&mut self) -> bool { true }
        fn open_layer_shadow_latched(&self) -> bool { true }
        fn open_layer_alpha(&self) -> bool { true }
        fn set_overlay_height(&mut self, h: u32) {
            self.zc_dma_want_h = h.clamp(trusted::BAND_H, H);
        }
        fn overlay_height(&self) -> u32 {
            if self.zc_hw_active { self.zc_dma_hw_h } else { 0 }
        }
        fn open_layer(&mut self, rows: Option<Rect>, buf: usize) -> bool {
            match rows {
                Some(r) => {
                    assert_eq!(r, SCREEN, "alpha VIG0 must cover full-screen 0..1600");
                    let want = Some((r, buf & 1));
                    if !self.zc_hw_active || self.zc_target != want {
                        self.zc_target = want;
                        self.zc_dirty = true;
                    }
                    true
                }
                None => {
                    if self.zc_hw_active || self.zc_target.is_some() {
                        self.zc_target = None;
                        self.zc_dirty = true;
                    }
                    true
                }
            }
        }
        fn clean_open(&mut self, buf: usize, r: Rect) {
            self.cleaned_open.push((buf & 1, r));
        }
        fn scanout_double_buffered(&self) -> bool { true }
        fn scanout_ready(&self) -> bool { self.fb_pending.is_none() }
        fn scanout_wrote(&mut self, r: Rect) {
            let r = r.intersect(&SCREEN);
            if r.is_empty() {
                return;
            }
            self.fb_stale[self.fb_back & 1].subtract(r);
            self.fb_stale[self.fb_front & 1].add(r);
            if self.zc_target.is_none() && r.y1 > trusted::BAND_H {
                self.alpha_clean_h[self.fb_back & 1] = 0;
            }
            self.fb_dirty = true;
        }
        fn scanout_pair_ready(&self) -> bool {
            self.scanout_ready() && self.zc_pending.is_none()
        }
        fn scanout_replaced_overlay(&mut self, height: u32) {
            self.alpha_clean_h[self.fb_back & 1] = height;
            self.scanout_wrote(Rect::new(0, 0, W, height));
        }
        fn scanout_sync_back(&mut self) {
            if self.fb_pending.is_some() {
                return;
            }
            let h = if self.zc_target.is_some() { self.zc_dma_want_h } else { H };
            self.sync_fb_back(h);
        }
        fn scanout_commit(&mut self) {
            if !self.fb_dirty && !self.zc_dirty && self.zc_dma_want_h == self.zc_dma_hw_h {
                return;
            }
            let (front, back) = (self.fb_front & 1, self.fb_back & 1);
            if let Some((rows, open_buf)) = self.zc_target {
                let dma_h = self.zc_dma_want_h.clamp(trusted::BAND_H, H);
                if !self.zc_hw_active {
                    if self.fb_pending.is_some() || self.zc_pending.is_some() {
                        return;
                    }
                    let fb_update = self.fb_dirty;
                    if fb_update {
                        self.sync_fb_back(dma_h);
                        self.fb_dirty = false;
                    }
                    self.zc_dirty = false;
                    self.zc_hw_active = true;
                    self.zc_vig0_rect = Some(rows);
                    self.zc_dma_hw_h = dma_h;
                    self.zc_pending = Some((open_buf & 1, self.clock));
                    if fb_update {
                        self.fb_pending = Some((back, self.clock));
                    }
                    return;
                }
                let dma_resize = dma_h != self.zc_dma_hw_h;
                let do_zc = self.zc_dirty && self.zc_pending.is_none();
                let do_fb = (self.fb_dirty || dma_resize) && self.fb_pending.is_none();
                if !do_zc && !do_fb {
                    return;
                }
                if do_zc {
                    self.zc_dirty = false;
                    self.zc_vig0_rect = Some(rows);
                    self.zc_pending = Some((open_buf & 1, self.clock));
                }
                if do_fb {
                    let target_fb = if self.fb_dirty {
                        self.sync_fb_back(dma_h);
                        self.fb_dirty = false;
                        back
                    } else {
                        front
                    };
                    self.zc_dma_hw_h = dma_h;
                    self.fb_pending = Some((target_fb, self.clock));
                }
                return;
            }
            if self.fb_pending.is_some() || (self.zc_hw_active && self.zc_pending.is_some()) {
                return;
            }
            let fb_update = self.fb_dirty;
            if fb_update {
                self.sync_fb_back(H);
                self.fb_dirty = false;
            }
            if self.zc_hw_active {
                self.zc_dirty = false;
                self.zc_hw_active = false;
                self.zc_vig0_rect = None;
                self.zc_dma_hw_h = 0;
                if fb_update {
                    self.fb_pending = Some((back, self.clock));
                } else {
                    self.zc_pending = Some((0xff, self.clock));
                }
            } else if fb_update {
                self.zc_dirty = false;
                self.fb_pending = Some((back, self.clock));
            } else {
                self.zc_dirty = false;
            }
        }
    }
    impl server::Board for ZcAlphaBoard {
        fn now_ns(&mut self) -> u64 { self.now }
        fn ring_live(&mut self) -> bool { false }
        fn ring_next(&mut self) -> Option<(i32, i32, bool)> { None }
        fn sample(&mut self) -> Option<(i32, i32, bool)> { self.next_tap }
        fn key_window(&mut self) -> &mut [u8] { &mut self.key_win }
        fn key_send(&mut self, len: usize) -> u32 {
            let Some((r, parts)) = server::vfsproto::decode(&self.key_win, len) else {
                return protocol::INVALID;
            };
            let (a, b) = parts[3];
            let data = self.key_win[a..b].to_vec();
            let mut state = server::vfsproto::OPEN;
            if r.op == server::vfsproto::UNLOCK {
                match (self.pin, data.get(server::vfsproto::ENTROPY..server::vfsproto::ENTROPY + 32)) {
                    (Some(_), None) => state = server::vfsproto::LOCKED,
                    (Some((want, _, _)), Some(secret)) => {
                        self.pin_failures += 1;
                        if secret == want {
                            self.pin_failures = 0;
                        } else {
                            state = server::vfsproto::WRONG;
                        }
                    }
                    (None, _) => {}
                }
            } else if r.op == server::vfsproto::SETPIN {
                let rest = &data[server::vfsproto::ENTROPY..];
                let flags = server::vfsproto::le32(rest, 0);
                if let Some((want, _, _)) = self.pin {
                    if &rest[24..56] != want.as_slice() {
                        state = server::vfsproto::WRONG;
                    }
                }
                if state == server::vfsproto::OPEN {
                    self.pin = (flags & server::vfsproto::KEY_NEW != 0).then(|| {
                        (rest[56..88].try_into().unwrap(), rest[8..24].try_into().unwrap(), server::vfsproto::le32(rest, 4))
                    });
                }
            }
            self.key_win[..len].fill(0);
            let (pin_set, salt, iterations) = match self.pin {
                Some((_, s, n)) => (true, s, n),
                None => (false, [0; 16], 0),
            };
            let info = server::vfsproto::KeyInfo {
                state, pin_set, alnum: false, formatted: false, seal: 0,
                failures: self.pin_failures, iterations, wait: 0, salt, usb: false,
            };
            info.encode(&mut self.key_win[server::vfsproto::REPLY..server::vfsproto::REPLY + server::vfsproto::KEYINFO]);
            server::vfsproto::reply(&mut self.key_win, 0, 0, state, server::vfsproto::KEYINFO, false);
            protocol::OK
        }
        fn kdf_iterations(&mut self) -> u32 { 1 }
    }

    // When the tab grows, sync prepares the newly visible rows before
    // painting. Commit syncs again. It must preserve the fresh paint, but
    // a later shrink and regrowth must not resurrect the old tab.
    {
        let mut b = ZcAlphaBoard::new();
        b.zc_target = Some((SCREEN, 0));
        let mark = (640 * W + 710) as usize;
        for (height, paint) in [(720, true), (840, false), (128, false), (720, false)] {
            b.set_overlay_height(height);
            b.scanout_sync_back();
            if height == 720 {
                assert_eq!(b.scanout()[mark], 0, "newly exposed rows must start transparent");
            }
            if paint {
                b.scanout()[mark] = 0xff00_0000;
            }
            b.scanout_wrote(Rect::new(0, 0, W, height));
            b.scanout_commit();
            let (front, _) = b.fb_pending.take().unwrap();
            b.fb_front = front;
            b.fb_back = 1 - front;
            b.zc_pending = None;
            if height > 640 {
                let expected = if paint || height == 840 { 0xff00_0000 } else { 0 };
                assert_eq!(b.fb[front][mark], expected, "overlay height {height}");
            }
        }
    }

    // A partial fade still occupies DMA0 when the runtime submits Home.
    // At no latch may Home shine through the body, even after a delayed IRQ.
    if cfg!(band_over_app) {
        let mut b = ZcAlphaBoard::new();
        let mut d = server::Display::new();
        let mut sync = protocol::Message::new(protocol::EXECUTE, protocol::SCREEN_SYNC, protocol::SYNC_FOCUSED | protocol::SYNC_APP);
        sync.put_text(b"AGENT");
        d.call(&mut b, server::OPEN, sync);
        b.fill_open_gpu(0, SCREEN, 0xff00_0000);
        b.fill_open_gpu(1, SCREEN, 0xffee_eeec);
        let mut show = protocol::Message::new(protocol::EXECUTE, protocol::SCREEN_SHOW, 0);
        show.arg = (H << 16) | W;
        assert_eq!(d.call(&mut b, server::OPEN, show).op, protocol::OK);
        b.vsync(&mut d);
        let mut lip = protocol::Message::new(protocol::EXECUTE, protocol::SCREEN_LIP, protocol::LIP_HOLD);
        lip.data[1] = 1;
        lip.arg = (-0.06f32).to_bits();
        assert_eq!(d.call(&mut b, server::OPEN, lip).op, protocol::OK);
        assert!(b.fb_pending.is_some());
        lip.arg = (-0.128f32).to_bits();
        d.call(&mut b, server::OPEN, lip);
        show.data[0] = 1;
        assert_eq!(d.call(&mut b, server::OPEN, show).op, protocol::OK);
        assert!(b.zc_pending.is_none(), "Home cannot latch with the preceding translucent mask");
        b.now += 45_000_000;
        b.clock += 45_000;
        d.tick(&mut b);
        assert!(!d.comp.back().ready, "the unsubmitted surface is still in use");
        lip.arg = (-0.3f32).to_bits();
        d.call(&mut b, server::OPEN, lip);
        assert!(b.vsync(&mut d));
        assert_eq!(b.shown_pixel(650, 640), 0xff00_0000);
        assert!(b.fb_pending.is_some() && b.zc_pending.is_some());
        assert!(b.vsync(&mut d));
        assert_eq!(b.shown_pixel(650, 640), 0xff00_0000);
        assert_eq!(b.shown_pixel(20, 640), 0xffee_eeec);
        assert!(d.comp.back().ready);

        // A header update between touch samples must not read the entire
        // previous mask back from scanout and stall the next move.
        b.copied_pixels = 0;
        b.now += 20_000_000;
        b.clock += 20_000;
        sync.data[24..28].copy_from_slice(&0x8000_0134u32.to_le_bytes());
        assert_eq!(d.call(&mut b, server::OPEN, sync).op, protocol::OK);
        assert!(b.vsync(&mut d));
        assert_eq!(b.copied_pixels, 0);
        assert_eq!(b.shown_pixel(650, 640), 0xff00_0000);

        // Conversely, the mask cannot run ahead while VIG0 is retiring.
        b.zc_pending = Some((0xff, b.clock));
        show.data[0] = 0;
        assert_eq!(d.call(&mut b, server::OPEN, show).op, protocol::OK);
        assert!(b.fb_pending.is_none());
        assert!(b.vsync(&mut d));
        assert!(b.fb_pending.is_some() && b.zc_pending.is_some());
        assert!(b.vsync(&mut d));
        assert!(d.comp.back().ready);
    }

    let mut b = ZcAlphaBoard::new();
    let mut d = server::Display::new();
    let open = server::OPEN;
    let status0 = 0x8000_0000u32 | (1 << 16) | (1 << 17) | (80 << 18) | (10 * 60);
    let mut sync = protocol::Message::new(protocol::EXECUTE, protocol::SCREEN_SYNC, protocol::SYNC_FOCUSED | protocol::SYNC_APP);
    sync.put_text(b"Scroll");
    sync.data[24..28].copy_from_slice(&status0.to_le_bytes());
    assert_eq!(d.call(&mut b, open, sync).op, protocol::OK);

    // 1. First GPU-DMA frame (`buf 0`, bright top color `0xff22_4488`): enters full-screen `VIG0` (`0..1600`)
    //    + transparent ARGB8888 `DMA0` band, and `band_ink` invalidates ONLY rows `16..48`.
    b.fill_open_gpu(0, SCREEN, 0xff22_4488);
    let mut show0 = protocol::Message::new(protocol::EXECUTE, protocol::SCREEN_SHOW, 0);
    show0.arg = (H << 16) | W;
    show0.data[0] = 0;
    show0.data[1] = 1; // OPEN_GPU_DMA = true
    assert_eq!(d.call(&mut b, open, show0).op, protocol::OK);
    assert!(b.vsync(&mut d));
    assert!(b.zc_hw_active);
    assert_eq!(b.zc_vig0_rect, Some(SCREEN), "VIG0 scans 0..1600, not 72..1600");
    assert_eq!(b.zc_dma_hw_h, trusted::BAND_H, "DMA0 only scans status band rows 0..72");
    assert_eq!(b.open_rows_calls, 0);
    assert_eq!(b.blit_open_calls, 0);
    assert_eq!(b.ro_invalidations, vec![(0, 16, 48)], "only 16..48 invalidated for band_ink");
    // Pixel under empty band area (`x=5, y=40` / `x=394, y=40`) has `alpha == 0` in `DMA0`, showing `VIG0` underneath!
    assert_eq!(b.fb[b.fb_front & 1][(40 * W + 394) as usize], 0x0000_0000);
    assert_eq!(b.shown_pixel(394, 40), 0xff22_4488, "app pixel visible through transparent DMA0 band");
    assert_eq!(b.shown_pixel(360, 800), 0xff22_4488);

    // 2. Decoupled flips: advance frame clock & dirty `DMA0` (`fb_pending = Some`, `zc_pending = None`),
    //    and verify `OpenRT` STILL gets `back_ready = 1` and arms `VIG0` (`buf 1`) concurrently!
    b.ro_invalidations.clear();
    b.now += 20_000_000;
    b.clock += 20;
    let mut sync_clk = protocol::Message::new(protocol::EXECUTE, protocol::SCREEN_SYNC, protocol::SYNC_FOCUSED | protocol::SYNC_APP);
    sync_clk.put_text(b"Scroll");
    sync_clk.data[24..28].copy_from_slice(&(status0 + 1).to_le_bytes());
    assert_eq!(d.call(&mut b, open, sync_clk).op, protocol::OK);
    assert!(b.fb_pending.is_some() && b.zc_pending.is_none(), "DMA0 band update pending");

    let back_during_dma = d.call(&mut b, open, protocol::Message::new(protocol::EXECUTE, protocol::SCREEN_BACK, 0));
    assert_eq!(back_during_dma.data[1], 1, "DMA0 band flip must NOT block OpenRT back_ready");
    b.fill_open_gpu(1, SCREEN, 0xffcc_eedd);
    let mut show1 = protocol::Message::new(protocol::EXECUTE, protocol::SCREEN_SHOW, 0);
    show1.arg = (H << 16) | W;
    show1.data[0] = 1;
    show1.data[1] = 1;
    assert_eq!(d.call(&mut b, open, show1).op, protocol::OK);
    assert!(b.fb_pending.is_some() && b.zc_pending.is_some(), "VIG0 & DMA0 both armed for next VSync independently");
    assert!(b.vsync(&mut d));
    assert_eq!(b.shown_pixel(394, 40), 0xffcc_eedd, "new app pixels visible behind alpha band immediately after VSync");
    assert_eq!(b.shown_pixel(360, 800), 0xffcc_eedd);
    assert_eq!(b.blit_open_calls, 0);

    // The previous clock flip occupied DMA0. The intervening app changed
    // contrast, so the queued repaint must run as soon as DMA0 becomes free.
    assert!(b.fb_pending.is_some());
    assert!(b.vsync(&mut d));
    // 3. Conversely, when VIG0 is in flight, DMA0 can still update the clock.
    b.fill_open_gpu(0, SCREEN, 0xff11_3355);
    let mut show2 = protocol::Message::new(protocol::EXECUTE, protocol::SCREEN_SHOW, 0);
    show2.arg = (H << 16) | W;
    show2.data[0] = 0;
    show2.data[1] = 1;
    assert_eq!(d.call(&mut b, open, show2).op, protocol::OK);
    assert!(b.zc_pending.is_some() && b.fb_pending.is_some(), "changed top also updates ink");
    assert!(b.vsync(&mut d));
    // A below-header update still leaves DMA0 available to the clock.
    b.fill_open_gpu(1, SCREEN, 0xff11_3355);
    show2.value = trusted::BAND_H << 16;
    show2.data[0] = 1;
    assert_eq!(d.call(&mut b, open, show2).op, protocol::OK);
    assert!(b.zc_pending.is_some() && b.scanout_ready());
    b.now += 20_000_000;
    b.clock += 20;
    let mut sync2 = protocol::Message::new(protocol::EXECUTE, protocol::SCREEN_SYNC, protocol::SYNC_FOCUSED | protocol::SYNC_APP);
    sync2.put_text(b"Scroll");
    sync2.data[24..28].copy_from_slice(&(status0 + 2).to_le_bytes());
    assert_eq!(d.call(&mut b, open, sync2).op, protocol::OK);
    assert!(b.fb_pending.is_some() && b.zc_pending.is_some(), "DMA0 commits independently while VIG0 flip pending");
    assert!(b.vsync(&mut d));

    // 4. App -> Prompt (Covered) -> App clears stale opaque Prompt pixels before DMA0 re-enables!
    let mut prompt = protocol::Message::new(protocol::EXECUTE, protocol::SCREEN_PROMPT, 1);
    prompt.arg = 77;
    prompt.put_text(b"Camera");
    assert_eq!(d.call(&mut b, open, prompt).op, protocol::OK);
    assert!(!b.zc_hw_active);
    assert!(b.vsync(&mut d));
    assert_ne!(b.shown_pixel(360, trusted::PROMPT_Y + 40), 0xff11_3355);
    assert_eq!(b.shown_pixel(360, 8), ui::ACCENT, "genuine trust cue on the single plane");
    // Dismiss prompt -> returns to full-screen VIG0 (0..1600) + fresh transparent DMA0 band (no Prompt/opaque leak!).
    let [bx, by, bw, bh] = trusted::prompt_rect(trusted::DENY);
    let (tx, ty) = ((bx + bw / 2) as i32, (by + bh / 2) as i32);
    b.now += 1_000_000_000;
    b.clock += 1000;
    b.next_tap = Some((tx, ty, true));
    d.tick(&mut b);
    let _ = b.vsync(&mut d);
    b.now += 50_000_000;
    b.clock += 50;
    b.next_tap = Some((tx, ty, false));
    d.tick(&mut b);
    let _ = b.vsync(&mut d);
    // The first retired frame already shows the regular header over a
    // restored copy of the app. Only then may the two alpha planes return.
    assert_ne!(b.shown_pixel(360, 8), ui::ACCENT);
    assert_eq!(b.shown_pixel(360, 800), 0xff11_3355);
    if b.fb_pending.is_some() || b.zc_pending.is_some() {
        assert!(b.vsync(&mut d));
    }
    assert!(b.zc_hw_active);
    assert_eq!(b.zc_vig0_rect, Some(SCREEN));
    assert_eq!(b.fb[b.fb_front & 1][(40 * W + 394) as usize], 0x0000_0000, "transparent background restored cleanly after Prompt");
    assert_eq!(b.shown_pixel(394, 40), 0xff11_3355);
    assert_eq!(b.shown_pixel(360, 8), ui::BG, "fixed opaque cue on alpha-over-app plane");
    assert_eq!(b.fb[b.fb_front & 1][(8 * W + 360) as usize], ui::BG,
        "idle cue stays opaque even when the rest of DMA0 is transparent");
    assert_eq!(b.shown_pixel(360, 800), 0xff11_3355);
    let answer = d.call(&mut b, open, sync2);
    assert_eq!(answer.arg & (protocol::EV_ANSWER | protocol::EV_ALLOW), protocol::EV_ANSWER);
    if b.fb_pending.is_some() || b.zc_pending.is_some() {
        assert!(b.vsync(&mut d));
    }

    // 5. Prompt arrives while a `VIG0` flip (`zc_pending`) is still in-flight: must NOT drop Prompt!
    let next = 1 - b.zc_vig0_buf;
    b.fill_open_gpu(next, SCREEN, 0xff11_3355);
    b.fill_open_gpu(next, Rect::new(0, trusted::BAND_H, W, H), 0xff55_6677);
    let mut show3 = protocol::Message::new(protocol::EXECUTE, protocol::SCREEN_SHOW, trusted::BAND_H << 16);
    show3.arg = (H << 16) | W;
    show3.data[0] = next as u8;
    show3.data[1] = 1;
    assert_eq!(d.call(&mut b, open, show3).op, protocol::OK);
    assert!(b.zc_pending.is_some() && b.fb_pending.is_none());
    let mut prompt2 = protocol::Message::new(protocol::EXECUTE, protocol::SCREEN_PROMPT, 1);
    prompt2.arg = 88;
    prompt2.put_text(b"Mic");
    assert_eq!(d.call(&mut b, open, prompt2).op, protocol::OK);
    // A DMA0 back buffer is free, but the single-pipe trusted frame cannot
    // be shown until the VIG0 flip has retired. Even a long wait and a tap
    // at its future Allow position must not approve the unseen question.
    let [ax, ay, aw, ah] = trusted::prompt_rect(trusted::ALLOW);
    let (ax, ay) = ((ax + aw / 2) as i32, (ay + ah / 2) as i32);
    b.now += 2_000_000_000;
    b.clock += 2000;
    b.next_tap = Some((ax, ay, true));
    d.tick(&mut b);
    b.now += 50_000_000;
    b.clock += 50;
    b.next_tap = Some((ax, ay, false));
    d.tick(&mut b);
    b.next_tap = None;
    let waiting = d.call(&mut b, open, sync2);
    assert_eq!(waiting.arg & protocol::EV_ANSWER, 0, "unsubmitted question never arms");
    assert!(b.zc_pending.is_some() && b.fb_pending.is_none());
    // VSync 1 retires `VIG0` (`zc_pending`), then `d.tick` immediately commits the buffered Prompt frame.
    assert!(b.vsync(&mut d));
    assert!(!b.zc_hw_active);
    assert!(b.fb_pending.is_some(), "buffered Prompt frame must still commit after zc_pending clears");
    assert!(b.vsync(&mut d));
    assert_ne!(b.shown_pixel(360, trusted::PROMPT_Y + 40), 0xff55_6677, "Prompt frame was not dropped");
    assert_eq!(b.shown_pixel(360, 8), ui::ACCENT, "pending app flip cannot obscure cue");
    // Dismiss `prompt2` so the UI returns to `Mode::App` before section #6.
    b.now += 1_000_000_000;
    b.clock += 1000;
    b.next_tap = Some((tx, ty, true));
    d.tick(&mut b);
    let _ = b.vsync(&mut d);
    b.now += 50_000_000;
    b.clock += 50;
    b.next_tap = Some((tx, ty, false));
    d.tick(&mut b);
    b.next_tap = None;
    let _ = b.vsync(&mut d);

    // 6. Lock -> PIN -> App(band 72) -> App(droplet 72->300) multi-flip regression:
    //    No opaque Lock/PIN pixels leak onto either buffer when DMA0 grows below BAND_H.
    let tap_key = |b: &mut ZcAlphaBoard, d: &mut server::Display, ch: usize| {
        let [x, y, w, h] = trusted::pad_rect(ch);
        b.now += 800_000_000;
        b.clock += 800;
        b.next_tap = Some(((x + w / 2) as i32, (y + h / 2) as i32, true));
        d.tick(b);
        let _ = b.vsync(d);
        b.now += 50_000_000;
        b.clock += 50;
        b.next_tap = Some(((x + w / 2) as i32, (y + h / 2) as i32, false));
        d.tick(b);
        b.next_tap = None;
        let _ = b.vsync(d);
    };
    let enter_pin = |b: &mut ZcAlphaBoard, d: &mut server::Display, code: &str| {
        for c in code.bytes() {
            tap_key(b, d, if c == b'0' { 10 } else { (c - b'1') as usize });
        }
        tap_key(b, d, 11);
        for _ in 0..20 {
            let r = d.call(b, open, protocol::Message::new(protocol::EXECUTE, protocol::SCREEN_SYNC, protocol::SYNC_FOCUSED));
            let _ = b.vsync(d);
            if r.value & protocol::ST_CHECKING == 0 {
                break;
            }
        }
    };
    let mut pass = protocol::Message::new(protocol::EXECUTE, protocol::SCREEN_PASSCODE, 1);
    pass.put_text(&core::array::from_fn::<u8, 32, _>(|i| i as u8 * 7 + 1));
    assert_eq!(d.call(&mut b, open, pass).op, protocol::OK);
    let _ = b.vsync(&mut d);
    enter_pin(&mut b, &mut d, "1357");
    enter_pin(&mut b, &mut d, "1357");
    assert_ne!(d.state(&mut b) & protocol::ST_PIN_SET, 0);
    assert_eq!(d.call(&mut b, server::RUNTIME_BADGE, protocol::Message::new(protocol::EXECUTE, protocol::POWER, 1)).op, protocol::OK);
    let _ = b.vsync(&mut d);
    let sync_wake = protocol::Message::new(protocol::EXECUTE, protocol::SCREEN_SYNC, protocol::SYNC_FOCUSED | protocol::SYNC_APP);
    assert_eq!(d.call(&mut b, open, sync_wake).op, protocol::OK);
    let _ = b.vsync(&mut d);
    assert!(!b.zc_hw_active && (d.state(&mut b) & protocol::ST_LOCKED) != 0);
    enter_pin(&mut b, &mut d, "0000");
    enter_pin(&mut b, &mut d, "1357");
    assert_eq!(d.state(&mut b) & protocol::ST_LOCKED, 0);
    b.fill_open_gpu(0, SCREEN, 0xff22_4488);
    let mut show4 = protocol::Message::new(protocol::EXECUTE, protocol::SCREEN_SHOW, 0);
    show4.arg = (H << 16) | W;
    show4.data[0] = 0;
    show4.data[1] = 1;
    assert_eq!(d.call(&mut b, open, show4).op, protocol::OK);
    assert!(b.vsync(&mut d));
    assert_eq!(b.zc_dma_hw_h, trusted::BAND_H);

    // Enable active voice (`SYNC_VOICE`) so non-covering side droplet renders in rows ~200..400,
    // driving two consecutive `DMA0` flips across both `fb[0]` and `fb[1]`.
    for i in 0..4u32 {
        let mut sync_v = protocol::Message::new(protocol::EXECUTE, protocol::SCREEN_SYNC, protocol::SYNC_FOCUSED | protocol::SYNC_APP);
        sync_v.put_text(b"Scroll");
        sync_v.data[24..28].copy_from_slice(&(status0 + i).to_le_bytes());
        sync_v.tail[4] = protocol::VOICE_ACTIVE;
        b.now += 20_000_000;
        b.clock += 20;
        assert_eq!(d.call(&mut b, open, sync_v).op, protocol::OK);
        let _ = b.vsync(&mut d);
        b.now += 20_000_000;
        b.clock += 20;
        d.tick(&mut b);
        let _ = b.vsync(&mut d);
    }
    assert!(b.zc_dma_hw_h > trusted::BAND_H, "DMA0 grew below BAND_H for side droplet");
    // Across all DMA0 flips while droplet grows below BAND_H, row 120 (outside droplet, inside `72..dma_h`)
    // must be 100% transparent in `SCANOUT` (`0x0000_0000`), revealing `0xff22_4488`, never stale Lock UI!
    assert_eq!(b.fb[b.fb_front & 1][(120 * W + 360) as usize], 0x0000_0000);
    assert_eq!(b.shown_pixel(360, 120), 0xff22_4488);
    // Step another flip onto the alternate buffer and re-check transparency on row 120.
    b.now += 20_000_000;
    b.clock += 20;
    d.tick(&mut b);
    let _ = b.vsync(&mut d);
    assert_eq!(b.fb[b.fb_front & 1][(120 * W + 360) as usize], 0x0000_0000);
    assert_eq!(b.shown_pixel(360, 120), 0xff22_4488);

    // 7. Losing focus before a classic client presents must not copy
    // the app's untrusted top strip into the opaque system plane.
    let mut quiet = protocol::Message::new(protocol::EXECUTE, protocol::SCREEN_SYNC,
        protocol::SYNC_FOCUSED | protocol::SYNC_APP);
    quiet.put_text(b"Scroll");
    quiet.data[24..28].copy_from_slice(&status0.to_le_bytes());
    d.call(&mut b, open, quiet);
    for _ in 0..10 {
        b.now += 20_000_000;
        b.clock += 20;
        d.tick(&mut b);
        let _ = b.vsync(&mut d);
    }
    let next = 1 - b.zc_vig0_buf;
    b.fill_open_gpu(next, SCREEN, ui::ACCENT);
    let mut malicious = protocol::Message::new(protocol::EXECUTE, protocol::SCREEN_SHOW, 0);
    malicious.arg = (H << 16) | W;
    malicious.data[0] = next as u8;
    malicious.data[1] = 1;
    assert_eq!(d.call(&mut b, open, malicious).op, protocol::OK);
    let _ = b.vsync(&mut d);
    let _ = b.vsync(&mut d);
    assert_ne!(b.shown_pixel(360, 8), ui::ACCENT);
    let lost = protocol::Message::new(protocol::EXECUTE, protocol::SCREEN_SYNC, 0);
    assert_eq!(d.call(&mut b, open, lost).op, protocol::OK);
    let _ = b.vsync(&mut d);
    let _ = b.vsync(&mut d);
    assert!(!b.zc_hw_active);
    assert_ne!(b.shown_pixel(360, 8), ui::ACCENT,
        "unfocused app pixels must never replace the protected DMA0 cue");
}

#[test]
fn doorbell_rings_only_when_host_caught_up_and_publishes_capability() {
    struct BellFake {
        inner: Fake,
        armed: bool,
        rings: usize,
    }
    impl Hardware for BellFake {
        fn classic_row(&mut self, client: u32, y: usize, out: &mut [u32; CLASSIC_W]) {
            self.inner.classic_row(client, y, out)
        }
        fn scanout(&mut self) -> &mut [u32] {
            self.inner.scanout()
        }
        fn ticks(&mut self) -> u32 {
            self.inner.ticks()
        }
        fn ticks_per_ms(&mut self) -> u32 {
            self.inner.ticks_per_ms()
        }
        fn open_rows(&mut self, buf: usize, r: Rect) {
            self.inner.open_rows(buf, r)
        }
        fn clean(&mut self, y0: u32, y1: u32) {
            self.inner.clean(y0, y1)
        }
        fn doorbell_armed(&self) -> bool {
            self.armed
        }
        fn ring_doorbell(&mut self) {
            self.rings += 1;
        }
    }

    // Unarmed: never rings, tail[5..=6] stays 0.
    let mut c = Compositor::new();
    let mut hw = BellFake { inner: Fake::new(), armed: false, rings: 0 };
    hw.inner.screen[PIXELS..].fill(0);
    c.finish(&mut hw, 0, 100, 10, 20);
    assert_eq!(hw.rings, 0);
    assert_eq!(hw.inner.tail()[display::BELL_AT], 0);
    assert_eq!(hw.inner.tail()[display::BELL_AT + 1], 0);
    assert_eq!(hw.inner.tail()[3], 1);

    // Armed: first commit (old=0, seen=0) rings once and publishes BEL1 + protocol 1.
    let mut hw = BellFake { inner: Fake::new(), armed: true, rings: 0 };
    hw.inner.screen[PIXELS..].fill(0);
    c.finish(&mut hw, 0, 100, 10, 20);
    assert_eq!(hw.rings, 1);
    assert_eq!(hw.inner.tail()[display::BELL_AT], display::BELL_MAGIC);
    assert_eq!(hw.inner.tail()[display::BELL_AT + 1], display::BELL_PROTOCOL);
    assert_eq!(hw.inner.tail()[1], 10);
    assert_eq!(hw.inner.tail()[2], 20);
    assert_eq!(hw.inner.tail()[3], 1);

    // Host has not acked (seen=0 != seq=1): subsequent commits suppress rings and merge rows.
    c.finish(&mut hw, 0, 100, 50, 90);
    c.finish(&mut hw, 0, 100, 5, 15);
    assert_eq!(hw.rings, 1, "suppressed while host unacked");
    assert_eq!(hw.inner.tail()[1], 5);
    assert_eq!(hw.inner.tail()[2], 90);
    assert_eq!(hw.inner.tail()[3], 3);

    // Host catches up (seen=3): next commit rings once and resets row span.
    hw.inner.screen[PIXELS + 4] = 3;
    c.finish(&mut hw, 0, 100, 200, 240);
    assert_eq!(hw.rings, 2);
    assert_eq!(hw.inner.tail()[1], 200);
    assert_eq!(hw.inner.tail()[2], 240);
    assert_eq!(hw.inner.tail()[3], 4);

    // Sequence wrap u32::MAX -> 0: caught-up host still gets rung.
    hw.inner.screen[PIXELS + 3] = u32::MAX;
    hw.inner.screen[PIXELS + 4] = u32::MAX;
    c.finish(&mut hw, 0, 100, 0, 10);
    assert_eq!(hw.rings, 3);
    assert_eq!(hw.inner.tail()[3], 0);
}

#[test]
fn band_paints_active_theme_grounds_with_adaptive_ink_and_cutout() {
    let status = (1 << 31) | (3 * 60 + 28) | (1 << 16) | (1 << 17) | (87 << 18);
    // Check Studio Light (#FFFFFF), Studio Dark (#0F0F0F / #000000), Elfenbein (#E0DFD8), and Night (#1F1D1C).
    for (ground, studio, dark) in [
        (0xffff_ffffu32, true, false),
        (0xff0f_0f0fu32, true, true),
        (0xff00_0000u32, true, true),
        (0xffe0_dfd8u32, false, false),
        (0xff1f_1d1cu32, false, true),
    ] {
        let mut hw = Fake::new();
        {
            let mut pen = ui::Pen::new(&mut hw, Rect::new(0, 0, W, trusted::BAND_H));
            ui::band_app_on(&mut pen, status, 0, &ui::VoiceRender::ZERO, studio, Some(ground));
        }
        assert_eq!(hw.screen[0], ground, "row 0 background for {ground:#x}");
        assert_eq!(hw.screen[(35 * W + 394) as usize], ground, "outside ring matches {ground:#x}");
        assert_eq!(hw.screen[(35 * W + 360) as usize], ui::BG, "camera ring remains fixed");
        assert_eq!(hw.screen[((trusted::BAND_H - 1) * W + 360) as usize], ground, "bottom band row matches {ground:#x}");
        // Verify battery box interior uses adaptive ink and numeral cutout uses `ground` (or contrasting ink).
        let (bx, by, bw, bh) = ui::battery_box_in(87, false, studio);
        let (x0, y0, x1, y1) = (bx as u32, by as u32, (bx + bw) as u32, (by + bh) as u32);
        let mut saw_ink = false;
        for y in y0..y1 {
            for x in x0..x1 {
                let px = hw.screen[(y * W + x) as usize];
                let lum = ui::luma(px);
                if dark {
                    saw_ink |= lum > 220;
                } else {
                    saw_ink |= lum < 40;
                }
            }
        }
        assert!(saw_ink, "expected contrasting battery ink on ground {ground:#x}");
    }

    // Verify `head_fade_in` fades toward `ground` (no white wash on Elfenbein, dark fade on Studio Dark).
    for (ground, under) in [(0xffe0_dfd8u32, 0xff40_4040u32), (0xff0f_0f0fu32, 0xffd0_d0d0u32)] {
        let mut hw = Fake::new();
        hw.screen[(trusted::BAND_H * W) as usize..].fill(under);
        hw.screen[..(trusted::BAND_H * W) as usize].fill(under);
        {
            let mut p = ui::Pen::new(&mut hw, Rect::new(0, 0, W, trusted::BAND_H));
            ui::head_fade_in(&mut p, 0, ground);
        }
        let top = hw.screen[360];
        let want_ch = |shift: u32| ((ground >> shift) & 255) as i32;
        assert!((((top >> 16) & 255) as i32 - want_ch(16)).abs() <= 16, "fade top {top:#x} near ground {ground:#x}");
        assert!((((top >> 8) & 255) as i32 - want_ch(8)).abs() <= 16, "fade top {top:#x} near ground {ground:#x}");
        assert!(((top & 255) as i32 - want_ch(0)).abs() <= 16, "fade top {top:#x} near ground {ground:#x}");

        // Pure uniform ground pixels stay bit-exact under `head_fade_in`.
        hw.screen[..(trusted::BAND_H * W) as usize].fill(ground);
        {
            let mut p = ui::Pen::new(&mut hw, Rect::new(0, 0, W, trusted::BAND_H));
            ui::head_fade_in(&mut p, 0, ground);
        }
        assert_eq!(hw.screen[360], ground, "uniform ground {ground:#x} must stay seamless");
    }
}

#[test]
fn pixel_glow_preserves_the_camera_gap_and_blends_the_same_in_clipped_rows() {
    let mut v = ui::VoiceRender { style: ui::VoiceStyle::Glow, active: true,
        in_env: 0.92, out_env: 1., clock_s: 2.4, ..ui::VoiceRender::ZERO };
    let draw = |voice: &ui::VoiceRender, bg: u32, lamps: u32, clipped: bool| {
        let mut hw = Fake::new();
        let h = trusted::BAND_H;
        let mut band = vec![bg; (W * h) as usize];
        if clipped {
            for y in 0..h {
                let row = &mut band[(y * W) as usize..((y + 1) * W) as usize];
                for (x0, x1) in [(0, 113), (113, W)] {
                    let mut pen = ui::Pen { hw: &mut hw, clip: Rect::new(x0, y, x1, y + 1), row: Some((y, row)) };
                    ui::paint_over(&mut pen, 0, lamps, voice, ui::LIGHT_INK, true);
                }
            }
        } else {
            hw.screen[..band.len()].fill(bg);
            let mut pen = ui::Pen::new(&mut hw, Rect::new(0, 0, W, h));
            ui::paint_over(&mut pen, 0, lamps, voice, ui::LIGHT_INK, true);
            band.copy_from_slice(&hw.screen[..(W * h) as usize]);
        }
        band
    };
    for bg in [0, 0xff000000, 0xffe0dfd8] {
        let band = draw(&v, bg, 3, false);
        assert!(band == draw(&v, bg, 3, true), "partial update changed the gradient");
        for line in band.chunks_exact(W as usize) {
            assert!(line[304..416].iter().all(|&c| c == bg));
        }
        let px = |x: usize, y: usize| band[y * W as usize + x];
        assert_eq!(px(190, 32), 0xffff5a14);
        assert_ne!(px(183, 32), px(190, 32));
        assert!(px(72, 12) >> 16 & 255 > px(72, 12) & 255);
        assert!(px(648, 12) >> 16 & 255 < px(648, 12) & 255);
        if bg == 0 {
            assert!((1..255).contains(&(px(72, 12) >> 24)));
            assert!(px(72, 12) >> 24 > px(72, 60) >> 24);
        }
    }
    let black = 0xff000000;
    let solo = ui::VoiceRender { agent_mic_only: true, ..v };
    let protected = draw(&solo, black, 7, true);
    let idx = |x: usize| 32 * W as usize + x;
    assert_eq!(protected[idx(190)], draw(&solo, black, 0, true)[idx(190)]);
    assert_eq!(protected[idx(210)], 0xffff5a14);
    assert_eq!(protected[idx(227)], ui::SCREEN_SHARE_PILL);
    let both = draw(&v, black, 0, true);
    v.clock_s += 1.;
    let later = draw(&v, black, 0, true);
    assert!(later != both);
    v.muted = true;
    let muted = draw(&v, black, 0, true);
    for (on, off) in later.chunks_exact(W as usize).zip(muted.chunks_exact(W as usize)) {
        assert!(on[..304] == off[..304]);
        assert!(off[416..600].iter().all(|&c| c == black));
    }
    if let Ok(dir) = std::env::var("DUMP_VOICE_GLOW_DIR") {
        let mut out = format!("P6\n{W} {}\n255\n", trusted::BAND_H).into_bytes();
        for c in both { out.extend_from_slice(&c.to_be_bytes()[1..]); }
        std::fs::write(format!("{dir}/pixel-glow.ppm"), out).unwrap();
    }
}
