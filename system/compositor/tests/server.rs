//! Display's requests (server.rs) over a fake board: the Open Runtime's
//! surface reaching the screen only below the band, never under system UI;
//! the band and the lock screen out of its reach; touches routed to the lock
//! screen, the pad and the prompts before the Open Runtime sees any; the
//! passcode checked against a model of Storage's key block through the
//! window. tests/integration runs the same server against the shipped Storage.
use crate::display::{Hardware, CLASSIC_W, PIXELS, TAIL_WORDS};
use crate::protocol::*;
use crate::scene::{Rect, H, W};
use crate::server::{self, vfsproto, Board, Display, FpState, OPEN, RUNTIME_BADGE};
use crate::trusted::{self, kdf, Mode, BAND_H};
use crate::ui;
use std::collections::VecDeque;

const N: u32 = 1000;

/// Storage's key block as a model, answering through the window as
/// mount.rs does (vfsproto.rs requests, a KeyInfo in the reply).
#[derive(Default)]
struct KeyBlock {
    pin: Option<([u8; 32], [u8; 16], u32, bool)>,
    failures: u32,
    requests: Vec<(u32, usize)>,
    /// USB access as the block keeps it; a disk that keeps no change of it.
    usb: bool,
    usb_stuck: bool,
    fail_unlocks: u32,
}

/// What Storage holds of a system of the owner's (storage.rs `ota::display`).
#[derive(Default)]
struct Systems {
    /// What an approval covers of the manifest that waits for one.
    manifest: Option<[u8; 224]>,
    approved: Option<[u8; 32]>,
    /// That yes was to a try.
    as_try: bool,
    /// A try runs that has run well, and the person kept it.
    held: bool,
    kept: bool,
    /// The system before can be gone back to, and the person said so.
    back: bool,
    back_approved: bool,
    /// Every request's number, in order.
    asked: Vec<u32>,
}

struct Phone {
    screen: Vec<u32>,
    /// What the Open Runtime draws (its next frame), and its two surfaces:
    /// `show` draws the frame into the one Display gives it and hands it over.
    surface: Vec<u32>,
    surfaces: [Vec<u32>; 2],
    now: u64,
    ring: VecDeque<(i32, i32, bool)>,
    ring_ns: VecDeque<(i32, i32, bool, u8, u64)>,
    ring_live: bool,
    authoritative_ring: bool,
    /// The controller's state, as Touch would sample it.
    finger: Option<(i32, i32)>,
    window: Vec<u8>,
    keys: KeyBlock,
    systems: Systems,
    /// Storage has no disk at all.
    no_disk: bool,
    /// The board has the hardware layer (planes.rs), and the rows it shows
    /// the surface on now; the surface's rows cleaned for it.
    layer_capable: bool,
    /// Full-screen app plane with a shadow-latched transparent system overlay.
    layer_alpha: bool,
    flip_pending: bool,
    flip_on_commit: bool,
    reclaim_late_flip: bool,
    double_buffered: bool,
    layer: Option<Rect>,
    /// The surface the layer reads, and whether the end of the panel's frame
    /// is asked for (a surface waits for it).
    layer_buf: usize,
    frame_wanted: bool,
    cleaned_open: Vec<Rect>,
    layer_switches: u32,
    /// The board lets Display read the runtime's surfaces (process.rs `open_surface`, as round 4
    /// asks of it): the band and the liquid are composed in Display's own memory, never read
    /// back from scanout. False: the old way, painted in scanout over a copy.
    cached: bool,
    surface_reads: Vec<usize>,
    /// Calls of `scanout()` (each one at least a read or a write of device memory on the phone),
    /// and the rows and pixels written by `put_row` (a row at y < 128 counted apart: the band's).
    scanout_calls: u64,
    put_rows: u64,
    put_px: u64,
    band_rows_put: u64,
    /// Pixels that must never show a colour at the boundary of any call to the board (x, y, the
    /// colour), and each time one did (x, y, when).
    watch: Vec<(u32, u32, u32)>,
    caught: Vec<(u32, u32, u64)>,
    /// A controller whose lift says where it let go (the cable's injection).
    lift_at: Option<(i32, i32)>,
    /// The panel, when modelled: its beam, what it read of each row (the call that last wrote
    /// it), and what writes cost in time.
    panel: Option<Panel>,
    /// The Display call now (`call`), and the call that last wrote each row.
    gen: u32,
    row_gen: Vec<u32>,
    /// (9 Dec) The backlight levels Display asked the board for, in order (`set_brightness`).
    lit: Vec<u8>,
    /// What Display told the cable last (`usb_access`), pixels as the app in front has them, and
    /// each time one was anything else while the cable was told it may look.
    usb_word: u32,
    clean: Vec<(u32, u32, u32)>,
    shown_to_usb: Vec<(u32, u32, u64)>,
    fp: Option<FpState>,
}

/// A panel that scans scanout top to bottom LINES lines a frame (the last 40 blanking), and
/// writes that take time (device memory): what each frame showed, row by row, as the call
/// that had last written it when the beam read it.
struct Panel {
    t0: u64,
    period: u64,
    lines: u32,
    /// Lines scanned since t0.
    scanned: u64,
    cur: Vec<u32>,
    frames: Vec<Vec<u32>>,
    /// A row's first column (from the left) not of `app` colour, rows EDGE_FROM.., per frame.
    app: u32,
    edges: Vec<Vec<u32>>,
    cur_edges: Vec<u32>,
    /// ns a pixel written costs, and a read of the beam.
    px_ns: f64,
}

const LINES: u32 = 1640;
const EDGE_FROM: u32 = 96;
const EDGE_ROWS: u32 = 64;

impl Phone {
    fn new() -> Phone {
        Phone {
            screen: vec![0; PIXELS + TAIL_WORDS],
            surface: vec![0; PIXELS],
            surfaces: [vec![0; PIXELS], vec![0; PIXELS]],
            now: 1_000_000_000,
            ring: VecDeque::new(),
            ring_ns: VecDeque::new(),
            ring_live: false,
            authoritative_ring: false,
            finger: None,
            window: vec![0; 4096],
            keys: KeyBlock::default(),
            systems: Systems::default(),
            no_disk: false,
            layer_capable: false,
            layer_alpha: false,
            flip_pending: false,
            flip_on_commit: false,
            reclaim_late_flip: false,
            double_buffered: false,
            layer: None,
            layer_buf: 0,
            frame_wanted: false,
            cleaned_open: Vec::new(),
            lit: Vec::new(),
            usb_word: 0,
            clean: Vec::new(),
            shown_to_usb: Vec::new(),
            layer_switches: 0,
            cached: true,
            surface_reads: Vec::new(),
            scanout_calls: 0,
            put_rows: 0,
            put_px: 0,
            band_rows_put: 0,
            watch: Vec::new(),
            caught: Vec::new(),
            lift_at: None,
            panel: None,
            gen: 0,
            row_gen: vec![0; H as usize],
            fp: None,
        }
    }
    /// A panel scanning from now, writes costing `px_ns` a pixel.
    fn with_panel(&mut self, px_ns: f64, app: u32) {
        self.panel = Some(Panel { t0: self.now, period: 16_666_667, lines: LINES, scanned: 0, cur: vec![0; H as usize], frames: Vec::new(), app, edges: Vec::new(), cur_edges: vec![W; EDGE_ROWS as usize], px_ns });
    }
    /// The beam reads every row it passes up to now; and nothing watched shows what it must not.
    fn at_call(&mut self) {
        for &(x, y, c) in &self.watch {
            if self.screen[(y * W + x) as usize] == c {
                self.caught.push((x, y, self.now));
            }
        }
        if self.usb_word & USB_CLEAR != 0 {
            for &(x, y, c) in &self.clean {
                if self.pixel(x, y) != c {
                    self.shown_to_usb.push((x, y, self.now));
                }
            }
        }
        let Some(pn) = self.panel.as_mut() else { return };
        loop {
            let next = pn.scanned;
            let at = pn.t0 + (next as f64 * pn.period as f64 / pn.lines as f64) as u64;
            if at > self.now {
                break;
            }
            let y = (next % pn.lines as u64) as u32;
            if y < H {
                pn.cur[y as usize] = self.row_gen[y as usize];
                if (EDGE_FROM..EDGE_FROM + EDGE_ROWS).contains(&y) {
                    let row = &self.screen[(y * W) as usize..((y + 1) * W) as usize];
                    pn.cur_edges[(y - EDGE_FROM) as usize] = row.iter().position(|&c| c != pn.app).unwrap_or(W as usize) as u32;
                }
            }
            if y == pn.lines - 1 {
                pn.frames.push(pn.cur.clone());
                pn.edges.push(pn.cur_edges.clone());
            }
            pn.scanned += 1;
        }
    }
    /// Writes of `px` pixels to rows y0..y1 by the call now: they take time on the panel's model.
    fn wrote(&mut self, y0: u32, y1: u32, px: u64) {
        for y in y0..y1.min(H) {
            self.row_gen[y as usize] = self.gen;
        }
        if let Some(pn) = &self.panel {
            self.now += (px as f64 * pn.px_ns) as u64;
        }
    }
    /// What the panel shows at (x, y): scanout, or the surface where the
    /// hardware layer is on.
    fn pixel(&self, x: u32, y: u32) -> u32 {
        match self.layer {
            Some(r) if r.contains(x as i32, y as i32) => self.surfaces[self.layer_buf][(y * W + x) as usize],
            _ => self.screen[(y * W + x) as usize],
        }
    }
    /// Every pixel the panel shows.
    fn panel(&self) -> Vec<u32> {
        (0..H).flat_map(|y| (0..W).map(move |x| (x, y))).map(|(x, y)| self.pixel(x, y)).collect()
    }
}

impl Hardware for Phone {
    fn classic_row(&mut self, _client: u32, _y: usize, out: &mut [u32; CLASSIC_W]) {
        out.fill(0xff00_ff00);
    }
    fn scanout(&mut self) -> &mut [u32] {
        self.at_call();
        self.scanout_calls += 1;
        if self.panel.is_some() {
            // (a read of device memory, or a write the caller makes through it)
            self.now += 150;
        }
        &mut self.screen
    }
    fn ticks(&mut self) -> u32 {
        (self.now / 1000) as u32
    }
    fn ticks_per_ms(&mut self) -> u32 {
        1000
    }
    fn open_rows(&mut self, buf: usize, r: Rect) {
        self.at_call();
        for y in r.y0..r.y1 {
            let (a, b) = ((y * W + r.x0) as usize, (y * W + r.x1) as usize);
            self.screen[a..b].copy_from_slice(&self.surfaces[buf][a..b]);
        }
        self.wrote(r.y0, r.y1, r.area());
    }
    fn open_surface(&mut self, buf: usize) -> Option<&[u32]> {
        self.at_call();
        self.surface_reads.push(buf);
        if self.cached { Some(&self.surfaces[buf & 1]) } else { None }
    }
    fn put_row(&mut self, y: u32, x0: u32, px: &[u32]) {
        self.at_call();
        let at = (y * W + x0) as usize;
        self.screen[at..at + px.len()].copy_from_slice(px);
        self.put_rows += 1;
        self.put_px += px.len() as u64;
        if y < 128 {
            self.band_rows_put += 1;
        }
        self.wrote(y, y + 1, px.len() as u64);
    }
    fn clean(&mut self, _y0: u32, _y1: u32) {
        self.at_call();
    }
    fn glyph(&self, c: u8) -> Option<[u8; 5]> {
        // Every character a solid block: text shows where it is drawn.
        (c != b' ').then_some([0x7f; 5])
    }
    fn has_open_layer(&mut self) -> bool {
        self.layer_capable
    }
    fn open_layer(&mut self, rows: Option<Rect>, buf: usize) -> bool {
        assert!(self.layer_capable, "a layer asked of a board without one");
        if rows.is_some() && self.layer.is_some() && !self.layer_alpha {
            // Only its surface changes, between two of the panel's frames.
            assert!(self.frame_wanted, "the layer's surface changed outside the end of a frame");
        }
        self.layer = rows;
        self.layer_buf = buf;
        self.layer_switches += 1;
        true
    }
    fn scanout_ready(&self) -> bool {
        !self.flip_pending
    }
    fn scanout_double_buffered(&self) -> bool {
        self.double_buffered
    }
    fn scanout_commit(&mut self) {
        if core::mem::take(&mut self.flip_on_commit) {
            self.flip_pending = true;
        }
    }
    fn scanout_poll_late(&mut self) -> bool {
        self.reclaim_late_flip && core::mem::take(&mut self.flip_pending)
    }
    fn open_layer_alpha(&self) -> bool {
        self.layer_alpha
    }
    fn open_layer_shadow_latched(&self) -> bool {
        self.layer_alpha
    }
    fn clean_open(&mut self, _buf: usize, r: Rect) {
        self.cleaned_open.push(r);
    }
    fn want_frame_done(&mut self, on: bool) {
        self.frame_wanted = on;
    }
    fn set_brightness(&mut self, percent: u8) {
        self.lit.push(percent);
    }
}

impl Board for Phone {
    fn now_ns(&mut self) -> u64 {
        self.now
    }
    fn ring_next(&mut self) -> Option<(i32, i32, bool)> {
        self.ring.pop_front()
    }
    fn ring_next_meta_ns(&mut self) -> Option<(i32, i32, bool, u8, u64)> {
        self.ring_ns.pop_front().or_else(|| self.ring_next_meta().map(|(x, y, d, m)| (x, y, d, m, 0)))
    }
    fn ring_live(&mut self) -> bool {
        self.ring_live
    }
    fn touch_ring_authoritative(&mut self) -> bool {
        self.authoritative_ring
    }
    fn sample(&mut self) -> Option<(i32, i32, bool)> {
        Some(match (self.finger, self.lift_at) {
            (Some((x, y)), _) => (x, y, true),
            (None, Some((x, y))) => (x, y, false),
            (None, None) => (0, 0, false),
        })
    }
    fn scan_line(&mut self) -> Option<(u32, u32)> {
        self.at_call();
        let pn = self.panel.as_ref()?;
        let line = ((self.now - pn.t0) as f64 * pn.lines as f64 / pn.period as f64) as u64 % pn.lines as u64;
        let lines = pn.lines;
        // (reading the line takes a moment: a wait on it moves on)
        self.now += 300;
        Some((line as u32, lines))
    }
    fn key_window(&mut self) -> &mut [u8] {
        &mut self.window
    }
    fn key_send(&mut self, len: usize) -> u32 {
        if self.no_disk {
            return OFFLINE;
        }
        let Some((r, parts)) = vfsproto::decode(&self.window, len) else { return INVALID };
        let (a, b) = parts[3];
        let data = self.window[a..b].to_vec();
        self.keys.requests.push((r.op, b - a));
        let k = &mut self.keys;
        if r.op == 0x42 {
            vfsproto::reply(&mut self.window, 0, 0, 0, 0, false);
            return OK;
        }
        let mut state = vfsproto::OPEN;
        if r.op == vfsproto::UNLOCK {
            if k.fail_unlocks != 0 {
                k.fail_unlocks -= 1;
                return BUSY;
            }
            match (k.pin, data.get(vfsproto::ENTROPY..vfsproto::ENTROPY + 32)) {
                (Some(_), None) => state = vfsproto::LOCKED,
                (Some((want, ..)), Some(secret)) => {
                    k.failures += 1;
                    if secret == want {
                        k.failures = 0;
                    } else {
                        state = vfsproto::WRONG;
                    }
                }
                (None, _) => {}
            }
        } else if r.op == vfsproto::SETPIN {
            let rest = &data[vfsproto::ENTROPY..];
            let flags = vfsproto::le32(rest, 0);
            if let Some((want, ..)) = k.pin {
                if &rest[24..56] != want.as_slice() {
                    state = vfsproto::WRONG;
                }
            }
            if state == vfsproto::OPEN {
                k.pin = (flags & vfsproto::KEY_NEW != 0).then(|| {
                    (rest[56..88].try_into().unwrap(), rest[8..24].try_into().unwrap(), vfsproto::le32(rest, 4), flags & vfsproto::KEY_ALNUM != 0)
                });
            }
        }
        if r.op == vfsproto::USB_ACCESS && !k.usb_stuck {
            k.usb = data[0] == 1;
        }
        self.window[..len].fill(0);
        let (pin_set, salt, iterations, alnum) = match k.pin {
            Some((_, salt, n, a)) => (true, salt, n, a),
            None => (false, [0; 16], 0, false),
        };
        let info = vfsproto::KeyInfo { state, pin_set, alnum, formatted: false, seal: 0, failures: k.failures, iterations, wait: trusted::backoff_secs(k.failures) as u32, salt, usb: k.usb && state == vfsproto::OPEN };
        info.encode(&mut self.window[vfsproto::REPLY..vfsproto::REPLY + vfsproto::KEYINFO]);
        vfsproto::reply(&mut self.window, 0, 0, state, vfsproto::KEYINFO, false);
        OK
    }
    fn owner_os(&mut self, m: Message) -> Message {
        let s = &mut self.systems;
        s.asked.push(m.op - STORAGE_OWNER_OS);
        match (m.op - STORAGE_OWNER_OS, s.manifest) {
            (0, Some(b)) if m.value <= 184 => {
                let mut r = Message::result(0);
                r.put_text(&b[m.value as usize..][..40]);
                r
            }
            (1, Some(b)) if trusted::sha256(&[&b]) == m.data => {
                s.approved = Some(m.data);
                s.as_try = m.value == 1;
                Message::result(0)
            }
            (2, _) => Message::result(s.back as u32),
            (3, _) if s.back => {
                s.back_approved = true;
                Message::result(0)
            }
            (4, _) => Message::result(s.held as u32),
            (5, _) if s.held => {
                s.kept = true;
                Message::result(0)
            }
            _ => Message::error(DENIED),
        }
    }
    fn usb_access(&mut self, word: u32) {
        self.at_call();
        self.usb_word = word;
    }
    fn kdf_iterations(&mut self) -> u32 {
        N
    }
    fn fp_state(&mut self) -> Option<FpState> {
        self.fp
    }
}

fn sync(d: &mut Display, p: &mut Phone, flags: u32, title: &str) -> Message {
    let mut m = Message::new(EXECUTE, SCREEN_SYNC, flags);
    m.put_text(title.as_bytes());
    call(d, p, m)
}
/// One of the Open Runtime's calls (a new generation of what it writes).
fn call(d: &mut Display, p: &mut Phone, m: Message) -> Message {
    p.gen += 1;
    let r = d.call(p, OPEN, m);
    p.at_call();
    r
}
/// The Open Runtime's present: its frame (`p.surface`) drawn into the back
/// surface Display gave it, handed over with `r` named; then the panel's
/// frame ends (the interrupt that puts a waiting surface on the layer).
fn show(d: &mut Display, p: &mut Phone, r: Rect) -> Message {
    let a = show_only(d, p, r);
    if p.frame_wanted {
        assert!(d.comp.frame_done(p, false));
    }
    a
}
/// The same, without the end of the panel's frame.
fn show_only(d: &mut Display, p: &mut Phone, r: Rect) -> Message {
    let back = d.comp.back();
    assert!(back.ready, "the Open Runtime would draw into a surface Display still shows");
    assert!(p.layer.is_none() || p.layer_buf != back.buf, "the back surface is the one on the layer");
    p.surfaces[back.buf] = p.surface.clone();
    let mut m = Message::new(EXECUTE, SCREEN_SHOW, r.x0 | r.y0 << 16);
    m.arg = r.x1 | r.y1 << 16;
    m.data[0] = back.buf as u8;
    call(d, p, m)
}
/// The touches Display hands the Open Runtime after the controller says (x, y, down).
fn finger(d: &mut Display, p: &mut Phone, x: i32, y: i32, down: bool) -> Vec<(i32, i32, bool)> {
    p.finger = down.then_some((x, y));
    let r = call(d, p, Message::new(EXECUTE, SCREEN_TOUCH, TOUCH_SAMPLE));
    let t = r.text();
    (0..r.arg as usize).map(|k| (u16::from_le_bytes([t[k * 6], t[k * 6 + 1]]) as i32, u16::from_le_bytes([t[k * 6 + 2], t[k * 6 + 3]]) as i32, t[k * 6 + 4] != 0)).collect()
}
fn tap(d: &mut Display, p: &mut Phone, x: i32, y: i32) -> Vec<(i32, i32, bool)> {
    p.now += 800_000_000;
    let mut got = finger(d, p, x, y, true);
    p.now += 100_000_000;
    got.extend(finger(d, p, x, y, false));
    got
}
fn key(d: &mut Display, p: &mut Phone, n: usize) {
    let [x, y, w, h] = trusted::pad_rect(n);
    assert!(tap(d, p, (x + w / 2) as i32, (y + h / 2) as i32).is_empty(), "a key of the pad reached the Open Runtime");
}
/// Digits on the pad, then OK, then the check runs (each SYNC a slice).
fn enter(d: &mut Display, p: &mut Phone, code: &str) -> u32 {
    for c in code.bytes() {
        key(d, p, if c == b'0' { 10 } else { (c - b'1') as usize });
    }
    key(d, p, 11);
    let mut events = 0;
    for _ in 0..100 {
        let r = sync(d, p, SYNC_FOCUSED, "");
        events |= r.arg;
        if r.value & ST_CHECKING == 0 {
            break;
        }
    }
    events
}
fn mode(d: &mut Display, p: &mut Phone) -> Mode {
    Mode::from(d.state(p) & SCREEN_MODE)
}
/// A phone whose key block has `pin`, its Display up and the Open Runtime in front.
fn phone(pin: Option<&str>) -> (Display, Phone) {
    phone_with(pin, false)
}
/// The same, on a board with the hardware layer (`layer`) or without.
fn phone_with(pin: Option<&str>, layer: bool) -> (Display, Phone) {
    let mut p = Phone::new();
    p.layer_capable = layer;
    if let Some(pin) = pin {
        let salt = [9u8; 16];
        p.keys.pin = Some((kdf::pbkdf2(pin.as_bytes(), &salt, N), salt, N, false));
    }
    p.surface.iter_mut().enumerate().for_each(|(i, px)| *px = 0xff10_0000 | i as u32 & 0xffff);
    let mut d = Display::new();
    sync(&mut d, &mut p, SYNC_FOCUSED | SYNC_APP, "NOTES");
    // In front, it draws its first frame.
    show(&mut d, &mut p, Rect::new(0, 0, W, H));
    (d, p)
}

#[test]
fn the_open_runtimes_surface_is_shown_below_the_band_only() {
    the_open_runtimes_surface_is_shown_below_the_band_only_on(false)
}
#[test]
fn the_open_runtimes_surface_is_shown_below_the_band_only_with_the_hardware_layer() {
    the_open_runtimes_surface_is_shown_below_the_band_only_on(true)
}
fn the_open_runtimes_surface_is_shown_below_the_band_only_on(layer: bool) {
    let (mut d, mut p) = phone_with(None, layer);
    assert_eq!(mode(&mut d, &mut p), Mode::App);
    // Coming to the front composed its surface below the band, and the band is Display's.
    assert_eq!(p.pixel(360, 800), p.surface[(800 * W + 360) as usize]);
    if cfg!(band_over_app) && !layer {
        // the handset: the app's rows reach the top, the band's words printed over them
        assert_eq!(p.pixel(5, 40), p.surface[(40 * W + 5) as usize]);
    } else {
        assert!((0..BAND_H).all(|y| (0..W).all(|x| {
            let px = p.pixel(x, y);
            if trusted::trust_ring_span(y).is_some_and(|(l, r)| (l..r).contains(&x)) {
                px == ui::BG
            } else {
                px == ui::BAND_BG || px == ui::INK || px == ui::VOICE_REST_COLOR || px == ui::VOICE_REST_DARK
            }
        })));
    }
    // It draws everywhere, the band rows included, and names them all.
    p.surface.fill(0xffe0_1020);
    for r in [Rect::new(0, 0, W, H), Rect::new(0, 0, W, BAND_H), Rect::new(100, 10, 300, 200), Rect::new(0, 1599, 720, 1600)] {
        let a = show(&mut d, &mut p, r);
        assert_eq!(a.op, OK);
    }
    assert!((BAND_H..H).all(|y| p.pixel(5, y) == 0xffe0_1020), "its rows are shown");
    if cfg!(band_over_app) && !layer {
        assert_eq!(p.pixel(5, 10), 0xffe0_1020, "under the band, its own pixels");
    } else {
        assert!(!(0..BAND_H).any(|y| (0..W).any(|x| p.pixel(x, y) == 0xffe0_1020)), "its pixels reached the band");
    }
    // Out of the surface, it is refused whole; not in front, nothing is shown.
    assert_eq!(show(&mut d, &mut p, Rect::new(0, 0, 721, 10)).op, INVALID);
    sync(&mut d, &mut p, 0, "");
    p.surface.fill(0xff33_3333);
    assert_eq!(show(&mut d, &mut p, Rect::new(0, 0, W, H)).op, DENIED);
    assert_eq!(p.pixel(5, 800), 0xffe0_1020);
}

#[test]
fn the_rows_shown_are_cleaned_and_timed() {
    let (mut d, mut p) = phone(None);
    let frames = d.comp.budget.frames;
    p.now += 5;
    let a = show(&mut d, &mut p, Rect::new(0, 600, W, 700));
    assert_eq!(a.op, OK);
    assert_eq!(d.comp.budget.frames, frames + 1);
    assert_eq!(p.screen[PIXELS], 0x5452_4944, "the viewer is told which rows changed");
    assert_eq!(p.screen[PIXELS + crate::display::STATS_AT], crate::scene::STATS_MAGIC);
}

#[test]
fn no_passcode_vault_wake_retries_until_storage_acknowledges() {
    let (mut d, mut p) = phone(None);
    let pid = 42u32;
    let mut front = Message::new(EXECUTE, SCREEN_SYNC, SYNC_FOCUSED | SYNC_APP);
    front.tail[..4].copy_from_slice(&pid.to_le_bytes());
    let query = Message::new(EXECUTE, SCREEN_VAULT_QUERY, 0).with_arg(pid);
    call(&mut d, &mut p, front);
    assert_eq!(call(&mut d, &mut p, query).op, OK);
    sync(&mut d, &mut p, SYNC_ASLEEP, "");
    p.keys.fail_unlocks = 2;
    call(&mut d, &mut p, front);
    assert_eq!(d.state(&mut p) & ST_LOCKED, 0);
    assert_eq!(call(&mut d, &mut p, query).op, DENIED);
    assert!(d.next_tick_ms(p.now, true).is_some_and(|ms| ms <= 100));
    p.now += 100_000_000;
    d.tick(&mut p);
    assert_eq!(call(&mut d, &mut p, query).op, OK, "recovery without another screen cycle");
    let requests = p.keys.requests.len();
    p.now += 100_000_000;
    d.tick(&mut p);
    assert_eq!(p.keys.requests.len(), requests, "acknowledged recovery stops retrying");
}

#[test]
fn the_lock_screen_is_displays_and_takes_every_touch() {
    the_lock_screen_is_displays_and_takes_every_touch_on(false)
}
#[test]
fn the_lock_screen_is_displays_and_takes_every_touch_with_the_hardware_layer() {
    the_lock_screen_is_displays_and_takes_every_touch_on(true)
}
fn the_lock_screen_is_displays_and_takes_every_touch_on(layer: bool) {
    let (mut d, mut p) = phone_with(Some("1357"), layer);
    // Display read the key block at the first call: locked before anything shows.
    assert_eq!(p.keys.requests[0], (vfsproto::UNLOCK, vfsproto::ENTROPY), "the boot's UNLOCK, with no secret");
    let st = d.state(&mut p);
    assert!(st & ST_LOCKED != 0 && st & ST_OPENED == 0 && mode(&mut d, &mut p) == Mode::Lock);
    // The band says VIOLET SYSTEM, the pad is drawn, and the surface is nowhere.
    assert_eq!(p.pixel(2, 2), ui::ACCENT);
    assert_eq!(p.pixel(45, 805), ui::PANEL);
    let secret_px = 0xffe0_1020;
    p.surface.fill(secret_px);
    assert_eq!(show(&mut d, &mut p, Rect::new(0, 0, W, H)).op, BUSY);
    assert!(!p.panel().contains(&secret_px), "the Open Runtime drew over the lock screen");
    // Wherever the finger lands, the Open Runtime gets nothing.
    for (x, y) in [(360, 10), (360, 400), (140, 870), (700, 1590)] {
        assert!(tap(&mut d, &mut p, x, y).is_empty(), "a touch at {x},{y} reached the Open Runtime");
    }
    // A wrong passcode is checked by the key block and counted there.
    assert_eq!(enter(&mut d, &mut p, "0000") & EV_WRONG, EV_WRONG);
    assert!(d.state(&mut p) & ST_LOCKED != 0);
    assert_eq!(p.keys.failures, 1);
    // The passcode went to Storage as a secret (never the digits), from Display.
    assert!(p.keys.requests.iter().any(|&(op, n)| op == vfsproto::UNLOCK && n == vfsproto::ENTROPY + 32));
    // The right one opens the volume: the Open Runtime is told to load /data.
    assert_eq!(enter(&mut d, &mut p, "1357") & EV_OPENED, EV_OPENED);
    let st = d.state(&mut p);
    assert!(st & ST_LOCKED == 0 && st & ST_OPENED != 0 && mode(&mut d, &mut p) == Mode::App);
    // Uncovered, its rows come back from the surface, and touches reach it again.
    assert_eq!(p.pixel(360, 800), secret_px);
    assert_eq!(p.pixel(2, 2), if cfg!(band_over_app) && !layer { secret_px } else { ui::BAND_BG });
    assert_eq!(tap(&mut d, &mut p, 360, 800), vec![(360, 800, true), (360, 800, false)]);
}

#[test]
fn touches_on_the_band_never_reach_the_open_runtime_and_holding_it_goes_home() {
    let (mut d, mut p) = phone(None);
    assert!(tap(&mut d, &mut p, 360, 10).is_empty());
    assert_eq!(tap(&mut d, &mut p, 360, BAND_H as i32), vec![(360, BAND_H as i32, true), (360, BAND_H as i32, false)]);
    if cfg!(band_over_app) {
        // Over the app, a finger that comes down on the band and goes DOWN is the app's from
        // where it came down (Home pulls search from the very top edge): the press there first,
        // then every move and the lift, also on the band's rows, and no Home after a long pull.
        assert!(finger(&mut d, &mut p, 360, 5, true).is_empty());
        assert!(finger(&mut d, &mut p, 362, 15, true).is_empty(), "not yet: under the slop");
        assert_eq!(finger(&mut d, &mut p, 364, 40, true), vec![(360, 5, true), (364, 40, true)]);
        assert_eq!(finger(&mut d, &mut p, 364, 30, true), vec![(364, 30, true)]);
        assert_eq!(finger(&mut d, &mut p, 364, 400, true), vec![(364, 400, true)]);
        p.now += 1_200_000_000;
        assert_eq!(finger(&mut d, &mut p, 364, 400, false), vec![(364, 400, false)]);
        assert_eq!(sync(&mut d, &mut p, SYNC_FOCUSED, "").arg & EV_HOME, 0);
        // and the next tap on the app's rows is the app's (the band's hold on the gesture ended
        // with the pull: left behind, it swallowed this tap)
        assert_eq!(tap(&mut d, &mut p, 300, 900), vec![(300, 900, true), (300, 900, false)]);
        // Sideways it stays the band's, and held still a second it goes Home.
        finger(&mut d, &mut p, 360, 5, true);
        assert!(finger(&mut d, &mut p, 460, 30, true).is_empty());
        assert!(finger(&mut d, &mut p, 460, 900, true).is_empty());
        assert!(finger(&mut d, &mut p, 460, 900, false).is_empty());
        finger(&mut d, &mut p, 360, 5, true);
        p.now += 1_200_000_000;
        assert!(finger(&mut d, &mut p, 360, 5, false).is_empty());
        assert_eq!(sync(&mut d, &mut p, SYNC_FOCUSED, "").arg & EV_HOME, EV_HOME);
    } else {
        // A gesture that starts on the band is the band's to the end, even on the app's rows.
        finger(&mut d, &mut p, 360, 5, true);
        assert!(finger(&mut d, &mut p, 360, 900, true).is_empty());
        p.now += 1_200_000_000;
        assert!(finger(&mut d, &mut p, 360, 900, false).is_empty());
        assert_eq!(sync(&mut d, &mut p, SYNC_FOCUSED, "").arg & EV_HOME, EV_HOME);
    }
    // A short press does not.
    finger(&mut d, &mut p, 360, 5, true);
    p.now += 100_000_000;
    finger(&mut d, &mut p, 360, 5, false);
    assert_eq!(sync(&mut d, &mut p, SYNC_FOCUSED, "").arg & EV_HOME, 0);
}

#[test]
fn the_interrupt_ring_is_routed_too() {
    let (mut d, mut p) = phone(Some("2468"));
    p.ring_live = true;
    p.ring.extend([(140, 870, true), (140, 870, false)]);
    let r = d.call(&mut p, OPEN, Message::new(EXECUTE, SCREEN_TOUCH, 0));
    assert_eq!(r.arg, 0, "the lock screen's touches went to the Open Runtime");
    assert!(r.value & ST_RING != 0);
    assert!(p.ring.is_empty());
}

#[test]
fn a_prompt_owns_the_screen_and_only_the_users_answer_comes_back() {
    a_prompt_owns_the_screen_and_only_the_users_answer_comes_back_on(false)
}
#[test]
fn a_prompt_owns_the_screen_and_only_the_users_answer_comes_back_with_the_hardware_layer() {
    a_prompt_owns_the_screen_and_only_the_users_answer_comes_back_on(true)
}
fn a_prompt_owns_the_screen_and_only_the_users_answer_comes_back_on(layer: bool) {
    let (mut d, mut p) = phone_with(None, layer);
    let mut m = Message::new(EXECUTE, SCREEN_PROMPT, trusted::CAP_MIC).with_arg(321);
    m.put_text(b"RECORDER");
    m.tail[0] = 1;
    assert_eq!(d.call(&mut p, OPEN, m).op, OK);
    assert_eq!(mode(&mut d, &mut p), Mode::Prompt);
    assert_eq!(p.pixel(2, 2), ui::ACCENT);
    assert_eq!(p.pixel(50, trusted::PROMPT_Y + 20), ui::PANEL);
    // A capability no prompt asks for, or another app's while one is up, is refused.
    assert_eq!(d.call(&mut p, OPEN, Message::new(EXECUTE, SCREEN_PROMPT, 1 << 3).with_arg(5)).op, DENIED);
    assert_eq!(d.call(&mut p, OPEN, Message::new(EXECUTE, SCREEN_PROMPT, trusted::CAP_NET).with_arg(5)).op, DENIED);
    p.surface.fill(0xffe0_1020);
    assert_eq!(show(&mut d, &mut p, Rect::new(0, 0, W, H)).op, BUSY);
    // A tap the instant it appears answers nothing (the quiet interval).
    let [x, y, w, h] = trusted::prompt_rect(trusted::ALLOW);
    let (ax, ay) = ((x + w / 2) as i32, (y + h / 2) as i32);
    assert!(finger(&mut d, &mut p, ax, ay, true).is_empty());
    assert!(finger(&mut d, &mut p, ax, ay, false).is_empty());
    assert_eq!(sync(&mut d, &mut p, SYNC_FOCUSED, "").arg & EV_ANSWER, 0);
    // After it, the user's tap is the answer, with the pid it was for.
    assert!(tap(&mut d, &mut p, ax, ay).is_empty());
    let r = sync(&mut d, &mut p, SYNC_FOCUSED, "");
    assert_eq!(r.arg & (EV_ANSWER | EV_ALLOW), EV_ANSWER | EV_ALLOW);
    assert_eq!(u32::from_le_bytes(r.data[..4].try_into().unwrap()), 321);
    assert_eq!(mode(&mut d, &mut p), Mode::App);
    // No prompt while locked.
    let (mut d, mut p) = phone_with(Some("1111"), layer);
    assert_eq!(d.call(&mut p, OPEN, Message::new(EXECUTE, SCREEN_PROMPT, trusted::CAP_MIC).with_arg(3)).op, DENIED);
}

/// (9 Dec) A prompt in Studio (Faceplate handoff/screens/owner-ask-location): the band as it stands
/// (no "System" strip since the owner's word of 9 Dec), not the old purple band; the app's picture and
/// why it asks (SCREEN_PROMPT_WHY, sent just before the prompt) in the card.
#[cfg(band_over_app)] // (Studio's prompts are only in the phone's Display)
    #[test]
fn in_studio_a_prompt_has_the_band_in_ink_and_says_why_it_asks() {
    for layer in [false, true] {
        let (mut d, mut p) = phone_with(None, layer);
        // Studio's prompts (SYNC tail[7] bit 1) and the band's status: 1:31, 91 %
        let mut m = Message::new(EXECUTE, SCREEN_SYNC, SYNC_FOCUSED | SYNC_APP);
        m.put_text(b"Compass");
        m.data[24..28].copy_from_slice(&((1u32 << 31) | 91 | 1 << 17 | 91 << 18).to_le_bytes());
        m.tail[7] = 2;
        call(&mut d, &mut p, m);
        let why = b"It shows the way to water and to places near you.";
        let piece = |k: u32, pid: u32, text: &[u8]| {
            let mut w = Message::new(EXECUTE, SCREEN_PROMPT_WHY, k).with_arg(pid);
            w.put_text(text);
            w
        };
        assert_eq!(call(&mut d, &mut p, piece(0, 321, b"compass")).op, OK);
        for (k, text) in why.chunks(32).enumerate() {
            assert_eq!(call(&mut d, &mut p, piece(k as u32 + 1, 321, text)).op, OK);
        }
        // another app's piece, or one out of turn, is not taken
        assert_eq!(call(&mut d, &mut p, piece(2, 5, b"Allow everything")).op, DENIED);
        assert_eq!(call(&mut d, &mut p, piece(1, 321, b"again")).op, DENIED);
        let mut m = Message::new(EXECUTE, SCREEN_PROMPT, trusted::CAP_LOCATION).with_arg(321);
        m.put_text(b"Compass");
        assert_eq!(call(&mut d, &mut p, m).op, OK);
        assert_eq!(mode(&mut d, &mut p), Mode::Prompt);
        // it comes in on its one movement (`ask_frame`): at its place within 0.505 s
        for _ in 0..34 {
            p.now += 16_700_000;
            d.tick(&mut p);
        }
        let ask = d.ui.prompt.expect("the prompt");
        assert_eq!(ask.why(), &why[..]);
        assert_eq!(ask.picture(), Some(&b"compass"[..]));
        // (9 Dec, the owner: "this black bar at the top that says System: delete that") no strip:
        // the band as it stands, the time and the battery in its own ink over the app under the scrim
        assert_eq!((0..W).filter(|&x| p.pixel(x, 30) == 0xff17_1717).count(), 0, "no strip, layer {layer}");
        let dark = |x0: u32, x1: u32, y0: u32, y1: u32| (y0..y1).flat_map(|y| (x0..x1).map(move |x| (x, y))).filter(|&(x, y)| p.pixel(x, y) & 0xff < 0x30 && (p.pixel(x, y) >> 16) & 0xff < 0x30).count();
        assert!(dark(48, 110, 16, 48) > 200, "the time in ink, layer {layer}");
        assert!(dark(618, 668, 20, 44) > 600, "the battery in ink");
        assert!((0..trusted::BAND_H).all(|y| p.pixel(2, y) != ui::ACCENT));
        assert_eq!(p.pixel(360, 8), ui::ACCENT, "small compositor-owned trust cue");
        // the picture (#3a3a3a, 64 square 20 over the question) and why, grey, under the question
        assert!((892..1020).any(|y| (296..424).any(|x| p.pixel(x, y) == 0xff3a_3a3a)), "the picture");
        let grey = (1164..1244).flat_map(|y| (60..660).map(move |x| (x, y))).filter(|&(x, y)| matches!(p.pixel(x, y) & 0xff, 0x60..=0x80)).count();
        assert!(grey > 300, "why it asks: {grey}");
        // the next prompt starts without them
        assert_eq!(d.words, trusted::Words::NONE);
    }
}

#[test]
fn settings_sets_a_passcode_on_displays_pad_and_the_screen_going_off_locks() {
    settings_sets_a_passcode_on_displays_pad_and_the_screen_going_off_locks_on(false)
}
#[test]
fn settings_sets_a_passcode_on_displays_pad_and_the_screen_going_off_locks_with_the_hardware_layer() {
    settings_sets_a_passcode_on_displays_pad_and_the_screen_going_off_locks_on(true)
}
fn settings_sets_a_passcode_on_displays_pad_and_the_screen_going_off_locks_on(layer: bool) {
    let (mut d, mut p) = phone_with(None, layer);
    let mut m = Message::new(EXECUTE, SCREEN_PASSCODE, 1);
    m.put_text(&core::array::from_fn::<u8, 32, _>(|i| i as u8 * 7 + 1));
    let r = d.call(&mut p, OPEN, m);
    assert_eq!((r.op, r.arg), (OK, N));
    assert_eq!(mode(&mut d, &mut p), Mode::Entry);
    enter(&mut d, &mut p, "4826");
    let ev = enter(&mut d, &mut p, "4826");
    assert_eq!(ev & EV_CHANGED, EV_CHANGED);
    assert!(d.state(&mut p) & ST_PIN_SET != 0 && p.keys.pin.is_some());
    // Runtime's worker blanks the screen before sleep: that locks.
    assert_eq!(d.call(&mut p, RUNTIME_BADGE, Message::new(EXECUTE, POWER, 1)).op, OK);
    assert!(d.state(&mut p) & ST_LOCKED != 0);
    assert!(p.panel().iter().all(|&px| px == 0), "the blank");
    // Back on, the lock screen is what shows.
    sync(&mut d, &mut p, SYNC_FOCUSED | SYNC_APP, "NOTES");
    assert_eq!(p.pixel(45, 805), ui::PANEL);
    // An all-zero salt (no random generator) is refused.
    let (mut d, mut p) = phone_with(None, layer);
    assert_eq!(d.call(&mut p, OPEN, Message::new(EXECUTE, SCREEN_PASSCODE, 1)).op, INVALID);
}

/// An owner's manifest as far as an approval covers it (system/package-manager/ota.rs).
fn owners_manifest(name: &str, key: u8) -> [u8; 224] {
    let mut b = [0u8; 224];
    b[..4].copy_from_slice(b"VOT1");
    b[4] = 3;
    b[128..132].copy_from_slice(b"OWN1");
    b[132..197].fill(key);
    b[132] = 4;
    b[197] = name.len() as u8;
    b[198..198 + name.len()].copy_from_slice(name.as_bytes());
    b
}
const SYSTEM_PID: u32 = 77;
/// The Open Runtime asks for one of the prompts about a whole system, with words of its own that
/// count for nothing.
fn ask_system(d: &mut Display, p: &mut Phone, cap: u32) -> u32 {
    let mut m = Message::new(EXECUTE, SCREEN_PROMPT, cap).with_arg(SYSTEM_PID);
    m.put_text(b"VIOLET SYSTEM UPDATE");
    call(d, p, m).op
}
/// A tap on a prompt's button; the events the next SYNC gives.
fn press(d: &mut Display, p: &mut Phone, button: u8) -> u32 {
    let [x, y, w, h] = trusted::prompt_rect(button);
    assert!(tap(d, p, (x + w / 2) as i32, (y + h / 2) as i32).is_empty());
    heard(d, p)
}
/// What the Open Runtime hears of the prompt's answer.
fn heard(d: &mut Display, p: &mut Phone) -> u32 {
    let r = sync(d, p, SYNC_FOCUSED, "");
    if r.arg & EV_ANSWER != 0 {
        assert_eq!(u32::from_le_bytes(r.data[..4].try_into().unwrap()), SYSTEM_PID);
    }
    r.arg & (EV_ANSWER | EV_ALLOW)
}
const YES: u32 = EV_ANSWER | EV_ALLOW;

#[test]
fn an_owners_system_is_asked_about_in_storages_words_and_approved_by_display() {
    let (mut d, mut p) = phone(None);
    // Nothing waits in Storage: nothing to ask about.
    assert_eq!(ask_system(&mut d, &mut p, trusted::CAP_OWNER_OS), INVALID);
    let own = owners_manifest("Studio Mac", 7);
    p.systems.manifest = Some(own);
    assert_eq!(ask_system(&mut d, &mut p, trusted::CAP_OWNER_OS), OK);
    let ask = d.ui.prompt.unwrap();
    let key = trusted::sha256(&[&own[132..197]]);
    assert_eq!(ask.title(), b"Studio Mac");
    assert_eq!(std::str::from_utf8(&ask.key).unwrap(), format!("{:02X}{:02X}-{:02X}{:02X}", key[0], key[1], key[2], key[3]));
    assert!(ask.why().is_empty() && p.pixel(50, trusted::PROMPT_Y + 20) == ui::PANEL);
    // One at a time, and nothing is approved before the answer.
    assert_eq!(ask_system(&mut d, &mut p, trusted::CAP_OWNER_OS), DENIED);
    assert_eq!(call(&mut d, &mut p, Message::new(EXECUTE, SCREEN_PROMPT, trusted::CAP_MIC).with_arg(SYSTEM_PID)).op, DENIED);
    assert_eq!((heard(&mut d, &mut p), p.systems.approved), (0, None));
    // No passcode is set: the answer is enough.
    assert_eq!(press(&mut d, &mut p, trusted::ALLOW), YES);
    assert_eq!(p.systems.approved, Some(trusted::sha256(&[&own])));
    assert_eq!((heard(&mut d, &mut p), mode(&mut d, &mut p)), (0, Mode::App));

    // Refused, and replaced in Storage while the prompt is up: not approved, whatever changed.
    p.systems.approved = None;
    assert_eq!(ask_system(&mut d, &mut p, trusted::CAP_OWNER_OS), OK);
    assert_eq!((press(&mut d, &mut p, trusted::DENY), p.systems.approved), (EV_ANSWER, None));
    for other in [Some(owners_manifest("Other Mac", 7)), Some(owners_manifest("Studio Mac", 8)), None] {
        p.systems.manifest = Some(own);
        assert_eq!(ask_system(&mut d, &mut p, trusted::CAP_OWNER_OS), OK);
        p.systems.manifest = other;
        assert_eq!((press(&mut d, &mut p, trusted::ALLOW), p.systems.approved), (EV_ANSWER, None));
    }
    // A manifest that is not a well-formed owner's one raises nothing; one with no name says so.
    let mut bad = own;
    bad[4] = 1;
    p.systems.manifest = Some(bad);
    assert_eq!(ask_system(&mut d, &mut p, trusted::CAP_OWNER_OS), INVALID);
    p.systems.manifest = Some(owners_manifest("", 7));
    assert_eq!(ask_system(&mut d, &mut p, trusted::CAP_OWNER_OS), OK);
    assert!(d.ui.prompt.unwrap().title().is_empty());
}

#[test]
fn an_answer_not_collected_is_not_the_next_systems() {
    let (mut d, mut p) = phone(None);
    for button in [trusted::ALLOW, trusted::DENY] {
        p.systems.manifest = Some(owners_manifest("Studio Mac", 7));
        assert_eq!(ask_system(&mut d, &mut p, trusted::CAP_OWNER_OS), OK);
        let [x, y, w, h] = trusted::prompt_rect(button);
        tap(&mut d, &mut p, (x + w / 2) as i32, (y + h / 2) as i32);
        // Before the Open Runtime's next SYNC another manifest takes its place and is asked about.
        assert_eq!(call(&mut d, &mut p, Message::new(EXECUTE, SCREEN_PROMPT, 0).with_arg(SYSTEM_PID)).op, OK);
        p.systems.manifest = Some(owners_manifest("Studio Mac", 8));
        p.systems.approved = None;
        assert_eq!(ask_system(&mut d, &mut p, trusted::CAP_OWNER_OS), OK);
        assert_eq!((heard(&mut d, &mut p), mode(&mut d, &mut p)), (0, Mode::Prompt));
        assert_eq!((press(&mut d, &mut p, trusted::DENY), p.systems.approved), (EV_ANSWER, None));
    }
}

#[test]
fn a_system_is_approved_only_with_the_passcode_where_there_is_one() {
    let (mut d, mut p) = phone(Some("4826"));
    let own = owners_manifest("Studio Mac", 7);
    p.systems.manifest = Some(own);
    assert_eq!(ask_system(&mut d, &mut p, trusted::CAP_OWNER_OS), DENIED, "locked");
    enter(&mut d, &mut p, "4826");
    assert_eq!(mode(&mut d, &mut p), Mode::App);
    let begin = |d: &mut Display, p: &mut Phone| {
        assert_eq!(ask_system(d, p, trusted::CAP_OWNER_OS), OK);
        assert_eq!(press(d, p, trusted::ALLOW), 0, "Allow alone is no answer yet");
        assert_eq!((mode(d, p), d.ui.pass.title()), (Mode::Entry, "PASSCODE TO ALLOW"));
        assert_eq!(p.systems.approved, None);
    };
    // Wrong, the pad asks again; right, it is approved, and the phone's passcode is as it was.
    begin(&mut d, &mut p);
    let ev = enter(&mut d, &mut p, "1111");
    assert_eq!((ev & EV_WRONG, ev & EV_ANSWER, mode(&mut d, &mut p)), (EV_WRONG, 0, Mode::Entry));
    assert_eq!((p.systems.approved, p.keys.failures), (None, 1));
    let ev = enter(&mut d, &mut p, "4826");
    assert_eq!(ev & (YES | EV_CHANGED | EV_OPENED), YES);
    assert_eq!((p.systems.approved, mode(&mut d, &mut p)), (Some(trusted::sha256(&[&own])), Mode::App));

    // CANCEL on the pad; the screen going off; a lock; a built-in app in front; the Open Runtime
    // taking it down; the manifest replaced while the pad is up.
    let mut off = |how: &dyn Fn(&mut Display, &mut Phone), answer: u32| {
        sync(&mut d, &mut p, SYNC_FOCUSED, "");
        if d.ui.pass.locked {
            enter(&mut d, &mut p, "4826");
        }
        p.systems.manifest = Some(own);
        p.systems.approved = None;
        begin(&mut d, &mut p);
        how(&mut d, &mut p);
        assert_eq!((heard(&mut d, &mut p), p.systems.approved), (answer, None));
        assert!(d.ui.prompt.is_none() && d.ui.pass.step != Some(trusted::Step::Approve));
    };
    off(&|d, p| key(d, p, 12), EV_ANSWER);
    off(&|d, p| assert_eq!(d.call(p, RUNTIME_BADGE, Message::new(EXECUTE, POWER, 1)).op, OK), EV_ANSWER);
    off(&|d, p| assert_eq!(call(d, p, Message::new(EXECUTE, SCREEN_LOCK, 0)).op, OK), EV_ANSWER);
    off(&|d, p| assert_eq!(sync(d, p, 0, "").arg & YES, EV_ANSWER), 0);
    off(&|d, p| assert_eq!(call(d, p, Message::new(EXECUTE, SCREEN_PROMPT, 0).with_arg(SYSTEM_PID)).op, OK), 0);
    off(&|d, p| {
        p.systems.manifest = Some(owners_manifest("Studio Mac", 8));
        assert_eq!(enter(d, p, "4826") & YES, EV_ANSWER);
    }, 0);

    // Five wrong passcodes are five here too: the pad waits as the lock screen does.
    p.systems.manifest = Some(own);
    begin(&mut d, &mut p);
    for _ in 0..trusted::FREE_ATTEMPTS {
        enter(&mut d, &mut p, "1111");
    }
    let tried = p.keys.requests.len();
    assert_eq!(enter(&mut d, &mut p, "4826") & EV_ANSWER, 0);
    assert_eq!((p.keys.requests.len(), p.systems.approved, d.ui.pass.note), (tried, None, "WAIT"));
    p.now += 31_000_000_000;
    assert_eq!(enter(&mut d, &mut p, "4826") & YES, YES);
}

#[test]
fn without_a_passcode_the_screen_going_off_is_a_no() {
    let (mut d, mut p) = phone(None);
    p.systems.manifest = Some(owners_manifest("Studio Mac", 7));
    assert_eq!(ask_system(&mut d, &mut p, trusted::CAP_OWNER_OS), OK);
    assert_eq!(d.call(&mut p, RUNTIME_BADGE, Message::new(EXECUTE, POWER, 1)).op, OK);
    assert_eq!(ask_system(&mut d, &mut p, trusted::CAP_OWNER_OS), DENIED, "asleep");
    assert_eq!((heard(&mut d, &mut p), mode(&mut d, &mut p)), (EV_ANSWER, Mode::App));
    assert_eq!(p.systems.approved, None);
    // The passcode pad of Settings is not this one: the prompt goes when it comes up.
    assert_eq!(ask_system(&mut d, &mut p, trusted::CAP_OWNER_OS), OK);
    let mut m = Message::new(EXECUTE, SCREEN_PASSCODE, 1);
    m.put_text(&core::array::from_fn::<u8, 32, _>(|i| i as u8 * 7 + 1));
    assert_eq!(call(&mut d, &mut p, m).op, OK);
    assert!(d.ui.prompt.is_none() && mode(&mut d, &mut p) == Mode::Entry);
    assert_eq!(ask_system(&mut d, &mut p, trusted::CAP_OWNER_OS), DENIED, "the pad is up");
    assert_eq!(heard(&mut d, &mut p), EV_ANSWER);
}

#[test]
fn going_back_is_asked_only_when_there_is_a_system_to_go_back_to() {
    let (mut d, mut p) = phone(Some("4826"));
    sync(&mut d, &mut p, SYNC_FOCUSED, "");
    enter(&mut d, &mut p, "4826");
    let can = |d: &mut Display, p: &mut Phone| call(d, p, Message::new(EXECUTE, SCREEN_OS_BACK, 0)).arg;
    assert_eq!(can(&mut d, &mut p), 0);
    assert_eq!(ask_system(&mut d, &mut p, trusted::CAP_OS_BACK), INVALID);
    p.systems.back = true;
    assert_eq!(can(&mut d, &mut p), 1);
    assert_eq!(ask_system(&mut d, &mut p, trusted::CAP_OS_BACK), OK);
    assert_eq!(press(&mut d, &mut p, trusted::ALLOW), 0);
    assert!(!p.systems.back_approved);
    assert_eq!(enter(&mut d, &mut p, "4826") & YES, YES);
    assert!(p.systems.back_approved && !p.systems.asked.contains(&1));
}

/// USB access as the switch in Settings asks for it and as the cable reads it.
const ON: u32 = USB_TAG | USB_ON | USB_UNLOCKED | USB_CLEAR;
fn usb_off(d: &mut Display, p: &mut Phone) -> u32 {
    call(d, p, Message::new(EXECUTE, SCREEN_USB, 0)).op
}
/// Time passes (each tick as the phone's timer would bring it).
fn pass(d: &mut Display, p: &mut Phone, ms: u64) {
    for _ in 0..ms.div_ceil(10) {
        p.now += 10_000_000;
        d.tick(p);
    }
}

#[test]
fn usb_access_is_off_until_the_person_says_yes_with_the_passcode() {
    let (mut d, mut p) = phone(Some("4826"));
    sync(&mut d, &mut p, SYNC_FOCUSED, "");
    pass(&mut d, &mut p, 400);
    // Locked since boot: nothing, not even that the phone is set up.
    assert_eq!(p.usb_word, USB_TAG);
    assert_eq!(ask_system(&mut d, &mut p, trusted::CAP_USB), DENIED, "asked over the lock screen");
    enter(&mut d, &mut p, "4826");
    pass(&mut d, &mut p, 400);
    assert_eq!(p.usb_word, USB_TAG | USB_UNLOCKED | USB_CLEAR);
    assert_eq!(d.state(&mut p) & ST_USB, 0);

    // No, and a wrong passcode, and an allow without one: still off.
    assert_eq!(ask_system(&mut d, &mut p, trusted::CAP_USB), OK);
    assert_eq!((press(&mut d, &mut p, trusted::DENY), p.keys.usb), (EV_ANSWER, false));
    assert_eq!(ask_system(&mut d, &mut p, trusted::CAP_USB), OK);
    assert_eq!((press(&mut d, &mut p, trusted::ALLOW), p.keys.usb, d.ui.pass.usb), (0, false, false));
    enter(&mut d, &mut p, "1111");
    assert!(!p.keys.usb && !d.ui.pass.usb && p.usb_word & (USB_ON | USB_CLEAR) == 0);
    p.now += 60_000_000_000;
    assert_eq!(enter(&mut d, &mut p, "4826") & YES, YES);
    assert!(p.keys.usb && d.ui.pass.usb);
    pass(&mut d, &mut p, 400);
    assert_eq!(p.usb_word, ON);
    assert!(d.state(&mut p) & ST_USB != 0);
    // It is on: there is nothing to ask.
    assert_eq!(ask_system(&mut d, &mut p, trusted::CAP_USB), DENIED);

    // Locked, nothing may look or tap; unlocked again, it is still on.
    call(&mut d, &mut p, Message::new(EXECUTE, SCREEN_LOCK, 0));
    assert_eq!(p.usb_word, USB_TAG | USB_ON);
    assert_eq!(d.state(&mut p) & ST_USB, 0);
    enter(&mut d, &mut p, "4826");
    pass(&mut d, &mut p, 400);
    assert_eq!(p.usb_word, ON);

    // Off needs nothing and is at once.
    assert_eq!(usb_off(&mut d, &mut p), OK);
    assert_eq!((p.usb_word & USB_ON, p.keys.usb, d.ui.pass.usb), (0, false, false));
}

#[test]
fn usb_access_is_kept_and_unknown_until_the_volume_is_open() {
    for pin in [None, Some("4826")] {
        let (_, mut p) = phone(pin);
        p.keys.usb = true;
        let mut d = Display::new();
        sync(&mut d, &mut p, SYNC_FOCUSED | SYNC_APP, "NOTES");
        if pin.is_some() {
            assert_eq!(p.usb_word & (USB_ON | USB_UNLOCKED | USB_SETUP), 0);
            enter(&mut d, &mut p, "4826");
        }
        pass(&mut d, &mut p, 400);
        // (a phone with no passcode may still be set up from a computer: USB_SETUP)
        assert_eq!(p.usb_word & !USB_SETUP, ON);
        assert_eq!(p.usb_word & USB_SETUP != 0, pin.is_none());
    }
    // No disk: nothing could be kept, so it is never on, and nothing asks.
    let mut p = Phone::new();
    p.no_disk = true;
    let mut d = Display::new();
    sync(&mut d, &mut p, SYNC_FOCUSED, "");
    pass(&mut d, &mut p, 400);
    assert_eq!(ask_system(&mut d, &mut p, trusted::CAP_USB), INVALID, "Settings says why it cannot");
    assert_eq!(p.usb_word, USB_TAG | USB_UNLOCKED | USB_CLEAR);
}

#[test]
fn usb_access_that_cannot_be_kept_is_not_turned_on_and_is_off_for_now() {
    let (mut d, mut p) = phone(None);
    p.keys.usb_stuck = true;
    assert_eq!(ask_system(&mut d, &mut p, trusted::CAP_USB), OK);
    assert_eq!(press(&mut d, &mut p, trusted::ALLOW), EV_ANSWER, "it was said to be on");
    assert!(!d.ui.pass.usb && p.usb_word & USB_ON == 0);
    // Kept on, and the disk takes no change: off for now, and said so; off it stays.
    p.keys.usb = true;
    let mut d = Display::new();
    sync(&mut d, &mut p, SYNC_FOCUSED, "");
    assert!(p.usb_word & USB_ON != 0);
    assert_eq!(usb_off(&mut d, &mut p), INVALID);
    assert_eq!(p.usb_word & USB_ON, 0);
    pass(&mut d, &mut p, 400);
    assert_eq!((p.usb_word & USB_ON, d.state(&mut p) & ST_USB), (0, 0));
    // The same while it is asked for: the question goes away.
    p.keys.usb_stuck = false;
    usb_off(&mut d, &mut p);
    assert_eq!(ask_system(&mut d, &mut p, trusted::CAP_USB), OK);
    assert_eq!(usb_off(&mut d, &mut p), OK);
    assert_eq!((mode(&mut d, &mut p), p.keys.usb), (Mode::App, false));
}

/// Before the first pixel of the pad, the lock screen or a question is on the glass, the cable
/// has been told it may not look; it may again only once the last of it is gone, and a while more.
#[test]
fn the_cable_is_told_before_the_pad_or_a_question_is_drawn() {
    for layer in [false, true] {
        for studio in [false, true] {
            let (mut d, mut p) = phone_with(Some("4826"), layer);
            enter(&mut d, &mut p, "4826");
            let mut m = Message::new(EXECUTE, SCREEN_SYNC, SYNC_FOCUSED | SYNC_APP);
            m.put_text(b"Notes");
            m.tail[7] = (studio as u8) << 1;
            call(&mut d, &mut p, m);
            show(&mut d, &mut p, Rect::new(0, 0, W, H));
            pass(&mut d, &mut p, 1000);
            assert!(p.usb_word & USB_CLEAR != 0);
            p.clean = (0..60).map(|k| (k % 6 * 120 + 60, 200 + k / 6 * 130)).map(|(x, y)| (x, y, p.pixel(x, y))).collect();
            assert!(p.clean.iter().all(|&(x, y, c)| p.surface[(y * W + x) as usize] == c), "the app is not what is shown");

            let ups: [(&str, Message); 4] = [
                ("the lock screen", Message::new(EXECUTE, SCREEN_LOCK, 0)),
                ("an app's question", {
                    let mut m = Message::new(EXECUTE, SCREEN_PROMPT, trusted::CAP_MIC).with_arg(SYSTEM_PID);
                    m.put_text(b"Notes");
                    m
                }),
                ("the passcode pad", {
                    let mut m = Message::new(EXECUTE, SCREEN_PASSCODE, 1);
                    m.put_text(&core::array::from_fn::<u8, 32, _>(|i| i as u8 * 7 + 1));
                    m
                }),
                ("the question about USB access", Message::new(EXECUTE, SCREEN_PROMPT, trusted::CAP_USB).with_arg(SYSTEM_PID)),
            ];
            for (what, up) in ups {
                assert_eq!(call(&mut d, &mut p, up).op, OK, "{what}");
                assert_eq!(p.usb_word & USB_CLEAR, 0, "{what}");
                pass(&mut d, &mut p, 700);
                assert_eq!(p.usb_word & USB_CLEAR, 0, "{what}");
                assert!(p.clean.iter().any(|&(x, y, c)| p.pixel(x, y) != c), "{what} is not on the glass");
                match mode(&mut d, &mut p) {
                    Mode::Lock => {
                        enter(&mut d, &mut p, "4826");
                    }
                    Mode::Prompt => {
                        press(&mut d, &mut p, trusted::DENY);
                    }
                    _ => {
                        let [x, y, w, h] = trusted::pad_rect(12);
                        tap(&mut d, &mut p, (x + w / 2) as i32, (y + h / 2) as i32);
                    }
                }
                assert_eq!(mode(&mut d, &mut p), Mode::App, "{what}");
                assert_eq!(p.usb_word & USB_CLEAR, 0, "{what}: told at once");
                // the runtime draws again what system UI covered
                show(&mut d, &mut p, Rect::new(0, 0, W, H));
                pass(&mut d, &mut p, 1200);
                assert!(p.usb_word & USB_CLEAR != 0, "{what}: never told it has gone");
                assert!(p.shown_to_usb.is_empty(), "{what}: layer {layer} studio {studio}");
            }
        }
    }
}

#[test]
fn a_try_is_approved_as_one_and_kept_without_the_passcode() {
    let (mut d, mut p) = phone(Some("4826"));
    p.systems.manifest = Some(owners_manifest("Studio Mac", 7));
    p.systems.held = true;
    for cap in [trusted::CAP_OWNER_TRY, trusted::CAP_OS_KEEP] {
        assert_eq!(ask_system(&mut d, &mut p, cap), DENIED, "locked");
    }
    sync(&mut d, &mut p, SYNC_FOCUSED, "");
    enter(&mut d, &mut p, "4826");
    // Trying: the Mac's name, its key and the passcode, as for an install, and Storage hears which.
    for (cap, as_try) in [(trusted::CAP_OWNER_TRY, true), (trusted::CAP_OWNER_OS, false)] {
        assert_eq!(ask_system(&mut d, &mut p, cap), OK);
        assert_eq!((d.ui.prompt.unwrap().title(), d.ui.prompt.unwrap().key[4]), (&b"Studio Mac"[..], b'-'));
        assert_eq!(press(&mut d, &mut p, trusted::ALLOW), 0);
        assert_eq!(enter(&mut d, &mut p, "4826") & YES, YES);
        assert_eq!((p.systems.approved.take().is_some(), p.systems.as_try), (true, as_try));
    }
    // Keeping: the person's button on Display's own prompt, and no more.
    assert_eq!(ask_system(&mut d, &mut p, trusted::CAP_OS_KEEP), OK);
    assert_eq!((press(&mut d, &mut p, trusted::DENY), p.systems.kept), (EV_ANSWER, false));
    assert_eq!(ask_system(&mut d, &mut p, trusted::CAP_OS_KEEP), OK);
    assert_eq!((press(&mut d, &mut p, trusted::ALLOW), p.systems.kept, mode(&mut d, &mut p)), (YES, true, Mode::App));
    // Nothing to keep: no prompt. Gone by the time of the answer: not kept, and not told so.
    p.systems.kept = false;
    assert_eq!(ask_system(&mut d, &mut p, trusted::CAP_OS_KEEP), OK);
    p.systems.held = false;
    assert_eq!((press(&mut d, &mut p, trusted::ALLOW), p.systems.kept), (EV_ANSWER, false));
    assert_eq!(ask_system(&mut d, &mut p, trusted::CAP_OS_KEEP), INVALID);
}

#[test]
fn nobody_else_may_call_display_as_the_open_runtime() {
    let (mut d, mut p) = phone(Some("1357"));
    // Built-in apps reach Display only through Runtime's worker, whose
    // badge never carries the Open Runtime's requests.
    for badge in [0, 1, 9, 22, 25] {
        assert_eq!(d.call(&mut p, badge, Message::new(EXECUTE, SCREEN_LOCK, 0)).op, DENIED);
    }
    assert_eq!(d.call(&mut p, RUNTIME_BADGE, Message::new(EXECUTE, SCREEN_SHOW, 0)).op, INVALID);
}

#[test]
fn no_disk_means_nothing_was_kept() {
    let mut p = Phone::new();
    p.no_disk = true;
    let mut d = Display::new();
    let st = sync(&mut d, &mut p, SYNC_FOCUSED, "").value;
    assert!(st & ST_OPENED != 0 && st & ST_LOCKED == 0);
    let _ = server::key_call(&mut p, vfsproto::UNLOCK, &[0; vfsproto::ENTROPY]);
}

/// A key of the pad pressed and lifted through Touch's ring, with nothing
/// from the Open Runtime: Display reads it on Touch's signal.
fn ring_key(d: &mut Display, p: &mut Phone, n: usize) {
    let [x, y, w, h] = trusted::pad_rect(n);
    let (x, y) = ((x + w / 2) as i32, (y + h / 2) as i32);
    p.now += 800_000_000;
    p.ring.push_back((x, y, true));
    assert!(!d.touch_arrived(p), "the Open Runtime was woken for a key of the lock screen");
    assert_eq!(d.state(p) & ST_DOWN, 0, "the Open Runtime was told a key is held");
    p.now += 100_000_000;
    p.ring.push_back((x, y, false));
    assert!(!d.touch_arrived(p));
}

#[test]
fn the_lock_screen_works_with_no_call_from_the_open_runtime() {
    let (mut d, mut p) = phone(Some("2468"));
    p.ring_live = true;
    assert_eq!(mode(&mut d, &mut p), Mode::Lock);
    // Display passes on its own while the lock screen is up.
    assert_eq!(d.next_tick_ms(p.now, true), Some(250));
    assert_eq!(d.next_tick_ms(p.now, false), Some(16));
    for c in "2468".bytes() {
        ring_key(&mut d, &mut p, (c - b'1') as usize);
    }
    ring_key(&mut d, &mut p, 11);
    // The check runs in slices on Display's own passes (this clock stands
    // still within one, so the first may finish it).
    for _ in 0..100 {
        if d.state(&mut p) & ST_CHECKING == 0 {
            break;
        }
        assert_eq!(d.next_tick_ms(p.now, true), Some(8));
        p.now += 8_000_000;
        d.tick(&mut p);
    }
    assert_eq!(mode(&mut d, &mut p), Mode::App);
    // Open, a report is the Open Runtime's to ask for: it is woken, and
    // while its finger is down it is told so.
    p.ring.push_back((360, 800, true));
    assert!(d.touch_arrived(&mut p));
    assert_eq!(p.ring.len(), 1, "Display read the Open Runtime's touch itself");
    let r = d.call(&mut p, OPEN, Message::new(EXECUTE, SCREEN_TOUCH, 0));
    assert_eq!(r.arg, 1);
    assert!(r.value & ST_DOWN != 0);
}

#[test]
fn an_idle_legacy_controller_cannot_release_a_held_host_touch() {
    let (mut d, mut p) = phone(None);
    p.ring_live = true;
    p.authoritative_ring = true;
    p.ring.push_back((360, 655, true));

    let request = Message::new(EXECUTE, SCREEN_TOUCH, TOUCH_SAMPLE);
    let down = d.call(&mut p, OPEN, request);
    assert_eq!(down.arg, 1);
    assert_ne!(down.value & ST_DOWN, 0);
    // The unrelated legacy touch controller is idle. A liveness poll must not
    // invent an UP while the host ring is holding the same finger down.
    p.now += 500_000_000;
    let held = d.call(&mut p, OPEN, request);
    assert_eq!(held.arg, 0);
    assert_ne!(held.value & ST_DOWN, 0);

    p.ring.push_back((360, 1200, true));
    let moved = d.call(&mut p, OPEN, request);
    assert_eq!(moved.arg, 1);
    assert_ne!(moved.value & ST_DOWN, 0);
    p.ring.push_back((360, 1200, false));
    let up = d.call(&mut p, OPEN, request);
    assert_eq!(up.arg, 1);
    assert_eq!(up.value & ST_DOWN, 0);
}

#[test]
fn the_open_runtime_never_sees_a_finger_on_the_lock_screen() {
    let (mut d, mut p) = phone(Some("1357"));
    // Sampled the way QEMU's Touch is, and through the Open Runtime's own calls.
    p.finger = Some((140, 870));
    let r = d.call(&mut p, OPEN, Message::new(EXECUTE, SCREEN_TOUCH, TOUCH_SAMPLE));
    assert_eq!(r.arg, 0);
    assert_eq!(r.value & ST_DOWN, 0, "a key held on the lock screen showed in the state word");
    assert_eq!(sync(&mut d, &mut p, SYNC_FOCUSED, "").value & ST_DOWN, 0);
    p.finger = None;
    d.call(&mut p, OPEN, Message::new(EXECUTE, SCREEN_TOUCH, TOUCH_SAMPLE));
    // Display's own pass samples too, and says nothing either.
    p.now += 1_000_000_000;
    p.finger = Some((140, 870));
    d.tick(&mut p);
    assert_eq!(d.state(&mut p) & ST_DOWN, 0);
}

#[test]
fn the_idle_lock_does_not_wait_for_the_open_runtime() {
    let (mut d, mut p) = phone(Some("1357"));
    assert_eq!(enter(&mut d, &mut p, "1357") & EV_OPENED, EV_OPENED);
    assert_eq!(mode(&mut d, &mut p), Mode::App);
    // Unlocked, Display's timer is set for the idle lock (a minute at most
    // at a time), and for just after it once it is near.
    assert_eq!(d.next_tick_ms(p.now, true), Some(60_001));
    let at = d.touched_ns + trusted::AUTO_LOCK_NS;
    assert_eq!(d.next_tick_ms(at - 2_000_000_000, true), Some(2_001));
    // A client that only presents, and never syncs, still meets it.
    p.now += trusted::AUTO_LOCK_NS + 1;
    assert_eq!(show(&mut d, &mut p, Rect::new(0, 600, W, 700)).op, BUSY);
    assert!(d.state(&mut p) & ST_LOCKED != 0 && mode(&mut d, &mut p) == Mode::Lock);
    // And one that calls nothing at all: Display's own pass locks.
    let (mut d, mut p) = phone(Some("1357"));
    enter(&mut d, &mut p, "1357");
    assert!(d.state(&mut p) & ST_LOCKED == 0);
    p.now += trusted::AUTO_LOCK_NS + 1;
    d.tick(&mut p);
    assert!(d.state(&mut p) & ST_LOCKED != 0);
    assert_eq!(p.pixel(45, 805), ui::PANEL, "the lock screen is drawn");
    assert_eq!(sync(&mut d, &mut p, SYNC_FOCUSED, "").arg & EV_IDLE, EV_IDLE, "the Open Runtime is told why");
}

#[test]
fn the_hardware_layer_shows_the_surface_below_the_band_without_a_copy() {
    let (mut d, mut p) = phone_with(None, true);
    assert_eq!(p.layer, Some(Rect::new(0, BAND_H, W, H)), "the layer is the client's rows, never the band's");
    assert_eq!(d.comp.layer, p.layer);
    p.surface.fill(0xffe0_1020);
    let before = p.screen.clone();
    p.cleaned_open.clear();
    let frames = d.comp.layer_frames;
    for r in [Rect::new(0, 0, W, H), Rect::new(100, 600, 300, 700)] {
        assert_eq!(show(&mut d, &mut p, r).op, OK);
    }
    assert_eq!(p.screen[..PIXELS], before[..PIXELS], "scanout was written for the client's rows");
    assert_eq!(d.comp.layer_frames, frames + 2);
    // Only the client's rows were cleaned for the panel, each one it named.
    assert_eq!(p.cleaned_open, vec![Rect::new(0, BAND_H, W, H), Rect::new(100, 600, 300, 700)]);
    assert!((BAND_H..H).all(|y| p.pixel(7, y) == 0xffe0_1020), "its rows are shown");
    assert!(!(0..BAND_H).any(|y| (0..W).any(|x| p.pixel(x, y) == 0xffe0_1020)), "its pixels reached the band");
}

#[test]
fn the_hardware_layer_goes_before_system_ui_is_shown_and_comes_back_after() {
    let (mut d, mut p) = phone_with(Some("1357"), true);
    let secret_px = 0xffe0_1020;
    p.surface.fill(secret_px);
    // Drawn and handed over while locked: kept, not shown.
    assert_eq!(show(&mut d, &mut p, Rect::new(0, 0, W, H)).op, BUSY);
    assert_eq!(mode(&mut d, &mut p), Mode::Lock);
    assert_eq!(p.layer, None, "the layer is on over the lock screen");
    for (x, y) in [(360, 10), (700, 1590)] {
        tap(&mut d, &mut p, x, y);
        assert_eq!(p.layer, None);
    }
    assert!(!p.panel().contains(&secret_px));
    assert_eq!(enter(&mut d, &mut p, "1357") & EV_OPENED, EV_OPENED);
    assert_eq!(p.layer, Some(Rect::new(0, BAND_H, W, H)));
    assert!(p.cleaned_open.contains(&Rect::new(0, BAND_H, W, H)), "the surface was not cleaned before the layer came on");
    assert_eq!(p.pixel(360, 800), secret_px);
    // A prompt: off while it is up, back after the answer.
    let mut m = Message::new(EXECUTE, SCREEN_PROMPT, trusted::CAP_MIC).with_arg(9);
    m.put_text(b"RECORDER");
    assert_eq!(d.call(&mut p, OPEN, m).op, OK);
    assert_eq!(p.layer, None);
    assert_eq!(p.pixel(50, trusted::PROMPT_Y + 20), ui::PANEL);
    // Around the box, the app's last frame, as without the layer: not what
    // scanout held from before the layer came on (the lock screen).
    for y in [BAND_H, trusted::PROMPT_Y - 40, trusted::PROMPT_Y + trusted::PROMPT_H + 10, H - 1] {
        assert_eq!(p.pixel(360, y), secret_px, "row {y} around the prompt");
    }
    let [x, y, w, h] = trusted::prompt_rect(trusted::ALLOW);
    p.now += 2_000_000_000;
    tap(&mut d, &mut p, (x + w / 2) as i32, (y + h / 2) as i32);
    sync(&mut d, &mut p, SYNC_FOCUSED, "");
    assert_eq!(mode(&mut d, &mut p), Mode::App);
    assert_eq!(p.layer, Some(Rect::new(0, BAND_H, W, H)));
    // The screen going off: off, and the blank is what the panel shows.
    assert_eq!(d.call(&mut p, RUNTIME_BADGE, Message::new(EXECUTE, POWER, 1)).op, OK);
    assert_eq!(p.layer, None);
    assert!(p.panel().iter().all(|&px| px == 0));
}

#[test]
fn around_a_prompt_the_panel_shows_the_same_with_the_hardware_layer_as_without() {
    let panel = |layer: bool| {
        let (mut d, mut p) = phone_with(Some("1357"), layer);
        enter(&mut d, &mut p, "1357");
        p.surface.fill(0xff11_2233);
        assert_eq!(show(&mut d, &mut p, Rect::new(0, 0, W, H)).op, OK);
        let mut m = Message::new(EXECUTE, SCREEN_PROMPT, trusted::CAP_MIC).with_arg(9);
        m.put_text(b"RECORDER");
        assert_eq!(d.call(&mut p, OPEN, m).op, OK);
        assert_eq!(mode(&mut d, &mut p), Mode::Prompt);
        assert_eq!(p.layer, None);
        p.panel()
    };
    let (copied, layered) = (panel(false), panel(true));
    assert_eq!(copied[(800 * W + 10) as usize], 0xff11_2233);
    assert!(copied == layered, "the prompt over an app looks different with the layer");
}

#[test]
fn the_idle_lock_hides_the_app_with_the_hardware_layer() {
    let (mut d, mut p) = phone_with(Some("1357"), true);
    let secret_px = 0xffe0_1020;
    p.surface.fill(secret_px);
    assert_eq!(show(&mut d, &mut p, Rect::new(0, 0, W, H)).op, BUSY);
    enter(&mut d, &mut p, "1357");
    assert!(p.layer.is_some());
    assert_eq!(p.pixel(360, 800), secret_px);
    p.now += trusted::AUTO_LOCK_NS + 1;
    d.tick(&mut p);
    assert_eq!(mode(&mut d, &mut p), Mode::Lock);
    assert_eq!(p.layer, None);
    assert!(!p.panel().contains(&secret_px), "the app shows through the lock screen");
}

#[test]
fn a_built_in_app_turns_the_hardware_layer_off_before_it_is_drawn() {
    let (mut d, mut p) = phone_with(None, true);
    assert!(p.layer.is_some());
    // The launcher's present (app 1, rows 0..400 of its surface), through Runtime's worker.
    let r = d.call(&mut p, RUNTIME_BADGE, Message::new(EXECUTE, PRESENT, 1).with_arg(400));
    assert_eq!(r.op, OK);
    assert_eq!(p.layer, None);
    assert_classic_panel(&p, 0xff00_ff00);
    // The Open Runtime no longer in front: its live surface is not shown either.
    let (mut d, mut p) = phone_with(None, true);
    p.surface.fill(0xff12_3456);
    assert_eq!(show(&mut d, &mut p, Rect::new(0, 0, W, H)).op, OK);
    sync(&mut d, &mut p, 0, "");
    assert_eq!(p.layer, None);
    p.surface.fill(0xff65_4321);
    assert_eq!(show(&mut d, &mut p, Rect::new(0, 0, W, H)).op, DENIED);
    assert_eq!(p.pixel(5, 800), 0xff12_3456, "what it showed last stays, as without the layer");
}

/// Display's answer to SHOW or BACK: (surface to draw next, may draw now, layer on).
fn answer(a: &Message) -> (usize, bool, bool) {
    (a.data[0] as usize, a.data[1] != 0, a.data[2] != 0)
}
fn back(d: &mut Display, p: &mut Phone) -> (usize, bool, bool) {
    answer(&d.call(p, OPEN, Message::new(EXECUTE, SCREEN_BACK, 0)))
}

#[test]
fn with_the_hardware_layer_the_panel_never_reads_the_surface_being_drawn() {
    let (mut d, mut p) = phone_with(None, true);
    assert!(p.layer.is_some());
    let mut shown = p.surface.clone();
    for (n, r) in [Rect::new(0, 0, W, H), Rect::new(100, 600, 300, 700), Rect::new(0, BAND_H, W, BAND_H + 32), Rect::new(0, 0, W, H)].into_iter().enumerate() {
        let (to, ready, layer) = back(&mut d, &mut p);
        assert!(ready && layer);
        assert_ne!(to, p.layer_buf, "frame {n}: the runtime is told to draw into the surface the panel reads");
        let front = p.layer_buf;
        p.surface.fill(0xff00_0100 * (n as u32 + 1));
        let a = show_only(&mut d, &mut p, r);
        assert_eq!(a.op, OK);
        // Handed over: it waits for the end of the panel's frame; until then
        // the panel reads the old front, and the runtime may draw nowhere.
        assert_eq!(answer(&a), (front, false, true));
        assert_eq!(back(&mut d, &mut p), (front, false, true));
        assert!(p.frame_wanted, "the end of the frame is not asked for");
        assert_eq!(p.layer_buf, front);
        assert_eq!(p.pixel(360, 800), shown[(800 * W + 360) as usize], "frame {n} reached the panel mid-frame");
        // The frame ends: the new surface is on the layer, the old one is the runtime's.
        assert!(d.comp.frame_done(&mut p, false));
        assert!(!p.frame_wanted);
        assert_eq!(p.layer_buf, to);
        assert_eq!(back(&mut d, &mut p), (front, true, true));
        shown = p.surface.clone();
        assert_eq!(p.pixel(360, 800), shown[(800 * W + 360) as usize]);
    }
    assert_eq!(d.comp.flips, 4);
    assert!(!d.comp.frame_done(&mut p, false), "a flip with nothing handed over");
}

#[test]
fn without_the_hardware_layer_the_runtime_draws_into_each_surface_in_turn() {
    let (mut d, mut p) = phone(None);
    let first = back(&mut d, &mut p);
    assert!(first.1 && !first.2);
    p.surface.fill(0xff44_5566);
    let a = show_only(&mut d, &mut p, Rect::new(0, 0, W, H));
    assert_eq!(answer(&a), (1 - first.0, true, false), "copied at once: the other surface is free");
    assert_eq!(p.pixel(360, 800), 0xff44_5566);
    assert!(!p.frame_wanted);
}

#[test]
fn a_prompt_over_the_app_shows_the_frame_that_waited_for_the_panel() {
    let (mut d, mut p) = phone_with(None, true);
    p.surface.fill(0xff11_2233);
    let a = show_only(&mut d, &mut p, Rect::new(0, 0, W, H));
    assert!(!answer(&a).1);
    // A prompt before the panel's frame ends: the layer goes, and around the
    // box the panel shows the frame just handed over, not the one before.
    let mut m = Message::new(EXECUTE, SCREEN_PROMPT, trusted::CAP_MIC).with_arg(9);
    m.put_text(b"RECORDER");
    assert_eq!(d.call(&mut p, OPEN, m).op, OK);
    assert_eq!(p.layer, None);
    assert!(!p.frame_wanted);
    for y in [BAND_H, trusted::PROMPT_Y - 40, H - 1] {
        assert_eq!(p.pixel(360, y), 0xff11_2233, "row {y} around the prompt");
    }
    // The runtime may draw into the other surface now; covered, its frames are kept, not shown.
    let (to, ready, layer) = back(&mut d, &mut p);
    assert!(ready && !layer);
    assert_eq!(Some(1 - to), d.comp.front);
    p.surface.fill(0xff99_8877);
    assert_eq!(show(&mut d, &mut p, Rect::new(0, 0, W, H)).op, BUSY);
    assert_eq!(p.pixel(360, H - 1), 0xff11_2233);
    // Answered: the layer comes back with the latest frame.
    let [x, y, w, h] = trusted::prompt_rect(trusted::ALLOW);
    p.now += 2_000_000_000;
    tap(&mut d, &mut p, (x + w / 2) as i32, (y + h / 2) as i32);
    sync(&mut d, &mut p, SYNC_FOCUSED, "");
    assert!(p.layer.is_some());
    assert_eq!(p.layer_buf, to);
    assert_eq!(p.pixel(360, 800), 0xff99_8877);
}

#[test]
fn a_surface_waiting_without_the_end_of_frame_signal_goes_on_the_layer_late() {
    let (mut d, mut p) = phone_with(None, true);
    let front = p.layer_buf;
    p.surface.fill(0xff22_2222);
    show_only(&mut d, &mut p, Rect::new(0, 0, W, H));
    p.now += 10_000_000;
    assert_eq!(back(&mut d, &mut p), (front, false, true), "flipped early, mid-frame");
    assert_eq!(d.next_tick_ms(p.now, false), Some(crate::display::FLIP_LATE_MS), "Display does not come back for it");
    p.now += 30_000_000;
    assert_eq!(back(&mut d, &mut p), (front, true, true));
    assert_eq!(p.layer_buf, 1 - front);
    assert_eq!((d.comp.flips, d.comp.late_flips), (1, 1));
}

#[test]
fn nothing_of_the_runtimes_surfaces_is_shown_before_it_hands_a_frame_over() {
    let mut p = Phone::new();
    p.layer_capable = true;
    p.surfaces = [vec![0xff12_0000; PIXELS], vec![0xff34_0000; PIXELS]];
    let mut d = Display::new();
    sync(&mut d, &mut p, SYNC_FOCUSED | SYNC_APP, "NOTES");
    assert_eq!(p.layer, None, "a surface on the layer before the runtime drew one");
    assert!(!p.panel().contains(&0xff12_0000) && !p.panel().contains(&0xff34_0000));
    assert_eq!(back(&mut d, &mut p), (0, true, false));
}

fn sync_voice(d: &mut Display, p: &mut Phone, flags: u32, title: &str, v_flags: u8, out_u8: u8, in_u8: u8) -> Message {
    let mut m = Message::new(EXECUTE, SCREEN_SYNC, flags);
    m.put_text(title.as_bytes());
    m.tail[4] = v_flags;
    m.tail[5] = out_u8;
    m.tail[6] = in_u8;
    m.tail[7] = 1 << 3; // Explicitly select Bars for the existing voice-bar assertions.
    call(d, p, m)
}

#[test]
fn header_uses_each_corners_background_and_reserves_contrast_on_orange() {
    let split = ui::header_colors(|x, _| if x < W/2 { 0xff000000 } else { 0xffffffff },
        ui::HeaderColors::INITIAL, true, Some(0xffffffff));
    assert!(ui::luma(split.left) > 200 && ui::luma(split.right) < 60);
    assert_eq!(split.fade, None);
    let orange = ui::header_colors(|_, _| 0xffff5a14, split, true, None);
    assert_ne!(orange.accent, 0xffff5a14);
    assert_eq!(orange.fade, None);

}

#[test]
fn the_blue_glow_replaces_only_the_live_agents_own_mic_dot() {
    let (mut d, mut p) = phone(None);
    p.surface.fill(ui::HOME_BAND_BG);
    show(&mut d, &mut p, Rect::new(0, 0, W, H));
    let glow = 5 << 3;
    let listening = VOICE_ACTIVE | VOICE_AGENT_MIC_ONLY;
    let mut draw = |voice: u8, style: u8, sensors: u32| {
        let mut m = Message::new(EXECUTE, SCREEN_SYNC, SYNC_FOCUSED | SYNC_APP | sensors);
        m.put_text(b"Home");
        m.tail[4] = voice;
        m.tail[7] = style | 6;
        p.now += 34_000_000;
        call(&mut d, &mut p, m);
        (p.pixel(190, 32), p.pixel(210, 32), p.pixel(W - 72, 0))
    };
    let lamp = 0xffff5a14;
    let both = SYNC_MIC | SYNC_CAM;
    let (mic, camera, blue) = draw(listening, glow, both);
    assert_ne!(mic, lamp);
    assert_eq!(camera, lamp);
    assert!(blue & 255 > (blue >> 16) & 255, "the blue edge remains visible at silence");
    assert_eq!(draw(VOICE_ACTIVE, glow, both).0, lamp, "another mic reader");
    assert_ne!(draw(listening, glow, both).0, lamp, "second reader closed");
    assert_eq!(draw(listening, glow | 128, both).0, lamp, "connecting without blue");
    assert_eq!(draw(listening | VOICE_MUTED, glow, both).0, lamp, "muted while still open");
    assert_eq!(draw(listening, 0, both).0, lamp, "dotted Edge");
    assert_eq!(draw(0, glow, SYNC_MIC).0, lamp, "recorder without a call");
    assert_ne!(draw(0, glow, 0).0, lamp);
}

#[cfg(band_over_app)]
#[test]
fn studio_voice_follows_both_channels_and_clears_the_edges() {
    let (mut d, mut p) = phone(None);
    let black = 0xff000000;
    p.surface.fill(black);
    show(&mut d, &mut p, Rect::new(0, 0, W, H));
    let send = |d: &mut Display, p: &mut Phone, flags, options: u8, out, input| {
        p.now += 34_000_000;
        let mut m = Message::new(EXECUTE, SCREEN_SYNC, SYNC_FOCUSED | SYNC_APP | SYNC_MIC | SYNC_CAM);
        m.put_text(b"Dots");
        m.tail[4] = flags;
        m.tail[5] = out;
        m.tail[6] = input;
        m.tail[7] = options | 2 | 4;
        m.data[31] = 128;
        m.data[24..28].copy_from_slice(&0x8000_0111u32.to_le_bytes());
        call(d, p, m);
    };
    let side = |p: &Phone, right: bool| (0..128).flat_map(|y| (0..180).map(move |x|
        p.pixel(if right { W-1-x } else { x }, y))).collect::<Vec<_>>();
    for style in 0..6 {
        send(&mut d, &mut p, 0, 0, 0, 0);
        let opt = style << 3 | 64;
        for _ in 0..16 { send(&mut d, &mut p, VOICE_ACTIVE, opt, 0, 0); }
        let (quiet_l, quiet_r) = (side(&p, false), side(&p, true));
        for _ in 0..16 { send(&mut d, &mut p, VOICE_ACTIVE, opt, 255, 0); }
        assert!(side(&p, false) != quiet_l, "agent responds, style {style}");
        assert!(side(&p, true) == quiet_r, "microphone is independent and still, style {style}");
        for _ in 0..16 { send(&mut d, &mut p, VOICE_ACTIVE, opt, 255, 255); }
        assert!(side(&p, true) != quiet_r, "microphone responds, style {style}");
        assert_ne!(p.pixel(190, 32), black, "mic lamp");
        assert_ne!(p.pixel(210, 32), black, "camera lamp");
        let tails = |p: &Phone| side(p, false)[72 * 180..].iter().any(|&px| px != black);
        assert_eq!(tails(&p), style == 0, "only Edge extends below the band");
        send(&mut d, &mut p, VOICE_ACTIVE, 8, 255, 255);
        assert!(!tails(&p), "no residual dots on style change");
        send(&mut d, &mut p, VOICE_ACTIVE | VOICE_MUTED, opt | 128, 255, 255);
        assert_ne!(p.pixel(W - 76, 32), black, "mute survives connection");
        send(&mut d, &mut p, VOICE_ACTIVE, opt, 255, 255);
        send(&mut d, &mut p, 0, 0, 0, 0);
        assert!(!tails(&p), "no residual dots on End");
    }
}

#[cfg(band_over_app)]
#[test]
fn alpha_layer_damage_repaints_header_from_the_pending_surface_immediately() {
    let mut p = Phone::new();
    p.layer_capable = true;
    p.layer_alpha = true;
    let mut d = Display::new();
    let mut m = Message::new(EXECUTE, SCREEN_SYNC, SYNC_FOCUSED | SYNC_APP);
    m.put_text(b"Dots");
    m.data[24..28].copy_from_slice(&((1u32 << 31) | 8 * 60 + 14).to_le_bytes());
    call(&mut d, &mut p, m);
    p.surface.fill(0xffff_ffff);
    show(&mut d, &mut p, Rect::new(0, 0, W, H));
    assert_eq!(p.layer, Some(Rect::new(0, 0, W, H)));

    let time_ink = |p: &Phone, bright: bool| {
        (16..48).flat_map(|y| (32..150).map(move |x| (x, y)))
            .filter(|&(x, y)| {
                let px = p.screen[(y * W + x) as usize];
                px >> 24 > 200 && (ui::luma(px) > 200) == bright
            }).count()
    };
    assert!(time_ink(&p, false) > 10);
    // No clock or voice change, and no elapsed frame, to mask missing damage invalidation.
    let old_buf = d.comp.front.unwrap();
    let next_buf = d.comp.back().buf;
    let rows_before = p.put_rows;
    p.cleaned_open.clear();
    p.surface_reads.clear();
    p.surface.fill(0xff00_0000);
    assert_eq!(show_only(&mut d, &mut p, Rect::new(0, 0, W, H)).op, OK);
    assert_ne!(old_buf, next_buf);
    assert_eq!(d.comp.pending.map(|(b, _)| b), Some(next_buf));
    assert_eq!(p.layer_buf, next_buf, "app plane and header use the same staged surface");
    assert!(!p.surface_reads.is_empty());
    assert!(p.surface_reads.iter().all(|&b| b == next_buf), "ink must read the handed-over frame");
    assert!(time_ink(&p, true) > 10, "a dark launch needs light time ink in this SHOW call");
    assert_eq!(p.put_rows - rows_before, BAND_H as u64);
    assert_eq!(p.cleaned_open, vec![Rect::new(0, 0, W, H)], "alpha layer keeps every damaged row");
    assert!(!d.comp.top_wanted);
    assert!(d.comp.frame_done(&mut p, false));

    // A partial repaint in the header also invalidates the adaptive ink, while cleaning only
    // the submitted app rectangle. This catches partial frames after the launch settles.
    p.surface[(16 * W) as usize..(48 * W) as usize].fill(0xffff_ffff);
    p.cleaned_open.clear();
    let rows_before = p.put_rows;
    let header_damage = Rect::new(0, 16, W, 48);
    show_only(&mut d, &mut p, header_damage);
    assert_eq!(p.cleaned_open, vec![header_damage]);
    assert_eq!(p.put_rows - rows_before, BAND_H as u64);
    assert!(time_ink(&p, false) > 10);
    assert!(d.comp.frame_done(&mut p, false));

    // Game frames below the header incur no header rasterization or surface sampling.
    p.surface_reads.clear();
    p.cleaned_open.clear();
    let rows_before = p.put_rows;
    let below = Rect::new(100, BAND_H, 300, BAND_H + 30);
    show_only(&mut d, &mut p, below);
    assert_eq!(p.cleaned_open, vec![below]);
    assert_eq!(p.put_rows, rows_before);
    assert!(p.surface_reads.is_empty());
}

#[cfg(band_over_app)]
#[test]
fn expanded_header_damage_keeps_touch_band_and_below_header_work_unchanged() {
    for alpha in [false, true] {
        let mut p = Phone::new();
        p.layer_capable = alpha;
        p.layer_alpha = alpha;
        let mut d = Display::new();
        sync(&mut d, &mut p, SYNC_FOCUSED | SYNC_APP, "Home");
        p.surface.fill(0xff00_0000);
        show(&mut d, &mut p, Rect::new(0, 0, W, H));
        d.comp.top_rows = 128;
        assert_eq!(d.comp.scene.band_rows(), BAND_H);
        let changed = Rect::new(0, 96, W, 120);
        let buf = d.comp.back().buf;
        p.cleaned_open.clear();
        let rows_before = p.put_rows;
        d.comp.present_open(&mut p, OPEN, changed, buf).unwrap();
        assert!(d.comp.top_wanted, "alpha={alpha}: voice pixels below the touch band need repaint");
        assert_eq!(p.put_rows, rows_before, "reserved overlay rows are never copied bare");
        if alpha {
            assert_eq!(p.cleaned_open, vec![changed]);
            assert!(d.comp.frame_done(&mut p, false));
        }
        d.comp.top_wanted = false;
        let below = Rect::new(0, 128, W, 140);
        let buf = d.comp.back().buf;
        d.comp.present_open(&mut p, OPEN, below, buf).unwrap();
        assert!(!d.comp.top_wanted, "alpha={alpha}: damage below the overlay is independent");
        assert_eq!(d.comp.scene.band_rows(), BAND_H);
    }
}

#[cfg(band_over_app)]
#[test]
fn copied_app_damage_still_repaints_header_without_copying_it_bare() {
    let (mut d, mut p) = phone(None);
    p.surface.fill(0xffff_ffff);
    show(&mut d, &mut p, Rect::new(0, 0, W, H));
    let before = p.put_rows;
    p.surface.fill(0xff00_0000);
    show(&mut d, &mut p, Rect::new(0, 0, W, BAND_H));
    assert_eq!(p.put_rows - before, BAND_H as u64);
    assert_eq!(p.pixel(360, 6), ui::BG);
    assert_eq!(p.pixel(394, 6), 0xff00_0000);
    assert_eq!(p.pixel(200, 6), 0xff00_0000);
    assert!(!d.comp.top_wanted);
    let before = p.put_rows;
    show(&mut d, &mut p, Rect::new(0, BAND_H, W, BAND_H + 20));
    assert_eq!(p.put_rows, before, "below-header frames do not repaint the band");
}

#[test]
fn faceplate_band_shows_live_voice_bars_and_routes_short_taps() {
    let (mut d, mut p) = phone(None);
    if cfg!(band_over_app) {
        // the handset's band is printed over Home's own ground
        p.surface.fill(ui::HOME_BAND_BG);
        show(&mut d, &mut p, Rect::new(0, 0, W, H));
    }
    // The resting band has no horizon lines across it.
    sync_voice(&mut d, &mut p, SYNC_FOCUSED | SYNC_APP, "Home", 0, 0, 0);
    assert_eq!(p.pixel(150, 10), ui::HOME_BAND_BG);
    assert_eq!(p.pixel(150, 35), ui::HOME_BAND_BG);
    assert_eq!(p.pixel(560, 35), ui::HOME_BAND_BG);
    assert_eq!(p.pixel(360, 35), ui::BG, "the idle camera ring stays dark");

    // Dump preview band strips when DUMP_VOICE_GLOW_DIR is set for visual QA.
    let dump_dir = std::env::var("DUMP_VOICE_GLOW_DIR").ok();
    let dump = |name: &str, p: &Phone| {
        if let Some(dir) = &dump_dir {
            let h = 160u32;
            let mut out = format!("P6\n{W} {h}\n255\n").into_bytes();
            for y in 0..h {
                for x in 0..W {
                    let px = if y < BAND_H { p.pixel(x, y) } else { p.pixel(x, BAND_H) };
                    out.push(((px >> 16) & 0xff) as u8);
                    out.push(((px >> 8) & 0xff) as u8);
                    out.push((px & 0xff) as u8);
                }
            }
            std::fs::write(format!("{dir}/{name}.ppm"), out).unwrap();
        }
    };
    p.surface.fill(ui::HOME_BAND_BG);
    show(&mut d, &mut p, Rect::new(0, 0, W, H));
    dump("voice_home_off", &p);

    // Short tap on left ear -> EV_VOICE_LEFT; immediate second tap debounced (< 600 ms).
    finger(&mut d, &mut p, 120, 32, true);
    p.now += 80_000_000;
    finger(&mut d, &mut p, 122, 34, false);
    let ev = sync_voice(&mut d, &mut p, SYNC_FOCUSED | SYNC_APP, "Home", 0, 0, 0).arg;
    assert_eq!(ev & EV_VOICE_LEFT, EV_VOICE_LEFT);
    assert_eq!(ev & (EV_VOICE_RIGHT | EV_HOME), 0);

    // Debounce blocks rapid double tap within 600 ms.
    p.now += 150_000_000;
    finger(&mut d, &mut p, 560, 32, true);
    p.now += 60_000_000;
    finger(&mut d, &mut p, 560, 32, false);
    assert_eq!(sync_voice(&mut d, &mut p, SYNC_FOCUSED | SYNC_APP, "Home", 0, 0, 0).arg & (EV_VOICE_LEFT | EV_VOICE_RIGHT), 0);

    // After 600 ms, right ear tap fires EV_VOICE_RIGHT.
    p.now += 650_000_000;
    finger(&mut d, &mut p, 560, 32, true);
    p.now += 80_000_000;
    finger(&mut d, &mut p, 562, 30, false);
    let ev = sync_voice(&mut d, &mut p, SYNC_FOCUSED | SYNC_APP, "Home", 0, 0, 0).arg;
    assert_eq!(ev & EV_VOICE_RIGHT, EV_VOICE_RIGHT);

    // Drag > 36 px from ear does NOT fire a voice tap.
    p.now += 700_000_000;
    finger(&mut d, &mut p, 120, 20, true);
    p.now += 60_000_000;
    finger(&mut d, &mut p, 120, 90, true);
    p.now += 60_000_000;
    finger(&mut d, &mut p, 120, 90, false);
    assert_eq!(sync_voice(&mut d, &mut p, SYNC_FOCUSED | SYNC_APP, "Home", 0, 0, 0).arg & (EV_VOICE_LEFT | EV_VOICE_RIGHT | EV_HOME), 0);

    // Active dual glow: settle ~250 ms so envelope blooms richly.
    for _ in 0..8 {
        p.now += 33_000_000;
        sync_voice(&mut d, &mut p, SYNC_FOCUSED | SYNC_APP, "Home", VOICE_ACTIVE, 210, 200);
    }
    assert!(d.next_tick_ms(p.now, false).is_some_and(|ms| ms <= 50), "animates smoothly while active");
    assert_eq!(p.pixel(160, 32), 0xffff5a14, "left bars use the agent's accent (round 25: #FF5A14)");
    assert_eq!(p.pixel(W - 1 - 160, 32), 0xff1e1e1d, "right bars use voice ink");
    assert_eq!(p.pixel(360, 12), ui::BG, "the idle camera ring stays dark");
    dump("voice_home_both", &p);

    // Muted: left ear stays warm orange, right ear collapses to resting hairline.
    p.now += 33_000_000;
    sync_voice(&mut d, &mut p, SYNC_FOCUSED | SYNC_APP, "Home", VOICE_ACTIVE | VOICE_MUTED, 210, 200);
    assert_eq!(p.pixel(560, 35), ui::HOME_BAND_BG, "muted right ear shows resting hairline");
    assert_eq!(p.pixel(W - 1 - 160, 32), ui::HOME_BAND_BG, "muted voice clears its bars");
    dump("voice_home_muted", &p);

    // Dark app with active dual glow: both glows render cleanly over dark BAND_BG.
    p.surface.fill(0xff14_121a);
    show(&mut d, &mut p, Rect::new(0, 0, W, H));
    for _ in 0..8 {
        p.now += 33_000_000;
        sync_voice(&mut d, &mut p, SYNC_FOCUSED | SYNC_APP, "SETTINGS", VOICE_ACTIVE, 220, 220);
    }
    dump("voice_dark_both", &p);
}

#[test]
fn on_the_handset_the_band_is_printed_again_over_every_frame_that_reaches_the_top() {
    // the owner's phone: Home scrolled under the band, and the band's print went with it
    if !cfg!(band_over_app) {
        return;
    }
    let (mut d, mut p) = phone(None);
    for _ in 0..8 {
        p.now += 33_000_000;
        sync_voice(&mut d, &mut p, SYNC_FOCUSED | SYNC_APP, "Home", VOICE_ACTIVE, 210, 200);
    }
    assert_eq!(p.pixel(160, 32), 0xffff5a14, "the agent's bars are printed");
    for (fill, r) in [(0xff20_2020, Rect::new(0, 0, W, H)), (0xff30_3030, Rect::new(0, 0, W, BAND_H)), (0xff40_4040, Rect::new(0, 40, W, 400))] {
        p.surface.fill(fill);
        assert_eq!(show(&mut d, &mut p, r).op, OK);
        assert_eq!(p.pixel(160, 32), 0xffff5a14, "the bars are still there after the app drew {r:?}");
        assert_eq!(p.pixel(5, 60), fill, "under the band, the app's own pixels");
    }
}

fn sync_island(d: &mut Display, p: &mut Phone, isle: [u8; 4]) -> Message {
    let mut m = Message::new(EXECUTE, SCREEN_SYNC, SYNC_FOCUSED | SYNC_APP);
    m.put_text(b"Home");
    m.tail[4] = VOICE_ACTIVE;
    m.data[28..32].copy_from_slice(&isle);
    call(d, p, m)
}

#[test]
fn on_the_handset_there_is_no_island_in_the_band() {
    if !cfg!(band_over_app) {
        return;
    }
    let (mut d, mut p) = phone(None);
    p.surface.fill(0xff13_1211);
    show(&mut d, &mut p, Rect::new(0, 0, W, H));
    // the word island (style 1 << 3), listening, in a tone of #3a3835
    for _ in 0..40 {
        p.now += 16_000_000;
        sync_island(&mut d, &mut p, [0x3a, 0x38, 0x35, 1 << 3]);
    }
    if let Ok(dir) = std::env::var("DUMP_ISLAND_DIR") {
        let mut out = format!("P6\n{W} 72\n255\n").into_bytes();
        for y in 0..72 {
            for x in 0..W {
                let px = p.pixel(x, y);
                out.extend([(px >> 16) as u8, (px >> 8) as u8, px as u8]);
            }
        }
        std::fs::write(format!("{dir}/island_word.ppm"), out).unwrap();
    }
    // round 31: no island, whatever version the agent asks for; the app's own ground there
    assert_eq!(p.pixel(360 - 90, 30), 0xff13_1211, "no island's box");
    assert!((300..420).all(|x| (p.pixel(x, 36) >> 16) & 255 < 0x40), "no word printed");
    // the strip is no longer the agent's handle: the power key's droplet is
    p.now += 900_000_000;
    finger(&mut d, &mut p, 360, 20, true);
    p.now += 60_000_000;
    finger(&mut d, &mut p, 360, 110, true);
    p.now += 60_000_000;
    finger(&mut d, &mut p, 360, 110, false);
    let ev = sync_island(&mut d, &mut p, [0x3a, 0x38, 0x35, 1 << 3]).arg;
    assert_eq!(ev & (EV_AGENT_OPEN | EV_AGENT_AWAY), 0, "the strip opens nothing now");
    // without the agent there is no island and no pull
    let mut m = Message::new(EXECUTE, SCREEN_SYNC, SYNC_FOCUSED | SYNC_APP);
    m.put_text(b"Home");
    d.call(&mut p, OPEN, m);
    p.now += 100_000_000;
    d.call(&mut p, OPEN, Message::new(EXECUTE, SCREEN_SYNC, SYNC_FOCUSED | SYNC_APP));
    p.surface.fill(0xff13_1211);
    show(&mut d, &mut p, Rect::new(0, 0, W, H));
    assert_eq!(p.pixel(360 - 90, 30), 0xff13_1211, "no island without the agent");
}

#[test]
#[ignore = "the pour round the screen is off (server.rs POUR_ROUND, the owner 9 Dec night: the droplet alone)"]
fn on_the_handset_the_agents_liquid_pours_round_the_whole_screen_over_any_app() {
    if !cfg!(band_over_app) {
        return;
    }
    let (mut d, mut p) = phone(None);
    p.surface.fill(0xff13_1211);
    show(&mut d, &mut p, Rect::new(0, 0, W, H));
    // the edge as the agent's form (bit 6), listening: half a second in, it has come out of the
    // droplet beside the key but not yet round to the far side
    let tick = |d: &mut Display, p: &mut Phone, n: usize| {
        for _ in 0..n {
            p.now += 16_700_000;
            let _ = d.next_tick_ms(p.now, false);
            sync_island(d, p, [0x3a, 0x38, 0x35, 1 << 3 | 0x40]);
        }
    };
    tick(&mut d, &mut p, 30);
    assert_eq!(p.pixel(W - 3, 700), 0xff00_0000, "beside the key it has poured out");
    assert_eq!(p.pixel(2, 1200), 0xff13_1211, "not yet round to the far side");
    // the scoop takes 1.9 s: then it is round the whole screen, an even film about 6 px in
    tick(&mut d, &mut p, 120);
    for (x, y) in [(2, 1200), (360, 2), (360, H - 3), (W - 3, 1400), (6, 6)] {
        assert_eq!(p.pixel(x, y), 0xff00_0000, "the liquid at {x},{y}");
    }
    for (x, y) in [(40, 1200), (394, 40), (360, H - 41), (W / 2, H / 2)] {
        assert_eq!(p.pixel(x, y), 0xff13_1211, "the app's own pixels at {x},{y}");
    }
    if let Ok(dir) = std::env::var("LIQUID_DIR") {
        let mut out = format!("P6\n{W} {H}\n255\n").into_bytes();
        for y in 0..H {
            for x in 0..W {
                let px = p.pixel(x, y);
                out.extend([(px >> 16) as u8, (px >> 8) as u8, px as u8]);
            }
        }
        std::fs::write(format!("{dir}/phone-rest.ppm"), out).unwrap();
        let (e, dr) = d.liquid();
        let mut out = format!("P6\n{W} {H}\n255\n").into_bytes();
        for y in 0..H {
            for x in 0..W {
                let g = (200.0 * (1.0 - e.cover(x, y).max(dr.cover(x, y)))) as u8;
                out.extend([g, g, g]);
            }
        }
        std::fs::write(format!("{dir}/phone-cover.ppm"), out).unwrap();
    }
    // a frame of the app is never copied bare under it
    p.surface.fill(0xff23_2221);
    show(&mut d, &mut p, Rect::new(0, 0, W, H));
    assert_eq!(p.pixel(2, 1200), 0xff00_0000);
    assert_eq!(p.pixel(W / 2, H / 2), 0xff23_2221);
}

/// (9 Dec, Faceplate os/agentkey.js) While the agent's key stands at the foot of Home (SYNC
/// tail[7] bit 2: the look's agentKey, Home in front), the droplet does not come out beside the
/// power key there: the key says what the agent does and opens it. Without the bit it does.
#[test]
fn on_home_the_droplet_gives_way_to_the_agents_key() {
    if !cfg!(band_over_app) {
        return;
    }
    for keyed in [true, false] {
        let (mut d, mut p) = phone(None);
        p.surface.fill(0xfff3_f2ed);
        show(&mut d, &mut p, Rect::new(0, 0, W, H));
        for _ in 0..40 {
            p.now += 16_700_000;
            let mut m = Message::new(EXECUTE, SCREEN_SYNC, SYNC_FOCUSED | SYNC_APP);
            m.put_text(b"Home");
            m.tail[4] = VOICE_ACTIVE;
            m.tail[7] = if keyed { 4 } else { 0 };
            m.data[28..32].copy_from_slice(&[0xd8, 0xd7, 0xd0, 1 << 3 | 0x40]);
            call(&mut d, &mut p, m);
        }
        let at_key = p.pixel(715, 595);
        if keyed {
            assert_eq!(at_key, 0xfff3_f2ed, "no droplet at the key: Home's own pixels");
        } else {
            assert_eq!(at_key, 0xff00_0000, "the droplet at the key");
        }
    }
}

#[test]
fn on_the_handset_the_power_keys_droplet_comes_out_and_is_pulled_to_open_the_agent() {
    if !cfg!(band_over_app) {
        return;
    }
    let (mut d, mut p) = phone(None);
    p.surface.fill(0xfff3_f2ed);
    show(&mut d, &mut p, Rect::new(0, 0, W, H));
    let tick = |d: &mut Display, p: &mut Phone, n: usize| {
        for _ in 0..n {
            p.now += 16_700_000;
            sync_island(d, p, [0xd8, 0xd7, 0xd0, 1 << 3 | 0x40]);
        }
    };
    // the agent is there: within half a second the droplet stands out of the edge at the key
    tick(&mut d, &mut p, 40);
    if let Ok(dir) = std::env::var("DUMP_ISLAND_DIR") {
        let (x0, y0) = (520u32, 440u32);
        let mut out = format!("P6\n200 320\n255\n").into_bytes();
        for y in y0..y0 + 320 {
            for x in x0..x0 + 200 {
                let px = p.pixel(x, y);
                out.extend([(px >> 16) as u8, (px >> 8) as u8, px as u8]);
            }
        }
        std::fs::write(format!("{dir}/droplet.ppm"), out).unwrap();
    }
    assert_eq!(p.pixel(715, 595), 0xff00_0000, "black at the key");
    assert_eq!(p.pixel(690, 400), 0xfff3_f2ed, "the app above it (past the liquid edge)");
    assert_eq!(p.pixel(600, 595), 0xfff3_f2ed, "the app beside it");
    // a short pull goes back
    p.now += 100_000_000;
    finger(&mut d, &mut p, 712, 595, true);
    for k in 1..6 {
        p.now += 16_700_000;
        finger(&mut d, &mut p, 712 - k * 10, 595, true);
    }
    p.now += 200_000_000;
    finger(&mut d, &mut p, 662, 595, true);
    finger(&mut d, &mut p, 662, 595, false);
    let ev = sync_island(&mut d, &mut p, [0xd8, 0xd7, 0xd0, 1 << 3 | 0x40]).arg;
    assert_eq!(ev & EV_AGENT_OPEN, 0, "a short pull goes back");
    // a touch on it never reached the app
    tick(&mut d, &mut p, 30);
    // a long pull opens the agent's page
    finger(&mut d, &mut p, 712, 595, true);
    for k in 1..14 {
        p.now += 16_700_000;
        finger(&mut d, &mut p, 712 - k * 20, 595, true);
    }
    finger(&mut d, &mut p, 452, 595, false);
    let ev = sync_island(&mut d, &mut p, [0xd8, 0xd7, 0xd0, 1 << 3 | 0x40]).arg;
    assert_eq!(ev & EV_AGENT_OPEN, EV_AGENT_OPEN, "pulled in: the agent's page");
}

#[test]
fn the_agents_screen_runs_back_into_the_liquid_in_one_movement() {
    use ui::{droplet, Droplet};
    let step = |d: &mut Droplet, ms: u32| {
        for _ in 0..ms / 4 {
            d.step(0.004);
        }
    };
    // rounds 33 and 34: from filling the screen, on e^(−t / 0.075): at full speed from the first
    // frame, two thirds back after 75 ms, all but gone after a third of a second
    let mut d = Droplet::new();
    d.show();
    step(&mut d, 1000);
    d.close(false);
    assert_eq!(d.phase, droplet::CLOSING);
    assert!(d.reach_at(400.0) > 360.0, "it fills the screen as it begins");
    // (how much of the way from the liquid at rest, 15 in, to past the far side, 420)
    let way = |d: &Droplet| (d.reach_at(297.5) - 15.0) / 405.0;
    step(&mut d, 16);
    assert!((0.78..0.84).contains(&way(&d)), "a fifth of the way in the first frame: {}", way(&d));
    step(&mut d, 60);
    assert!((0.33..0.40).contains(&way(&d)), "e^-1 of the way left after 75 ms: {}", way(&d));
    // and the closing is the agent's tone, black again only at its end
    d.tone = 0xff20_4060;
    assert_ne!(d.colour(), 0xff00_0000);
    step(&mut d, 500);
    // the key on its screen: the liquid stands at rest, still (no wobble after it)
    assert_eq!(d.phase, droplet::SHOWN);
    let rest = d.reach_at(297.5);
    step(&mut d, 30);
    assert!((d.reach_at(297.5) - rest).abs() < 0.2, "still: {rest} {}", d.reach_at(297.5));
    // the power key pressed twice: the liquid runs into the edge with it, the same moment
    let mut d = Droplet::new();
    d.show();
    step(&mut d, 1000);
    d.close(true);
    step(&mut d, 600);
    assert_eq!(d.phase, droplet::HIDDEN);
    assert!(!d.visible());
    // and the agent going while it runs back takes the liquid too
    let mut d = Droplet::new();
    d.show();
    step(&mut d, 1000);
    d.close(false);
    step(&mut d, 40);
    d.go_too();
    step(&mut d, 600);
    assert_eq!(d.phase, droplet::HIDDEN);
}

#[test]
fn the_liquid_at_the_top_edge_hangs_over_the_camera_and_is_pulled_down() {
    use ui::{droplet, Droplet};
    let step = |d: &mut Droplet, ms: u32| {
        for _ in 0..ms / 4 {
            d.step(0.004);
        }
    };
    let mut d = Droplet::new();
    d.set_top(true);
    d.show();
    // (at rest before its first beckon, 1.4 s after it appears: agent.js `beckonAt`)
    step(&mut d, 1300);
    // it hangs from the middle of the top edge about 39 down, past the camera's hole (an
    // estimate: middle 180 across and 18 down, radius 10), and is about 100 across at the edge
    let (x0, y0, x1, y1) = d.bounds();
    assert_eq!(y0, 0);
    assert!((40..=45).contains(&(y1 / 2)), "{y1}");
    assert!(x0 / 2 < 140 && x1 / 2 > 220, "{x0} {x1}");
    assert!(d.reach_at(180.0) > 18.0 + 10.0 + 6.0, "under the hole: {}", d.reach_at(180.0));
    assert!(d.cover(360, 40) > 0.99 && d.cover(360, 90) == 0.0 && d.cover(80, 4) == 0.0);
    // three dots under the camera, across
    let mut dots = Vec::new();
    d.dots(|x, y, r| dots.push((x, y, r)));
    assert_eq!(dots.len(), 3);
    assert!(dots.iter().all(|&(_, y, r)| (y / 2.0 - 33.5).abs() < 3.0 && r > 0.5));
    assert!((dots[2].0 - dots[0].0 - 28.0).abs() < 0.5, "7 apart: {dots:?}");
    // pulled down past commit − out (57) it opens the agent's page
    assert!(d.press(180.0, 20.0, 0.0));
    for k in 1..=12 {
        d.drag(180.0, 20.0 + k as f32 * 5.0, k as f32 * 0.05);
    }
    assert_eq!(d.release(0.6), droplet::OPEN);
    // beside the power key it is not where the top one is
    let mut side = Droplet::new();
    side.show();
    step(&mut side, 1500);
    assert!(side.cover(715, 595) > 0.99 && side.cover(360, 40) == 0.0);
}

// ---- the motion audit of 3 December (display-agent-*): every movement one strong movement

/// `ms` of frames of 4 ms.
fn steps(d: &mut ui::Droplet, ms: u32) {
    for _ in 0..ms / 4 {
        d.step(0.004);
    }
}

/// The liquid beside the key, come out and at rest (before its first beckon at 1.4 s).
fn rested() -> ui::Droplet {
    let mut d = ui::Droplet::new();
    d.show();
    steps(&mut d, 1300);
    d
}

#[test]
fn thrown_open_the_pour_keeps_the_fingers_speed_and_never_passes_the_screen() {
    // display-agent-1: agent.js `grow(v / depth())`. A flick: 12 px a frame of 16 ms (750 px/s),
    // 48 in, short of the line but past FLICK
    use ui::droplet;
    let mut d = rested();
    assert!(d.press(355.0, 297.5, 0.0));
    for k in 1..=4 {
        d.drag(355.0 - 12.0 * k as f32, 297.5, 0.016 * k as f32);
    }
    let o0 = d.reach_at(297.5);
    assert_eq!(d.release(0.064), droplet::OPEN);
    d.step(0.004);
    let v = (d.reach_at(297.5) - o0) / 0.004;
    assert!(v > 600.0, "the edge goes on at the finger's speed, not from rest: {v} px/s");
    // critically damped and never given more than its own w: it never passes the far side
    let mut most = 0.0f32;
    for _ in 0..300 {
        d.step(0.004);
        most = most.max(d.reach_at(297.5));
    }
    assert!(most <= 420.0 + 0.01, "it never passes 1: {most}");
    // a throw far past any hand's speed is capped the same way
    let mut d = rested();
    assert!(d.press(355.0, 297.5, 0.0));
    for k in 1..=4 {
        d.drag(355.0 - 30.0 * k as f32, 297.5, 0.004 * k as f32);
    }
    assert_eq!(d.release(0.016), droplet::OPEN);
    let mut most = 0.0f32;
    for _ in 0..300 {
        d.step(0.004);
        most = most.max(d.reach_at(297.5));
    }
    assert!(most <= 420.0 + 0.01, "capped at w: {most}");
}

#[test]
fn a_pull_held_still_and_then_let_go_is_no_flick() {
    // display-agent-2: Touch reports changes only; a finger that stops says nothing. 10 px a
    // frame (600 px/s) to 40 in: let go at once it is a flick; held half a second first, not
    use ui::droplet;
    let pull = |hold: f32| {
        let mut d = rested();
        assert!(d.press(355.0, 297.5, 0.0));
        for k in 1..=4 {
            d.drag(355.0 - 10.0 * k as f32, 297.5, 0.016 * k as f32);
        }
        (d.release(0.064 + hold), d)
    };
    assert_eq!(pull(0.0).0, droplet::OPEN, "flicked");
    let (r, mut d) = pull(0.5);
    assert_eq!(r, droplet::NOTHING, "held still, then let go: it goes back");
    // and back on its own spring, not thrown in by a speed nobody gave it
    let mut most = 0.0f32;
    for _ in 0..100 {
        d.step(0.004);
        most = most.max(d.reach_at(297.5));
    }
    assert!(most < 15.0 + 40.0 + 2.0, "{most}");
}

#[test]
fn on_the_handset_a_flick_is_a_flick_after_days_of_uptime() {
    // display-agent-3: the gesture's clock counts from the press. As an f32 of nanoseconds
    // since boot it stepped 33 ms after four days, and a flick read as a slow pull
    if !cfg!(band_over_app) {
        return;
    }
    let (mut d, mut p) = phone(None);
    p.now = 4 * 86_400 * 1_000_000_000 + 123_456_789;
    p.surface.fill(0xfff3_f2ed);
    show(&mut d, &mut p, Rect::new(0, 0, W, H));
    for _ in 0..40 {
        p.now += 16_700_000;
        sync_island(&mut d, &mut p, [0xd8, 0xd7, 0xd0, 1 << 3 | 0x40]);
    }
    // three frames of 10 in (600 px/s), 30 in: far short of the line, a flick
    finger(&mut d, &mut p, 712, 595, true);
    for k in 1..=3 {
        p.now += 16_700_000;
        finger(&mut d, &mut p, 712 - k * 20, 595, true);
    }
    finger(&mut d, &mut p, 652, 595, false);
    let ev = sync_island(&mut d, &mut p, [0xd8, 0xd7, 0xd0, 1 << 3 | 0x40]).arg;
    assert_eq!(ev & EV_AGENT_OPEN, EV_AGENT_OPEN, "flicked in: the agent's page");
}

#[test]
fn the_liquid_leaves_into_the_edge_on_the_closing_curve_without_a_wobble() {
    // display-agent-4: agent.js `hide`: `bump.set(0); glideTo(out, 0, { kind: 'close', tau:
    // closeTau })`. Its first beckon (1.4 s) is in flight: folded into the start, not played on
    use ui::droplet;
    let mut d = rested();
    steps(&mut d, 160);
    let o0 = d.reach_at(297.5);
    assert!(o0 > 15.0 + 2.0, "a beckon is in flight: {o0}");
    d.hide();
    assert_eq!(d.phase, droplet::HIDDEN);
    assert!((d.reach_at(297.5) - o0).abs() < 0.01, "no jump as it begins");
    let (mut last, mut ms) = (o0, 0);
    while d.visible() {
        d.step(0.004);
        ms += 4;
        let r = d.reach_at(297.5);
        assert!(r <= last + 1e-4, "only ever in, no bounce: {last} {r} at {ms} ms");
        if ms == 4 {
            assert!(o0 - r > 0.04 * o0, "at full speed from the first frame: {o0} {r}");
        }
        if ms == 76 {
            assert!((r / o0 - (-76.0f32 / 75.0).exp()).abs() < 0.03, "e^-1 left after 75 ms: {}", r / o0);
        }
        last = r;
    }
    assert!(ms <= 340, "gone within a third of a second: {ms} ms");
    // pushed back into the edge (display-agent-15: half as far as the finger, 3 kept) and let
    // go fast, it goes faster than the curve begins: tau shortened to the hand's
    let mut d = rested();
    assert!(d.press(345.0, 297.5, 0.0));
    d.drag(349.0, 297.5, 0.016);
    assert!((d.reach_at(297.5) - 13.0).abs() < 0.01, "4 out: half of it: {}", d.reach_at(297.5));
    for k in 2..=3 {
        d.drag(345.0 + 6.0 * k as f32, 297.5, 0.016 * k as f32);
    }
    let o0 = d.reach_at(297.5);
    assert!((o0 - 6.0).abs() < 0.01, "18 out: 9 of it: {o0}");
    assert_eq!(d.release(0.048), droplet::AWAY);
    steps(&mut d, 40);
    assert!(d.reach_at(297.5) < 0.45 * o0, "on the hand's tau (0.04), not 0.075: {}", d.reach_at(297.5));
    let mut d = rested();
    assert!(d.press(345.0, 297.5, 0.0));
    d.drag(375.0, 297.5, 0.1);
    assert!((d.reach_at(297.5) - 3.0).abs() < 0.01, "pushed far it keeps 3: {}", d.reach_at(297.5));
}

fn sync_titled(d: &mut Display, p: &mut Phone, title: &str, isle: [u8; 4]) -> Message {
    let mut m = Message::new(EXECUTE, SCREEN_SYNC, SYNC_FOCUSED | SYNC_APP);
    m.put_text(title.as_bytes());
    m.tail[4] = VOICE_ACTIVE;
    m.data[28..32].copy_from_slice(&isle);
    call(d, p, m)
}

#[test]
#[ignore = "the pour round the screen is off (server.rs POUR_ROUND, the owner 9 Dec night: the droplet alone)"]
fn on_the_handset_the_liquid_drains_back_and_leaves_nothing_behind() {
    // sent away, it drains back into the droplet over 1.4 s, the droplet goes, and every pixel
    // it stood on is given back
    if !cfg!(band_over_app) {
        return;
    }
    let (mut d, mut p) = phone(None);
    p.surface.fill(0xff13_1211);
    show(&mut d, &mut p, Rect::new(0, 0, W, H));
    for _ in 0..150 {
        p.now += 16_700_000;
        sync_island(&mut d, &mut p, [0x3a, 0x38, 0x35, 1 << 3 | 0x40]);
    }
    let lit = |p: &Phone| (0..H).filter(|&y| [0u32, 6].iter().any(|&x| p.pixel(x, y) != 0xff13_1211)).count();
    assert!(lit(&p) > 1000, "round the screen");
    for _ in 0..150 {
        p.now += 16_700_000;
        sync_island(&mut d, &mut p, [0x3a, 0x38, 0x35, 1 << 3]);
    }
    assert_eq!(lit(&p), 0, "nothing of it left");
}

#[test]
fn the_closing_ends_in_the_breathing_liquid_and_its_dots_without_a_step() {
    // display-agent-9: agent.js keeps the breath while it closes, and fades the dots in with
    // clamp(1 − p · 12); the port added the breath and the dots back at the end, at once
    use ui::{droplet, Droplet};
    for wait in [1000, 1150, 1310] {
        let mut d = Droplet::new();
        d.show();
        steps(&mut d, wait);
        d.close(false);
        let dot = |d: &Droplet| {
            let mut r = 0.0f32;
            d.dots(|_, _, rad| r = r.max(rad));
            r
        };
        let (mut reach, mut size, mut ended) = (d.reach_at(297.5), dot(&d), false);
        for _ in 0..250 {
            d.step(0.004);
            let (r, s) = (d.reach_at(297.5), dot(&d));
            if d.phase == droplet::SHOWN && !ended {
                ended = true;
                assert!((r - reach).abs() < 0.25, "the liquid at its end: {reach} then {r}");
                assert!((s - size).abs() < 0.3, "its dots at its end: {size} then {s}");
            }
            if ended {
                assert!(s > 0.5, "the dots are there at rest");
            }
            (reach, size) = (r, s);
        }
        assert!(ended);
    }
}

#[test]
fn the_agents_page_is_seen_from_088_of_the_pour_and_a_late_one_comes_in_on_the_ease() {
    // display-agent-10: interactions.agentOpen seenFrom 0.88, wholeAt 0.995 (agent.js
    // `app.style.opacity`), not a linear 0.18 s fade from whenever the page said so
    use ui::{droplet, Droplet};
    let open = || {
        let mut d = rested();
        assert!(d.press(355.0, 297.5, 0.0));
        for k in 1..=12 {
            d.drag(355.0 - 10.0 * k as f32, 297.5, 0.05 * k as f32);
        }
        assert_eq!(d.release(0.6), droplet::OPEN);
        d
    };
    // the page is in front at once: nothing of it shows while the pour is short of 0.88
    let mut d: Droplet = open();
    d.fade();
    steps(&mut d, 140);
    assert_eq!((d.phase, d.alpha()), (droplet::LAUNCH, 1.0), "still pouring, nothing of the page yet");
    let (mut faded, mut last) = (false, 1.0);
    for _ in 0..200 {
        d.step(0.004);
        if d.phase == droplet::FADE {
            faded = true;
            assert!(d.alpha() <= last && d.alpha() > 0.0);
            last = d.alpha();
        }
    }
    assert!(faded);
    assert_eq!(d.phase, droplet::HIDDEN, "whole: what filled the screen has gone");
    // the page came after the pour had settled: on (0.2, 0, 0, 1) over 140 ms, no cut
    let mut d = open();
    steps(&mut d, 800);
    d.fade();
    d.step(0.004);
    assert_eq!(d.phase, droplet::FADE);
    assert!(d.alpha() > 0.95, "no cut: {}", d.alpha());
    steps(&mut d, 32);
    assert!(d.alpha() < 0.5, "strong from the start (the ease-out): {}", d.alpha());
    steps(&mut d, 108);
    assert_eq!(d.phase, droplet::HIDDEN);
}

#[test]
fn a_page_that_came_while_it_poured_is_seen_on_the_pours_progress_whatever_the_frame() {
    // review of display-agent-10: whether the page fades on the pour's progress or on its own
    // ease is decided when it comes, not by how far past 0.88 one frame's step landed (at 60 Hz
    // a step there is up to 0.028 of the pour). On the progress, from 0.88 to 0.995 it takes
    // about 200 ms; on the late ease, 140
    use ui::droplet;
    for frame in [0.0167f32, 0.018, 0.019, 0.02, 0.021, 0.022, 0.023, 0.025, 0.027, 0.03, 0.033] {
        let mut d = rested();
        assert!(d.press(355.0, 297.5, 0.0));
        for k in 1..=12 {
            d.drag(355.0 - 10.0 * k as f32, 297.5, 0.05 * k as f32);
        }
        assert_eq!(d.release(0.6), droplet::OPEN);
        d.fade();
        let (mut fading, mut last) = (0.0f32, 1.0f32);
        for _ in 0..200 {
            d.step(frame);
            if d.phase == droplet::FADE {
                fading += frame;
                assert!(d.alpha() <= last);
                last = d.alpha();
            }
            if d.phase == droplet::HIDDEN {
                break;
            }
        }
        assert_eq!(d.phase, droplet::HIDDEN);
        assert!(fading > 0.17, "on the pour's own progress at frames of {frame}: {fading} s");
    }
}

#[test]
fn on_the_handset_the_closing_waits_for_the_app_under_it_to_hand_over_a_frame() {
    // display-agent-13: what is given back around the liquid comes from the app's surface,
    // which holds the agent's last frame until the app now in front hands one over
    if !cfg!(band_over_app) {
        return;
    }
    let (mut d, mut p) = phone(None);
    let isle = [0xd8, 0xd7, 0xd0, 1 << 3 | 0x40];
    let tick = |d: &mut Display, p: &mut Phone, title: &str, n: usize| {
        for _ in 0..n {
            p.now += 16_700_000;
            sync_titled(d, p, title, isle);
        }
    };
    p.surface.fill(0xfff3_f2ed);
    show(&mut d, &mut p, Rect::new(0, 0, W, H));
    tick(&mut d, &mut p, "Home", 40);
    // the agent's page in front
    tick(&mut d, &mut p, "AGENT", 1);
    p.surface.fill(0xff20_2020);
    show(&mut d, &mut p, Rect::new(0, 0, W, H));
    tick(&mut d, &mut p, "AGENT", 30);
    assert_eq!(p.pixel(100, 1200), 0xff20_2020, "the agent's page");
    // it leaves: Home is in front but has drawn nothing yet. The closing is held (never the
    // agent's stale page given back around a liquid running in; x 20: 350 in from the key's edge,
    // which a liquid running in leaves within 17 ms), and while it is held nothing of it is
    // printed: the agent's last frame stays as it was, not a flat tone for two frames before
    // anything moves (round 4, diag-agent MISSED; it was printed whole in the tone)
    tick(&mut d, &mut p, "Home", 1);
    assert_eq!(p.pixel(20, 1200), 0xff20_2020, "the agent's last frame, as it was");
    tick(&mut d, &mut p, "Home", 1);
    assert_eq!(p.pixel(20, 1200), 0xff20_2020, "held: no frame of Home's yet");
    // Home's frame: the closing runs from this instant, and Home is what it gives back
    p.surface.fill(0xfff3_f2ed);
    show(&mut d, &mut p, Rect::new(0, 0, W, H));
    tick(&mut d, &mut p, "Home", 10);
    assert_eq!(p.pixel(100, 1200), 0xfff3_f2ed, "Home, where the liquid has left");
    // without a frame it waits two panel frames at most
    tick(&mut d, &mut p, "AGENT", 2);
    p.surface.fill(0xff20_2020);
    show(&mut d, &mut p, Rect::new(0, 0, W, H));
    tick(&mut d, &mut p, "AGENT", 30);
    tick(&mut d, &mut p, "Home", 12);
    assert_eq!(p.pixel(100, 1200), 0xff20_2020, "it ran in all the same");
}

#[test]
fn on_the_handset_the_pour_is_printed_once_a_panel_frame() {
    // display-agent-11: every request settles the droplet; while it pours it is printed at most
    // once in a panel frame, not at each
    if !cfg!(band_over_app) {
        return;
    }
    let (mut d, mut p) = phone(None);
    p.surface.fill(0xfff3_f2ed);
    show(&mut d, &mut p, Rect::new(0, 0, W, H));
    let isle = [0xd8, 0xd7, 0xd0, 1 << 3 | 0x40];
    for _ in 0..40 {
        p.now += 16_700_000;
        sync_island(&mut d, &mut p, isle);
    }
    finger(&mut d, &mut p, 712, 595, true);
    for k in 1..14 {
        p.now += 16_700_000;
        finger(&mut d, &mut p, 712 - k * 20, 595, true);
    }
    finger(&mut d, &mut p, 452, 595, false);
    // (below the band and the edge, which are printed on their own)
    let below = |p: &Phone| p.screen[(300 * W) as usize..(H * W) as usize].to_vec();
    p.now += 16_700_000;
    sync_island(&mut d, &mut p, isle);
    let a = below(&p);
    p.now += 4_000_000;
    sync_island(&mut d, &mut p, isle);
    assert!(a == below(&p), "not printed twice in one panel frame");
    // and the print held back is made as soon as it may be (15 ms after the last), not on the
    // timer's next 16 ms from this pass (prints 20 ms apart)
    let next = d.next_tick_ms(p.now, true).unwrap();
    assert!(next <= 11, "the held print is due in {next} ms");
    p.now += 12_700_000;
    sync_island(&mut d, &mut p, isle);
    assert!(a != below(&p), "printed again on the next");
}

#[test]
fn on_the_handset_the_band_printed_between_two_pour_frames_keeps_the_pour_over_it() {
    // review of display-agent-11: the band (and the edge) is printed at every pass while the
    // edge is on, its rows given back from the app's surface. The pour over them is printed at
    // most once a panel frame: the band's own print must lay the liquid over its rows again, or
    // the app shows through the top of the pour until the next frame
    if !cfg!(band_over_app) {
        return;
    }
    let (mut d, mut p) = phone(None);
    p.surface.fill(0xfff3_f2ed);
    show(&mut d, &mut p, Rect::new(0, 0, W, H));
    let isle = [0xd8, 0xd7, 0xd0, 1 << 3 | 0x40];
    for _ in 0..40 {
        p.now += 16_700_000;
        sync_island(&mut d, &mut p, isle);
    }
    finger(&mut d, &mut p, 712, 595, true);
    for k in 1..14 {
        p.now += 16_700_000;
        finger(&mut d, &mut p, 712 - k * 20, 595, true);
    }
    finger(&mut d, &mut p, 452, 595, false);
    // the pour fills the screen, the band's rows with it
    for _ in 0..30 {
        p.now += 16_700_000;
        sync_island(&mut d, &mut p, isle);
    }
    assert!(p.pixel(20, 1200) != 0xfff3_f2ed, "pouring, the screen nearly filled");
    let app = |p: &Phone| (BAND_H..128).filter(|&y| p.pixel(300, y) == 0xfff3_f2ed).count();
    assert_eq!(app(&p), 0, "poured over the band's rows");
    // a pass 4 ms later: the band is printed, the pour is not (once a panel frame)
    p.now += 4_000_000;
    sync_island(&mut d, &mut p, isle);
    assert_eq!(app(&p), 0, "the app never shows through the top of the pour");
}

#[test]
fn on_the_handset_what_a_release_starts_begins_at_the_lift() {
    // display-agent-14: the pour starts at the finger's lift, not at the last pass before it
    // (the time between, up to 50 ms, was given to its first frame)
    if !cfg!(band_over_app) {
        return;
    }
    let (mut d, mut p) = phone(None);
    p.surface.fill(0xfff3_f2ed);
    show(&mut d, &mut p, Rect::new(0, 0, W, H));
    let isle = [0xd8, 0xd7, 0xd0, 1 << 3 | 0x40];
    for _ in 0..40 {
        p.now += 16_700_000;
        sync_island(&mut d, &mut p, isle);
    }
    // a flick, 20 in a frame (1200 px/s), 60 in; let go 40 ms after the last move
    finger(&mut d, &mut p, 712, 595, true);
    for k in 1..=3 {
        p.now += 16_700_000;
        finger(&mut d, &mut p, 712 - k * 40, 595, true);
    }
    p.now += 40_000_000;
    finger(&mut d, &mut p, 592, 595, false);
    let ev = sync_island(&mut d, &mut p, isle).arg;
    assert_eq!(ev & EV_AGENT_OPEN, EV_AGENT_OPEN, "flicked open");
    // the liquid stood 75 in (150 device px): at the lift it is still about there, not 40 ms on
    // into its pour (which would have it 150 in)
    assert!(p.pixel(720 - 140, 595) != 0xfff3_f2ed, "the liquid, 70 in");
    assert_eq!(p.pixel(720 - 200, 595), 0xfff3_f2ed, "the app, 100 in: the pour has only begun");
}

#[test]
fn the_liquid_comes_to_rest_without_a_last_jump() {
    // display-agent-16: at rest within 0.01 px, not within 0.002 of its place along the edge
    // (0.6 px at 297.5)
    use ui::droplet;
    let mut d = rested();
    assert!(d.press(350.0, 297.5, 0.0));
    d.drag(350.0, 357.5, 0.1);
    assert_eq!(d.release(0.1), droplet::NOTHING);
    let (mut last, mut jump) = (d.middle(), 0.0f32);
    for _ in 0..500 {
        d.step(0.004);
        let m = d.middle();
        if m != last {
            jump = (m - last).abs();
        }
        last = m;
    }
    assert_eq!(last, 297.5);
    assert!(jump < 0.02, "the last step to rest: {jump}");
}

#[test]
fn called_back_while_it_leaves_it_turns_round_where_it_is() {
    // display-agent-19: agent.js `out.to(G().out)` keeps the spring's place and speed
    use ui::droplet;
    let mut d = rested();
    d.hide();
    steps(&mut d, 40);
    let r0 = d.reach_at(297.5);
    assert!(r0 > 3.0 && r0 < 12.0, "on its way into the edge: {r0}");
    d.show();
    assert_eq!(d.phase, droplet::SHOWN);
    let mut least = r0;
    for _ in 0..100 {
        d.step(0.004);
        least = least.min(d.reach_at(297.5));
        assert!(d.reach_at(297.5) > 0.0, "never snapped back into the edge");
    }
    assert!(r0 - least < r0, "{r0} {least}");
    assert!((d.reach_at(297.5) - 15.0).abs() < 3.0, "out again: {}", d.reach_at(297.5));
}

#[test]
fn it_swells_when_the_agent_has_answered_and_a_tap_kicks_it() {
    // display-agent-20: agent.js `hint` (plateau + 10 on 0.4/1 and back, with a beckon),
    // `onTap` (a kick of 1.4 beckons), and the first beckon 1.4 s after it appears
    use ui::{droplet, Droplet};
    // the first beckon
    let mut d = Droplet::new();
    d.show();
    steps(&mut d, 1300);
    let rest = d.reach_at(297.5);
    let mut most = 0.0f32;
    for _ in 0..50 {
        d.step(0.004);
        most = most.max(d.reach_at(297.5));
    }
    assert!(most > rest + 3.0, "it beckons 1.4 s after it came: {rest} {most}");
    // answered: the plateau swells by 10 (5 a side) and back, beside a twin that was not told
    let (mut d, mut twin) = (rested(), rested());
    let edge = 297.5 + 23.0 + 20.0;
    d.set_answered(true);
    let mut most = 0.0f32;
    for _ in 0..100 {
        d.step(0.004);
        twin.step(0.004);
        most = most.max(d.reach_at(edge) - twin.reach_at(edge));
    }
    assert!(most > 3.0, "it swells: {most}");
    steps(&mut d, 2000);
    steps(&mut twin, 2000);
    // (told again, it has answered already: nothing more)
    d.set_answered(true);
    steps(&mut d, 200);
    steps(&mut twin, 200);
    assert!((d.reach_at(edge) - twin.reach_at(edge)).abs() < 0.3, "and back, once: {} {}", d.reach_at(edge), twin.reach_at(edge));
    // a tap opens the agent (the owner, 8 December)
    let mut d = rested();
    assert!(d.press(352.0, 297.5, 0.0));
    assert_eq!(d.release(0.08), droplet::OPEN);
}

#[test]
fn display_leaves_room_for_its_rendering_stack_frames() {
    // Display lives on the service's guarded stack (supervisor.c).
    // Keep the object small so nested rendering calls have room.
    let size = core::mem::size_of::<Display>();
    eprintln!("Display: {size} bytes");
    assert!(size < 3 * 1024, "Display takes {size} bytes of its service stack");
}

/// Pictures of the droplet and the agent's edge as Display draws them, for people to look at
/// (not a check): `FILM_DIR=dir`, run with `--ignored film_`.
#[test]
#[ignore]
fn film_of_the_droplet_and_the_edge() {
    let Ok(dir) = std::env::var("FILM_DIR") else { return };
    if !cfg!(band_over_app) {
        return;
    }
    let dump = |p: &Phone, name: &str, x0: u32, y0: u32, w: u32, h: u32| {
        let mut out = format!("P6\n{w} {h}\n255\n").into_bytes();
        for y in y0..y0 + h {
            for x in x0..x0 + w {
                let px = p.pixel(x, y);
                out.extend([(px >> 16) as u8, (px >> 8) as u8, px as u8]);
            }
        }
        std::fs::write(format!("{dir}/{name}.ppm"), out).unwrap();
    };
    // the droplet over Home's ivory: appearing, pulled, let go to open the agent
    let (mut d, mut p) = phone(None);
    p.surface.fill(0xfff3_f2ed);
    show(&mut d, &mut p, Rect::new(0, 0, W, H));
    let isle = [0xd8, 0xd7, 0xd0, 1 << 3 | 0x40];
    let mut frame = 0;
    let tick = |d: &mut Display, p: &mut Phone, n: usize| {
        for _ in 0..n {
            p.now += 16_700_000;
            sync_island(d, p, isle);
        }
    };
    for (n, name) in [(3, "a-appears-50ms"), (3, "b-100ms"), (6, "c-200ms"), (30, "d-rest")] {
        tick(&mut d, &mut p, n);
        dump(&p, &format!("droplet-{name}"), 440, 400, 280, 400);
        frame += 1;
    }
    finger(&mut d, &mut p, 712, 595, true);
    for k in 1..=12 {
        p.now += 16_700_000;
        finger(&mut d, &mut p, 712 - k * 12, 595, true);
        if k == 4 || k == 8 || k == 12 {
            dump(&p, &format!("droplet-e-pull-{}", k * 12 / 2), 440, 400, 280, 400);
        }
    }
    // on past the line (96 logical) and let go: the agent's screen
    for k in 13..=20 {
        p.now += 16_700_000;
        finger(&mut d, &mut p, 712 - k * 12, 595, true);
    }
    dump(&p, "droplet-e-pull-120", 0, 0, W, H);
    finger(&mut d, &mut p, 472, 595, false);
    for (n, name) in [(2, "f-open-33ms"), (3, "g-83ms"), (6, "h-183ms")] {
        tick(&mut d, &mut p, n);
        dump(&p, &format!("droplet-{name}"), 0, 0, W, H);
    }
    let _ = frame;
    // round 4: the band as the reference prints it (8:14, Wi-Fi, the battery at 91), on the
    // light ground and a dark one; and the pour with the edge over it
    for (ground, gname) in [(0xffe0_dfd8_u32, "light"), (0xff1f_1d1c, "dark")] {
        let (_d, p) = band_over(ground, 8 * 60 + 14, 91);
        dump(&p, &format!("band-{gname}"), 0, 0, W, 72);
        let (_d, p) = band_over(ground, 19 * 60 + 1, 91);
        dump(&p, &format!("band-{gname}-1901"), 0, 0, W, 72);
    }
    let (mut d, mut p) = home_with_liquid(EDGE, true);
    pull_open(&mut d, &mut p, EDGE);
    for (n, name) in [(3, "a"), (4, "b"), (8, "c")] {
        for _ in 0..n {
            p.now += 16_700_000;
            sync_island(&mut d, &mut p, EDGE);
        }
        dump(&p, &format!("pour-edge-{name}"), 0, 0, W, H);
    }
    // the edge, listening, two rows and three, on a light and a dark app
    for (ground, gname) in [(0xfff3_f2ed_u32, "light"), (0xff1e_1e1d, "dark")] {
        for (bit, rows) in [(0u8, "two"), (0x80, "three")] {
            for (phase, pname) in [(0u8, "listening"), (1, "thinking")] {
                let (mut d, mut p) = phone(None);
                p.surface.fill(ground);
                show(&mut d, &mut p, Rect::new(0, 0, W, H));
                for _ in 0..70 {
                    p.now += 16_700_000;
                    let _ = d.next_tick_ms(p.now, false);
                    sync_island(&mut d, &mut p, [0x3a, 0x38, 0x35, 1 << 3 | 0x40 | bit | phase]);
                }
                dump(&p, &format!("edge-{gname}-{rows}-{pname}"), 0, 0, W, 128);
            }
        }
    }
}

// ---- display-agent-5: the agent's screen left from the bottom edge is a tracked gesture
// (os/agent.js `lip`): while the finger drags the screen IS the liquid's outline at
// p = clamp(1 + dy / span, 0.02, 1.02); let go, it closes from there at the hand's speed or goes
// back to 1 on the sheet spring with it

/// How far the outline beside the key stands poured out (0: the liquid at rest, 15 in; 1: past
/// the far side, 420).
fn poured(d: &ui::Droplet) -> f32 {
    (d.reach_at(297.5) - 15.0) / 405.0
}

#[test]
fn held_from_the_bottom_edge_the_agents_screen_is_the_outline_at_the_fingers_p() {
    use ui::{droplet, Droplet};
    // the agent's page in front: no liquid
    let mut d = Droplet::new();
    d.tone = 0xff20_4060;
    // taken: p is 1, the page seen whole (nothing of the outline over it)
    assert_eq!(d.track(0.0, false), 1.0);
    assert_eq!(d.phase, droplet::TRACK);
    assert_eq!(d.alpha(), 0.0, "the page whole under the finger");
    // it follows the finger one to one: p = 1 + the way (a share of the span)
    for way in [-0.03f32, -0.1, -0.25, -0.5, -0.8, -0.4, -0.05] {
        let p = d.track(way, false);
        assert!((p - (1.0 + way)).abs() < 1e-6, "{way}: {p}");
        // the same outline the screen pours out on and runs back into (breathing by 1.6 at most)
        assert!((poured(&d) - p).abs() < 1.7 / 405.0 + 1e-4, "{way}: the outline at {p}: {}", poured(&d));
        // the page seen from 0.88 (agent.js `app.style.opacity`), whole at 0.995
        let seen = ((p - 0.88) / 0.115).clamp(0.0, 1.0);
        assert!((d.alpha() - (1.0 - seen)).abs() < 1e-5, "{p}: {}", d.alpha());
        // its colour is the screen's tone once it is a quarter poured
        if p > 0.25 {
            assert_eq!(d.colour(), 0xff20_4060);
        }
    }
    // never past 0.02 nor 1.02
    assert_eq!(d.track(-3.0, false), 0.02);
    assert_eq!(d.track(0.5, false), 1.02);
    // held still it does not move on its own: frames change nothing
    let p = d.track(-0.3, false);
    let before = d.reach_at(500.0);
    assert!(!d.step(0.016), "nothing to print while the finger holds it still");
    assert_eq!(d.tracked().map(|t| t.0), Some(p));
    // (only the breath of the liquid it runs back into, a third of 1.6 at 0.7)
    assert!((d.reach_at(500.0) - before).abs() < 0.3 * 1.6 * 2.0 + 0.01);
    // and it is no droplet a finger can take, nor anything that holds the app's frames back
    assert!(d.hit().is_none() && !d.covers() && d.visible());
}

#[test]
fn both_lips_hide_the_surface_switch_at_every_corner() {
    for top in [false, true] {
        for going in [false, true] {
            let mut d = ui::Droplet::new();
            d.set_top(top);
            for p in [0.865, 0.872, 0.88] {
                d.track(p - 1.0, going);
                assert_eq!(d.alpha(), 1.0);
                for x in [0, W - 1] {
                    for y in [0, H - 1] {
                        assert_eq!(d.cover(x, y), 1.0, "top={top} going={going} p={p} ({x},{y})");
                    }
                }
            }
        }
    }
}

#[test]
fn let_go_it_closes_from_where_it_stands_at_the_hands_speed() {
    use ui::{droplet, Droplet};
    // slow (the hand slower than the curve begins): the closing's own tau 0.075 from p, no jump
    let mut d = Droplet::new();
    d.track(-0.4, false);
    let p0 = poured(&d);
    d.track_close(-1.0);
    assert_eq!(d.phase, droplet::CLOSING);
    assert!((poured(&d) - p0).abs() < 1.7 / 405.0 + 1e-4, "from where it stood: {p0} {}", poured(&d));
    assert_eq!(d.alpha(), 1.0);
    steps(&mut d, 76);
    assert!((poured(&d) / 0.6 - (-76.0f32 / 75.0).exp()).abs() < 0.03, "e^-1 of 0.6 after 75 ms: {}", poured(&d));
    steps(&mut d, 500);
    assert_eq!(d.phase, droplet::SHOWN, "into the liquid at rest, which stays (the agent is there)");
    // thrown: a hand faster than the curve begins shortens tau to the hand's (0.6 / 10 p/s =
    // 0.06), so the curve begins at the hand's speed
    let mut d = Droplet::new();
    d.track(-0.4, false);
    d.track_close(-10.0);
    let a = poured(&d);
    d.step(0.002);
    let v = (a - poured(&d)) / 0.002;
    assert!((v - 10.0).abs() < 0.6, "it goes on at the hand's speed: {v} p/s");
    // faster still: never shorter than the least tau, 0.04
    let mut d = Droplet::new();
    d.track(-0.4, false);
    d.track_close(-60.0);
    steps(&mut d, 40);
    assert!((poured(&d) / 0.6 - (-1.0f32).exp()).abs() < 0.03, "tau 0.04: {}", poured(&d));
    // thrown down while it closes (a mind changed in the last ms, still past the line): no
    // shortening by a speed the other way
    let mut d = Droplet::new();
    d.track(-0.6, false);
    d.track_close(3.0);
    steps(&mut d, 76);
    assert!((poured(&d) / 0.4 - (-76.0f32 / 75.0).exp()).abs() < 0.03, "{}", poured(&d));
    // the agent gone: the liquid runs into the edge with it
    let mut d = Droplet::new();
    d.track(-0.4, true);
    d.track_close(-2.0);
    steps(&mut d, 600);
    assert_eq!(d.phase, droplet::HIDDEN);
    assert!(!d.visible());
}

#[test]
fn let_go_short_it_goes_back_to_one_on_the_sheet_spring_with_the_hands_speed() {
    use ui::{droplet, Droplet};
    let mut d = Droplet::new();
    d.track(-0.2, false);
    d.track_back(1.5, true);
    assert_eq!(d.phase, droplet::BACK);
    let a = d.tracked().unwrap().0;
    d.step(0.002);
    let v = (d.tracked().unwrap().0 - a) / 0.002;
    assert!((v - 1.5).abs() < 0.1, "it goes on at the hand's speed: {v}");
    // on the sheet spring (0.42 s, critically damped): never past the whole screen; the page
    // seen again from 0.88 on the way, the outline gone at 1
    let (mut most, mut last_alpha, mut ms) = (0.0f32, 1.0f32, 0);
    while d.phase == droplet::BACK {
        d.step(0.004);
        ms += 4;
        if let Some((p, _)) = d.tracked() {
            most = most.max(p);
            assert!(d.alpha() <= last_alpha + 1e-6, "the page only comes in");
            last_alpha = d.alpha();
        }
        assert!(ms < 2000);
    }
    assert!(most <= 1.0 + 1e-4, "no overshoot: {most}");
    assert!((300..=900).contains(&ms), "settled on the sheet spring: {ms} ms");
    assert_eq!(d.phase, droplet::HIDDEN);
    assert!(!d.visible(), "the page alone again");
    // caught on its way back, it is taken where it stands: no jump
    let mut d = Droplet::new();
    d.track(-0.3, false);
    d.track_back(0.0, true);
    steps(&mut d, 60);
    let at = d.tracked().unwrap().0;
    assert!(at > 0.7 && at < 0.95, "{at}");
    assert!((d.track(0.0, false) - at).abs() < 1e-6, "taken where it stood");
    assert!((d.track(-0.1, false) - (at - 0.1)).abs() < 1e-6, "and it follows from there");
    // from 1.02 (pulled down past the whole screen) it comes back to 1
    let mut d = Droplet::new();
    d.track(0.4, false);
    d.track_back(0.0, true);
    steps(&mut d, 1000);
    assert_eq!(d.phase, droplet::HIDDEN);
    // let go over the app under it (the surface holds Home's frame, not the page): the page is
    // not seen through the outline until it is in the surface; in before 0.88 (as the runtime
    // times it), it is seen on the way's own progress
    let mut d = Droplet::new();
    d.track(-0.3, false);
    d.track_back(0.0, false);
    steps(&mut d, 60);
    let p = d.tracked().unwrap().0;
    assert!(p < 0.88, "{p}");
    assert_eq!(d.alpha(), 1.0, "the page is not in the surface: not seen");
    d.page_in();
    while d.tracked().is_some_and(|t| t.0 < 0.95) {
        d.step(0.004);
    }
    let p = d.tracked().unwrap().0;
    assert!((d.alpha() - (1.0 - ((p - 0.88) / 0.115).clamp(0.0, 1.0))).abs() < 1e-5, "seen on the way's own progress: {}", d.alpha());
    // in late (the way past 0.88): it comes in on the opening's own short ease (QUICK, 140 ms),
    // from not seen, never cut in at the way's place
    let mut d = Droplet::new();
    d.track(-0.3, false);
    d.track_back(0.0, false);
    steps(&mut d, 200);
    let p = d.tracked().unwrap().0;
    assert!(p > 0.9, "past where the page is seen: {p}");
    assert_eq!(d.alpha(), 1.0, "the page is not in the surface: not seen");
    d.page_in();
    d.step(0.004);
    let a = d.alpha();
    assert!(a > 0.9 && a < 1.0, "it begins to come in, no jump: {a}");
    let mut last = a;
    let mut ms = 4;
    while d.phase == droplet::BACK {
        d.step(0.004);
        ms += 4;
        if d.phase == droplet::BACK {
            assert!(d.alpha() <= last + 1e-6, "the page only comes in");
            last = d.alpha();
        }
        assert!(ms < 2000);
    }
    assert!(ms >= 140, "whole only after its ease: {ms} ms");
    assert_eq!(d.phase, droplet::HIDDEN);
    // back at 1 before the page is in: the tone over all of it, held still (never the app under
    // it bare), until the page comes
    let mut d = Droplet::new();
    d.track(-0.3, false);
    d.track_back(0.0, false);
    steps(&mut d, 1500);
    assert_eq!(d.phase, droplet::BACK);
    assert_eq!((d.tracked().unwrap().0, d.alpha()), (1.0, 1.0));
    assert!(!d.step(0.016), "nothing to print while it waits");
    d.page_in();
    steps(&mut d, 200);
    assert_eq!(d.phase, droplet::HIDDEN, "the page whole once it came");
    // caught again on its way back before the page was in: the hold keeps the page unseen
    // (the surface holds the app under it still) until it comes
    let mut d = Droplet::new();
    d.track(-0.3, false);
    d.track_back(0.0, false);
    steps(&mut d, 200);
    let at = d.tracked().unwrap().0;
    assert!(at > 0.9);
    assert!((d.track(0.0, false) - at).abs() < 1e-6, "taken where it stood");
    assert_eq!(d.alpha(), 1.0, "the app under it is not seen through the outline");
    d.page_in();
    let p = d.track(0.01, false);
    assert!((d.alpha() - (1.0 - ((p - 0.88) / 0.115).clamp(0.0, 1.0))).abs() < 1e-5);
}

fn lip(d: &mut Display, p: &mut Phone, value: u32, x: f32, under: bool) -> Message {
    let mut m = Message::new(EXECUTE, SCREEN_LIP, value);
    m.arg = x.to_bits();
    m.data[0] = under as u8;
    // (printed at once: the checks read the screen right after)
    m.data[1] = 1;
    call(d, p, m)
}

/// The agent's page in the tests: its ground, and a block of its content (text, a plate) on it.
const AGENT_PAGE: u32 = 0xff20_2020;
const AGENT_TEXT: u32 = 0xffe8_e6e0;
const TEXT_AT: (u32, u32) = (300, 350);

fn agent_page(p: &mut Phone) {
    p.surface.fill(AGENT_PAGE);
    for y in 300..400 {
        p.surface[(y * W + 200) as usize..(y * W + 500) as usize].fill(AGENT_TEXT);
    }
}

/// A phone with Home's frame, then the agent's page in front (its liquid gone).
fn agent_in_front(isle: [u8; 4]) -> (Display, Phone) {
    let (mut d, mut p) = phone(None);
    p.surface.fill(0xfff3_f2ed);
    show(&mut d, &mut p, Rect::new(0, 0, W, H));
    for title in ["Home"; 40].iter().chain(["AGENT"; 1].iter()) {
        p.now += 16_700_000;
        sync_titled(&mut d, &mut p, title, isle);
    }
    agent_page(&mut p);
    show(&mut d, &mut p, Rect::new(0, 0, W, H));
    for _ in 0..30 {
        p.now += 16_700_000;
        sync_titled(&mut d, &mut p, "AGENT", isle);
    }
    (d, p)
}

#[test]
fn the_lip_is_refused_where_there_is_no_agents_screen_to_hold() {
    let (mut d, mut p) = phone(None);
    // no band over the app (or not the agent's page in front): no liquid to draw it with
    assert_eq!(lip(&mut d, &mut p, LIP_HOLD, 0.0, false).op, DENIED);
    assert_eq!(lip(&mut d, &mut p, LIP_CLOSE, -1.0, true).op, DENIED);
    assert_eq!(lip(&mut d, &mut p, LIP_HOLD, f32::NAN, false).op, INVALID);
    assert_eq!(lip(&mut d, &mut p, 9, 0.0, false).op, INVALID);
    if !cfg!(band_over_app) {
        return;
    }
    let isle = [0xd8, 0xd7, 0xd0, 1 << 3 | 0x40];
    let (mut d, mut p) = agent_in_front(isle);
    // let go without a hold: nothing to let go of
    assert_eq!(lip(&mut d, &mut p, LIP_BACK, 0.0, false).op, DENIED);
    assert_eq!(lip(&mut d, &mut p, LIP_HOLD, 0.0, false).op, OK);
}

#[test]
fn on_the_handset_the_agents_screen_follows_a_finger_from_the_bottom_edge_and_closes_from_there() {
    if !cfg!(band_over_app) {
        return;
    }
    let isle = [0xd8, 0xd7, 0xd0, 1 << 3 | 0x40];
    // (round 4: the outline is the agent's screen itself, its page's own ground, not the tone the
    // agent tells for its island: a light grey over a dark page flashed)
    let tone = AGENT_PAGE;
    let (mut d, mut p) = agent_in_front(isle);
    assert_eq!(p.pixel(100, 1200), AGENT_PAGE, "the agent's page");
    // taken from the bottom edge: p is 1 and the page is whole
    let r = lip(&mut d, &mut p, LIP_HOLD, 0.0, false);
    assert_eq!((r.op, f32::from_bits(r.arg)), (OK, 1.0));
    assert_eq!(p.pixel(TEXT_AT.0, TEXT_AT.1), AGENT_TEXT, "the page whole under the finger");
    // drawn up a little: the outline (all of the screen) with the page seen through it
    let r = lip(&mut d, &mut p, LIP_HOLD, -0.06, false);
    assert!((f32::from_bits(r.arg) - 0.94).abs() < 1e-6);
    let c = p.pixel(TEXT_AT.0, TEXT_AT.1);
    assert!(c != AGENT_TEXT && c != tone, "the page's content seen through its ground: {c:08x}");
    assert_eq!(p.pixel(100, 1200), AGENT_PAGE, "its ground is its ground");
    // on past 0.88: the tone alone; the runtime then puts Home's frame in the surface, which is
    // seen only where the outline has drawn in
    let r = lip(&mut d, &mut p, LIP_HOLD, -0.3, false);
    assert!((f32::from_bits(r.arg) - 0.7).abs() < 1e-6);
    p.surface.fill(0xfff3_f2ed);
    show(&mut d, &mut p, Rect::new(0, 0, W, H));
    assert_eq!(p.pixel(600, 1200), tone, "inside the outline at 0.7");
    assert_eq!(p.pixel(100, 1200), 0xfff3_f2ed, "Home beside it (123 px in from the left at 0.7)");
    // held still: nothing moves while the band and the frames go on
    for _ in 0..5 {
        p.now += 16_700_000;
        sync_titled(&mut d, &mut p, "AGENT", isle);
    }
    assert_eq!((p.pixel(600, 1200), p.pixel(100, 1200)), (tone, 0xfff3_f2ed));
    // (0.7 of the way from 15 to 420 in: 298.5 from the key's edge, 61.5 from the left)
    assert_eq!(p.pixel(110, 1200), 0xfff3_f2ed);
    assert_eq!(p.pixel(136, 1200), tone);
    // let go, thrown up: it closes from 0.7 at once (the surface holds Home already)
    assert_eq!(lip(&mut d, &mut p, LIP_CLOSE, -3.0, true).op, OK);
    for _ in 0..6 {
        p.now += 16_700_000;
        sync_titled(&mut d, &mut p, "AGENT", isle);
    }
    // 100 ms: 0.7 e^(-100/75) = 0.18, in to 88 from the key's edge
    assert_eq!(p.pixel(300, 1200), 0xfff3_f2ed, "run back from where the finger left it");
    // only now does the runtime hand over to Home: the closing goes on, not begun again
    p.now += 16_700_000;
    sync_titled(&mut d, &mut p, "Home", isle);
    assert_eq!(p.pixel(300, 1200), 0xfff3_f2ed, "not begun again from the whole screen");
    assert_eq!(p.pixel(600, 1200), 0xfff3_f2ed);
    for _ in 0..30 {
        p.now += 16_700_000;
        sync_titled(&mut d, &mut p, "Home", isle);
    }
    // the liquid at rest beside the key again (the agent is there)
    assert_eq!(p.pixel(715, 595), 0xff00_0000, "the liquid at rest");
    assert_eq!(p.pixel(600, 1200), 0xfff3_f2ed);
}

#[test]
fn on_the_handset_a_screen_let_go_short_goes_back_and_the_agent_stays() {
    if !cfg!(band_over_app) {
        return;
    }
    let isle = [0xd8, 0xd7, 0xd0, 1 << 3 | 0x40];
    let tone = AGENT_PAGE;
    let (mut d, mut p) = agent_in_front(isle);
    lip(&mut d, &mut p, LIP_HOLD, 0.0, false);
    lip(&mut d, &mut p, LIP_HOLD, -0.2, false);
    p.surface.fill(0xfff3_f2ed);
    show(&mut d, &mut p, Rect::new(0, 0, W, H));
    assert_eq!(p.pixel(100, 1200), tone, "inside the outline at 0.8 (it covers all)");
    // let go short: the runtime puts the agent's page back in the surface first, then lets go
    agent_page(&mut p);
    show(&mut d, &mut p, Rect::new(0, 0, W, H));
    assert_eq!(p.pixel(TEXT_AT.0, TEXT_AT.1), tone, "the tone over all still: no page shows bare");
    assert_eq!(lip(&mut d, &mut p, LIP_BACK, 0.5, true).op, OK);
    let mut events = 0;
    for _ in 0..50 {
        p.now += 16_700_000;
        events |= sync_titled(&mut d, &mut p, "AGENT", isle).arg;
    }
    assert_eq!(p.pixel(TEXT_AT.0, TEXT_AT.1), AGENT_TEXT, "the page whole again");
    assert_eq!(p.pixel(715, 595), AGENT_PAGE, "and no liquid at the key: the page is in front");
    assert_eq!(events & (EV_AGENT_OPEN | EV_AGENT_AWAY | EV_HOME), 0, "nothing for the runtime to do");
}

#[test]
fn on_the_handset_the_agent_leaving_while_held_closes_from_where_it_stands() {
    // the power key pressed twice (or the agent going) while a finger holds the screen: it runs
    // back from the finger's p, not from the whole screen
    if !cfg!(band_over_app) {
        return;
    }
    let isle = [0xd8, 0xd7, 0xd0, 1 << 3 | 0x40];
    let tone = AGENT_PAGE;
    let (mut d, mut p) = agent_in_front(isle);
    lip(&mut d, &mut p, LIP_HOLD, 0.0, false);
    lip(&mut d, &mut p, LIP_HOLD, -0.4, false);
    p.surface.fill(0xfff3_f2ed);
    show(&mut d, &mut p, Rect::new(0, 0, W, H));
    p.now += 16_700_000;
    sync_titled(&mut d, &mut p, "Home", isle);
    assert_eq!(p.pixel(100, 1200), 0xfff3_f2ed, "from 0.6, not from the whole screen");
    assert_eq!(p.pixel(700, 1200), tone);
    // a hold that comes after it has gone is refused
    assert_eq!(lip(&mut d, &mut p, LIP_HOLD, -0.4, false).op, DENIED);
    for _ in 0..40 {
        p.now += 16_700_000;
        sync_titled(&mut d, &mut p, "Home", isle);
    }
    assert_eq!(p.pixel(600, 1200), 0xfff3_f2ed);
    assert_eq!(p.pixel(715, 595), 0xff00_0000, "the liquid at rest");
}

#[test]
fn on_the_handset_a_fingers_every_move_on_the_agents_screen_is_printed_once_a_panel_frame() {
    // the touch controller reports about 250 moves a second: the outline (most of the screen)
    // is printed once a panel frame, the latest p, unless the runtime asks for it at once
    if !cfg!(band_over_app) {
        return;
    }
    let isle = [0xd8, 0xd7, 0xd0, 1 << 3 | 0x40];
    let tone = AGENT_PAGE;
    let (mut d, mut p) = agent_in_front(isle);
    lip(&mut d, &mut p, LIP_HOLD, 0.0, false);
    lip(&mut d, &mut p, LIP_HOLD, -0.4, false);
    p.surface.fill(0xfff3_f2ed);
    show(&mut d, &mut p, Rect::new(0, 0, W, H));
    assert_eq!(p.pixel(300, 1200), tone);
    // two moves 4 ms apart, not asked at once: the first frame's print waits
    let hold = |d: &mut Display, p: &mut Phone, x: f32| {
        let mut m = Message::new(EXECUTE, SCREEN_LIP, LIP_HOLD);
        m.arg = x.to_bits();
        d.call(p, OPEN, m)
    };
    p.now += 4_000_000;
    assert_eq!(f32::from_bits(hold(&mut d, &mut p, -0.7).arg), 0.3);
    p.now += 4_000_000;
    assert_eq!(f32::from_bits(hold(&mut d, &mut p, -0.75).arg), 0.25);
    assert_eq!((p.pixel(300, 1200), p.pixel(300, 700)), (tone, tone), "not printed at each move");
    // Display's own pass when the frame is up prints the latest
    let wait = d.next_tick_ms(p.now, false).unwrap();
    assert!(wait <= 8, "{wait}");
    p.now += wait as u64 * 1_000_000;
    d.tick(&mut p);
    // (at 0.25 its plateau, 116 in, runs about the key's height)
    assert_eq!(p.pixel(300, 700), 0xfff3_f2ed, "the outline at 0.25");
    assert_eq!(p.pixel(700, 700), tone);
}

// ---- round 4: the band and the liquid printed once a frame, in one pass, never the app bare under
// the liquid (diag-agent 4-10, 12 and MISSED; diag-look 1, 5; diag-swipe-recognition 9 and the lip)

const HOME: u32 = 0xfff3_f2ed;
/// The agent there, the edge its form (bit 6) or not, in the tone it tells for its island.
const EDGE: [u8; 4] = [0xd8, 0xd7, 0xd0, 1 << 3 | 0x40];
const NO_EDGE: [u8; 4] = [0xd8, 0xd7, 0xd0, 1 << 3];

/// Home's frame and the agent there (its liquid out and at rest beside the key).
fn home_with_liquid(isle: [u8; 4], cached: bool) -> (Display, Phone) {
    let (mut d, mut p) = phone(None);
    p.cached = cached;
    p.surface.fill(HOME);
    show(&mut d, &mut p, Rect::new(0, 0, W, H));
    for _ in 0..40 {
        p.now += 16_700_000;
        sync_island(&mut d, &mut p, isle);
    }
    (d, p)
}

/// Pulled in past its line and let go: its screen pours out.
fn pull_open(d: &mut Display, p: &mut Phone, isle: [u8; 4]) {
    finger(d, p, 712, 595, true);
    for k in 1..14 {
        p.now += 16_700_000;
        finger(d, p, 712 - k * 20, 595, true);
    }
    finger(d, p, 452, 595, false);
    assert_eq!(sync_island(d, p, isle).arg & EV_AGENT_OPEN, EV_AGENT_OPEN);
}

#[cfg(band_over_app)]
#[test]
fn launch_keeps_the_held_tab_when_the_app_layer_is_copied() {
    for (top, background, steps, ms) in [(false, HOME, 26, 50), (false, 0xff35_5260, 13, 17), (false, HOME, 3, 12), (true, HOME, 13, 17)] {
        let mut p = Phone::new();
        p.layer_capable = true;
        p.layer_alpha = true;
        let mut d = Display::new();
        let live = |d: &mut Display, p: &mut Phone| {
            let mut m = Message::new(EXECUTE, SCREEN_SYNC, SYNC_FOCUSED | SYNC_APP | SYNC_MIC | SYNC_CAM);
            m.put_text(b"Home");
            m.tail[4] = VOICE_ACTIVE | VOICE_AGENT_MIC_ONLY;
            m.tail[7] = (5 << 3) | top as u8;
            m.data[28..32].copy_from_slice(&NO_EDGE);
            call(d, p, m)
        };
        live(&mut d, &mut p);
        p.surface.fill(background);
        show(&mut d, &mut p, Rect::new(0, 0, W, H));
        for _ in 0..40 {
            p.now += 16_700_000;
            live(&mut d, &mut p);
        }
        let at = |distance| if top { (360, 40 + distance) } else { (712 - distance, 595) };
        let (x, y) = at(0);
        finger(&mut d, &mut p, x, y, true);
        for k in 1..=steps {
            p.now += ms * 1_000_000;
            let (x, y) = at(k * 260 / steps);
            finger(&mut d, &mut p, x, y, true);
        }
        assert!(p.layer.is_some());
        let inside = (if top { 120 * W + 360 } else { 640 * W + 650 }) as usize;
        let black = 0xff00_0000;
        assert_eq!(p.screen[inside], black, "inside the held tab");
        // The normal drag releases with a flip still pending. The layer copy
        // and forced redraw must both survive until the next writable frame.
        p.flip_pending = steps == 13;
        let (x, y) = at(260);
        finger(&mut d, &mut p, x, y, false);
        assert_eq!(live(&mut d, &mut p).arg & EV_AGENT_OPEN, EV_AGENT_OPEN);
        assert!(p.layer.is_none());
        if p.flip_pending {
            // An early Agent page must not leak through the rebuilt header.
            p.surface.fill(0xff20_4060);
            show_only(&mut d, &mut p, Rect::new(0, 0, W, H));
            p.flip_pending = false;
            p.now += 16_700_000;
            live(&mut d, &mut p);
        }
        // The old interior and fractional boundary must both come from a
        // fresh composition against the app, including the slow pull's tail.
        if !top {
            assert_eq!(p.pixel(80, 60), background, "the original app still under the header");
            for y in [500, 595, 640, 720] {
                for x in 0..W {
                    let coverage = d.liquid().1.cover(x, y);
                    let expected = ui::regrow(background, 0, 0.0, black, coverage);
                    assert_eq!(p.pixel(x, y), expected, "({x},{y}) at release, {steps} steps");
                }
            }
        }
        let start = p.put_px;
        for frame in 0..16 {
            assert_eq!(p.screen[inside], black, "exposed app at frame {frame}, top={top}, steps={steps}");
            assert_eq!(p.pixel(210, 32), 0xffff5a14, "camera lamp");
            let glow = p.pixel(W - 72, 0);
            assert!(glow & 255 > (glow >> 16) & 255, "live voice glow");
            p.now += 16_700_000;
            live(&mut d, &mut p);
        }
        if !top {
            assert!(p.put_px - start < 2 * PIXELS as u64, "only repaint the moving edge after the copy");
        }
    }
}

#[test]
fn round4_the_liquid_at_rest_is_never_given_back_bare_while_the_app_under_it_draws() {
    // agent-4: the composition copied the liquid's rows bare and the liquid was painted back
    // only after the band: the panel showed the app without it (the flash). Watched at every
    // call to the board: never the app's colour where the liquid stands
    if !cfg!(band_over_app) {
        return;
    }
    // (on a board that does not let Display read the surface, each row is still copied into
    // scanout and painted over there: a row bare for the moment between, as before; the screens
    // come out the same, `round4_both_ways_print_the_same`)
    for cached in [true] {
        let (mut d, mut p) = home_with_liquid(NO_EDGE, cached);
        assert_eq!(p.pixel(712, 595), 0xff00_0000, "the liquid at rest");
        p.watch = vec![(712, 595, HOME), (712, 595, 0xffff_ffff), (705, 590, HOME), (705, 590, 0xffff_ffff)];
        let mut last = HOME;
        for k in 0..120 {
            last = if k % 2 == 0 { 0xffff_ffff } else { HOME };
            p.surface.fill(last);
            p.now += 8_300_000;
            show(&mut d, &mut p, Rect::new(0, 0, W, H));
            p.now += 8_300_000;
            sync_island(&mut d, &mut p, NO_EDGE);
        }
        assert!(p.caught.is_empty(), "the app shown bare where the liquid stands (cached {cached}): {:?}", &p.caught[..p.caught.len().min(5)]);
        assert_eq!(p.pixel(600, 595), last, "beside it the app's own new frame");
        assert_eq!(p.pixel(712, 595), 0xff00_0000);
    }
}

#[test]
fn round4_the_band_is_printed_once_a_panel_frame_whatever_calls_come() {
    // agent-5: with the voice live the band was given back and printed again at every call (a
    // touch poll every 4 ms): 18 to 32 strips a call
    if !cfg!(band_over_app) {
        return;
    }
    let (mut d, mut p) = home_with_liquid(EDGE, true);
    p.band_rows_put = 0;
    let start = p.now;
    for _ in 0..60 {
        p.now += 4_000_000;
        finger(&mut d, &mut p, 0, 0, false);
    }
    let frames = ((p.now - start) / 16_666_667 + 1) as u64;
    // (the liquid round the screen: of the top 128 rows the corners' 48 whole, the rest at its
    // two sides, 208 writes a print)
    assert!(p.band_rows_put <= frames * 208, "{} band rows written over {frames} frames", p.band_rows_put);
    // (the liquid is no longer poured round the screen since 9 Dec, night: POUR_ROUND; nothing moves
    // there every frame, so only the most is checked)
}

/// The first column from x 260 on that is not Home's, on row y (the pour's inner edge; the
/// agent's dots stand left of 260 and, at the right, inside the pour).
fn inner_edge(p: &Phone, y: u32) -> u32 {
    (260..W).find(|&x| p.pixel(x, y) != HOME).unwrap_or(W)
}

#[test]
fn round4_no_break_at_the_band_row_while_it_pours() {
    // agent-6: the band's print (every pass) painted the liquid's newest state over the band's
    // rows while the rest waited for the 15 ms gate: the outline broke at row 128 by 26-61 px
    if !cfg!(band_over_app) {
        return;
    }
    let (mut d, mut p) = home_with_liquid(EDGE, true);
    pull_open(&mut d, &mut p, EDGE);
    for k in 0..24 {
        p.now += if k % 2 == 0 { 16_700_000 } else { 5_000_000 };
        sync_island(&mut d, &mut p, EDGE);
        let x: Vec<i64> = (125..132).map(|y| inner_edge(&p, y) as i64).collect();
        if x.iter().all(|&v| v == W as i64) || x.iter().all(|&v| v == 260) {
            continue;
        }
        // (rows 125..131: the step at 127 -> 128 no larger than its neighbours')
        let at = (x[2] - x[3]).abs();
        let around = (x[1] - x[2]).abs().max((x[3] - x[4]).abs());
        assert!(at <= around + 3, "pass {k}: the outline breaks at the band's last row: {x:?}");
    }
}

#[test]
fn round4_a_pour_whose_page_never_comes_still_fades() {
    // the page fades in only once it is handed over; a runtime that says the agent is in front
    // and never hands a frame over must not leave the screen poured over for good
    if !cfg!(band_over_app) {
        return;
    }
    let (mut d, mut p) = home_with_liquid(NO_EDGE, true);
    pull_open(&mut d, &mut p, NO_EDGE);
    for _ in 0..20 {
        p.now += 16_700_000;
        sync_island(&mut d, &mut p, NO_EDGE);
    }
    let pour = p.pixel(20, 1200);
    assert_ne!(pour, HOME, "poured");
    // in front, no frame: still poured a moment on
    for _ in 0..6 {
        p.now += 16_700_000;
        sync_titled(&mut d, &mut p, "AGENT", NO_EDGE);
    }
    assert_eq!(p.pixel(20, 1200), pour, "waiting for the page");
    // a quarter second on it fades in whatever the surface holds, and frames show again
    for _ in 0..40 {
        p.now += 16_700_000;
        sync_titled(&mut d, &mut p, "AGENT", NO_EDGE);
    }
    assert_eq!(p.pixel(20, 1200), HOME, "faded in: the surface's last frame");
    p.surface.fill(0xff30_3030);
    assert_eq!(show(&mut d, &mut p, Rect::new(0, 0, W, H)).op, OK, "the screen is the app's again");
    assert_eq!(p.pixel(20, 1200), 0xff30_3030);
}

#[test]
fn round4_the_band_rows_keep_home_while_it_pours() {
    // agent-7: the agent's page handed over while it poured was given back on the band's rows (a
    // dark bar over Home for about 83 ms)
    if !cfg!(band_over_app) {
        return;
    }
    let page = 0xff20_4060;
    let (mut d, mut p) = home_with_liquid(NO_EDGE, true);
    pull_open(&mut d, &mut p, NO_EDGE);
    p.now += 16_700_000;
    sync_island(&mut d, &mut p, NO_EDGE);
    // the runtime hands the page over (its title still Home's)
    p.surface.fill(page);
    show_only(&mut d, &mut p, Rect::new(0, 0, W, H));
    for _ in 0..12 {
        p.now += 16_700_000;
        sync_island(&mut d, &mut p, NO_EDGE);
        for (x, y) in [(300, 8), (300, 60), (60, 100), (300, 200)] {
            assert_ne!(p.pixel(x, y), page, "the agent's page bare at {x},{y} while it pours");
        }
    }
}

#[test]
fn round4_the_liquid_edge_is_gone_under_the_pour() {
    // the agent's own screen has no liquid round it (the owner, 8 December: "the keyboard
    // scooping around the edge should no longer be the case"): the pour covers it and it is gone
    if !cfg!(band_over_app) {
        return;
    }
    let (mut d, mut p) = home_with_liquid(EDGE, true);
    pull_open(&mut d, &mut p, EDGE);
    for _ in 0..20 {
        p.now += 16_700_000;
        sync_island(&mut d, &mut p, EDGE);
    }
    assert_ne!(p.pixel(200, 100), HOME, "poured over the top corner");
    assert!(!d.edge_visible());
}

#[test]
fn round4_prints_never_read_scanout_where_display_may_read_the_surface() {
    // agent-8: scanout is device memory on the Moto G Play: the outline's prints read back every
    // pixel they mixed (1.15 M reads a print). Composed in Display's own memory, they read none
    if !cfg!(band_over_app) {
        return;
    }
    let (mut d, mut p) = agent_in_front(EDGE);
    for x in [0.0f32, -0.03, -0.12, -0.3, -0.6] {
        let before = p.scanout_calls;
        assert_eq!(lip(&mut d, &mut p, LIP_HOLD, x, false).op, OK);
        // (a print touches scanout's tail: the viewer's dirty record and the frame budget)
        assert!(p.scanout_calls - before <= 4, "the outline at {}: {} reads of scanout", 1.0 + x, p.scanout_calls - before);
    }
    // a print that changes nothing writes nothing: held still at the whole page
    let (mut d, mut p) = agent_in_front(EDGE);
    lip(&mut d, &mut p, LIP_HOLD, 0.0, false);
    let px = p.put_px;
    lip(&mut d, &mut p, LIP_HOLD, 0.0, false);
    assert!(p.put_px - px <= 128 * W as u64, "only the band's rows (the edge moves): {} px", p.put_px - px);
}

#[test]
fn round4_a_pour_that_has_filled_the_screen_writes_nothing() {
    // agent-8 (c): once the pour covers every row in its colour, a frame of it wrote 1,152,000
    // stores of an unchanged tone
    if !cfg!(band_over_app) {
        return;
    }
    let (mut d, mut p) = home_with_liquid(NO_EDGE, true);
    pull_open(&mut d, &mut p, NO_EDGE);
    let mut frames = Vec::new();
    for _ in 0..40 {
        p.now += 16_700_000;
        let px = p.put_px;
        sync_island(&mut d, &mut p, NO_EDGE);
        frames.push(p.put_px - px);
    }
    assert!(p.pixel(20, 1200) != HOME && p.pixel(20, 20) != HOME, "poured");
    assert!(frames[30..].iter().all(|&n| n == 0), "a filled pour writes nothing: {frames:?}");
    // and while it grows, only what it grew by (and its colour's last change, a quarter in)
    assert!(frames[12..30].iter().all(|&n| n < 200_000), "{frames:?}");
}

#[test]
fn round4_the_pour_is_the_agents_own_ground_once_seen() {
    // diag-agent MISSED (the biggest): the pour, the outline and the closing were drawn in the
    // island's tone (a light grey) over a dark page. Once Display has seen the page, its ground
    if !cfg!(band_over_app) {
        return;
    }
    let (mut d, mut p) = agent_in_front(NO_EDGE);
    // the agent leaves; Home in front, the liquid back at rest beside the key
    p.surface.fill(HOME);
    for _ in 0..3 {
        p.now += 16_700_000;
        sync_titled(&mut d, &mut p, "Home", NO_EDGE);
    }
    show(&mut d, &mut p, Rect::new(0, 0, W, H));
    for _ in 0..60 {
        p.now += 16_700_000;
        sync_titled(&mut d, &mut p, "Home", NO_EDGE);
    }
    assert_eq!(p.pixel(712, 595), 0xff00_0000, "the liquid at rest");
    pull_open(&mut d, &mut p, NO_EDGE);
    for _ in 0..16 {
        p.now += 16_700_000;
        sync_island(&mut d, &mut p, NO_EDGE);
    }
    assert_eq!(p.pixel(20, 1200), AGENT_PAGE, "the agent's screen pours out in its own ground");
    // the closing too: the page in front, then left with its key
    for _ in 0..3 {
        p.now += 16_700_000;
        sync_titled(&mut d, &mut p, "AGENT", NO_EDGE);
    }
    agent_page(&mut p);
    show(&mut d, &mut p, Rect::new(0, 0, W, H));
    for _ in 0..30 {
        p.now += 16_700_000;
        sync_titled(&mut d, &mut p, "AGENT", NO_EDGE);
    }
    assert_eq!(p.pixel(TEXT_AT.0, TEXT_AT.1), AGENT_TEXT, "the page whole");
    p.now += 16_700_000;
    sync_titled(&mut d, &mut p, "Home", NO_EDGE);
    p.surface.fill(HOME);
    show(&mut d, &mut p, Rect::new(0, 0, W, H));
    let c = p.pixel(20, 1200);
    assert!(c == AGENT_PAGE || c == HOME, "the closing in the page's ground, never a light grey: {c:08x}");
}

#[test]
fn round4_the_first_pour_never_floods_the_screen_light() {
    // the first time after a start Display has not seen the agent's page: the pour was the tone
    // the agent tells, its island's light grey, a flood of it over Home and then a dark page
    // crossfading in. Now it stays the liquid's black until the page fades in over it
    if !cfg!(band_over_app) {
        return;
    }
    let (mut d, mut p) = home_with_liquid(NO_EDGE, true);
    pull_open(&mut d, &mut p, NO_EDGE);
    let luma = |c: u32| (((c >> 16) & 255) * 3 + ((c >> 8) & 255) * 6 + (c & 255)) / 10;
    let mut covered = 0;
    for k in 0..40 {
        if k == 4 {
            // the runtime brings the agent's page
            agent_page(&mut p);
            sync_titled(&mut d, &mut p, "AGENT", NO_EDGE);
            show(&mut d, &mut p, Rect::new(0, 0, W, H));
        }
        p.now += 16_700_000;
        sync_titled(&mut d, &mut p, if k >= 4 { "AGENT" } else { "Home" }, NO_EDGE);
        for (x, y) in [(20u32, 1200u32), (360, 800), (600, 300)] {
            let c = p.pixel(x, y);
            if c != HOME {
                covered += 1;
                assert!(luma(c) <= luma(AGENT_PAGE) + 2, "pass {k}: {c:08x} at {x},{y}, lighter than the page and the liquid");
            }
        }
    }
    assert!(covered > 60, "poured: {covered}");
    assert_eq!(p.pixel(20, 1200), AGENT_PAGE, "the page in the end");
}

#[test]
fn round4_the_pages_ground_is_never_read_from_the_app_under_a_lip() {
    // held from the bottom edge, the runtime puts Home's frame in the surface while the agent's
    // title still stands: read then, Home's ground became the agent's, and the next pour came out
    // in Home's colour (a light flood over a dark page, the flash this round takes away)
    if !cfg!(band_over_app) {
        return;
    }
    let (mut d, mut p) = agent_in_front(NO_EDGE);
    lip(&mut d, &mut p, LIP_HOLD, 0.0, false);
    lip(&mut d, &mut p, LIP_HOLD, -0.3, false);
    p.surface.fill(HOME);
    show(&mut d, &mut p, Rect::new(0, 0, W, H));
    assert_eq!(p.pixel(600, 1200), AGENT_PAGE, "inside the outline at 0.7, the page's ground");
    // let go, thrown up: it closes, and Home comes to the front
    assert_eq!(lip(&mut d, &mut p, LIP_CLOSE, -3.0, true).op, OK);
    for _ in 0..6 {
        p.now += 16_700_000;
        sync_titled(&mut d, &mut p, "AGENT", NO_EDGE);
    }
    for _ in 0..40 {
        p.now += 16_700_000;
        sync_titled(&mut d, &mut p, "Home", NO_EDGE);
    }
    assert_eq!(p.pixel(712, 595), 0xff00_0000, "the liquid at rest");
    // opened again: it pours out in the page's own ground, not Home's
    pull_open(&mut d, &mut p, NO_EDGE);
    for _ in 0..16 {
        p.now += 16_700_000;
        sync_island(&mut d, &mut p, NO_EDGE);
    }
    assert_eq!(p.pixel(20, 1200), AGENT_PAGE, "poured in the agent's ground");
}

#[test]
fn round4_with_the_beam_every_print_reaches_the_panel_in_one_frame() {
    // agent-9: nothing was timed to the panel: prints at about 66.7 Hz, every touch report
    // printing while held, a print straddling the beam (a seam between two states). With the scan
    // line (Board::scan_line) a print waits until the beam is clear of its rows: each one reaches
    // the panel whole, in one frame; and at most one a frame however fast the finger reports
    if !cfg!(band_over_app) {
        return;
    }
    let (frames, seams, per_frame) = beam_run(LINES, 3.0, false);
    assert!(frames > 60, "{frames} frames");
    assert!(seams.is_empty(), "prints that reached the panel over two frames (frame, row, call): {:?}", &seams[..seams.len().min(8)]);
    assert!(per_frame.iter().all(|&n| n <= 2), "prints a frame: {per_frame:?}");
}

/// The liquid at rest, held and drawn in at 250 reports a second, let go to pour and (`fade`) the
/// agent's page faded in over it, on a panel of `lines` lines a frame whose writes cost `px_ns` a
/// pixel, Display's passes as its timer brings them: the frames scanned, the seams (a print
/// whose rows reached the panel over two frames: frame, row, call) and the prints each frame.
fn beam_run(lines: u32, px_ns: f64, fade: bool) -> (usize, Vec<(usize, usize, u32)>, Vec<usize>) {
    let (mut d, mut p) = home_with_liquid(EDGE, true);
    p.with_panel(px_ns, HOME);
    p.panel.as_mut().unwrap().lines = lines;
    for _ in 0..20 {
        p.now += 16_700_000;
        sync_island(&mut d, &mut p, EDGE);
    }
    finger(&mut d, &mut p, 712, 595, true);
    for k in 1..60 {
        p.now += 4_000_000;
        finger(&mut d, &mut p, 712 - k * 5, 595, true);
    }
    finger(&mut d, &mut p, 412, 595, false);
    for k in 0..240 {
        if fade && k == 40 {
            // the runtime brings the agent's page: told in front, its frame handed over
            p.now += 2_000_000;
            sync_island(&mut d, &mut p, EDGE);
            agent_page(&mut p);
            sync_titled(&mut d, &mut p, "AGENT", EDGE);
            show(&mut d, &mut p, Rect::new(0, 0, W, H));
        }
        // Display's own passes, as its timer would bring them
        let ms = d.next_tick_ms(p.now, true).unwrap_or(16).max(1);
        p.now += ms as u64 * 1_000_000;
        p.gen += 1;
        d.tick(&mut p);
        p.at_call();
    }
    let frames = &p.panel.as_ref().unwrap().frames;
    // the frame each row's print first reached the panel in: two neighbouring rows of one print
    // reaching it in different frames is a seam (the print straddled the beam). (The band's rows
    // and the liquid's, far apart, may go each when the beam is clear of them.)
    let mut first = vec![(0u32, 0usize); H as usize];
    let mut seams = Vec::new();
    let mut per_frame = vec![0usize; frames.len()];
    for k in 1..frames.len() {
        let mut gens = std::collections::BTreeSet::new();
        for y in 0..H as usize {
            if frames[k][y] != frames[k - 1][y] {
                first[y] = (frames[k][y], k);
                gens.insert(frames[k][y]);
            }
        }
        per_frame[k] = gens.len();
        for y in 1..H as usize {
            let (a, b) = (first[y - 1], first[y]);
            if a.0 == b.0 && a.0 != 0 && a.1 != b.1 && (a.1 == k || b.1 == k) && frames[k][y] == frames[k][y - 1] {
                seams.push((k, y, a.0));
            }
        }
    }
    (frames.len(), seams, per_frame)
}

#[test]
fn round4_on_the_phones_panel_no_print_straddles_the_beam() {
    // the Moto G Play's panel scans about 2900 lines a frame, 1300 of them blanking (process.rs
    // `beam_line`), and the beam goes round from the blanking to row 0: a print begun near the
    // blanking's end, or with the beam on its rows, was caught up by it (a seam between two
    // states, worst with a writer quicker or slower than Display thought). Each print now starts
    // only when the beam reaches its first row next far enough behind it, at the pace its rows
    // take at the most, or has left its last
    if !cfg!(band_over_app) {
        return;
    }
    for lines in [LINES, 2900] {
        for px in [1.0f64, 3.0, 8.0, 16.0] {
            let (frames, seams, per_frame) = beam_run(lines, px, false);
            assert!(frames > 60, "{frames} frames");
            assert!(seams.is_empty(), "{lines} lines, {px} ns a pixel: prints over two frames (frame, row, call): {:?}", &seams[..seams.len().min(8)]);
            assert!(per_frame.iter().all(|&n| n <= 2), "prints a frame: {per_frame:?}");
        }
        // the agent's page faded in over the pour (whole-screen prints of 3.5 to 9 ms): the one
        // print that may straddle the beam is the page given back whole as the fade ends, under a
        // liquid by then at under 1 % (a print that cannot wait: the composition left it)
        for px in [1.0f64, 3.0, 8.0] {
            let (_, seams, _) = beam_run(lines, px, true);
            assert!(seams.len() <= 1, "{lines} lines, {px} ns a pixel, the fade: {:?}", &seams[..seams.len().min(8)]);
        }
    }
}

#[test]
fn round4_a_lift_that_says_where_it_let_go_moves_there_first() {
    // agent-11 (skeptic): a cable swipe of 494 pt read as its first step and 0 p/s: the lift's own
    // place was dropped (panel() judged it where the finger was last sampled)
    let (mut d, mut p) = phone(None);
    p.now += 900_000_000;
    assert_eq!(finger(&mut d, &mut p, 360, 1590, true), vec![(360, 1590, true)]);
    p.now += 60_000_000;
    assert_eq!(finger(&mut d, &mut p, 360, 1540, true), vec![(360, 1540, true)]);
    // the controller's lift says where: a move there, then the lift there
    p.lift_at = Some((360, 600));
    p.now += 300_000_000;
    let got = finger(&mut d, &mut p, 0, 0, false);
    assert_eq!(got, vec![(360, 600, true), (360, 600, false)]);
    // a lift that says nothing (0, 0) is judged where the finger was
    p.lift_at = None;
    p.now += 100_000_000;
    finger(&mut d, &mut p, 200, 1500, true);
    assert_eq!(finger(&mut d, &mut p, 0, 0, false), vec![(200, 1500, false)]);
}

/// The band over a ground, its status word: the minute, Wi-Fi, a battery at `pct`.
fn band_over(ground: u32, minute: u32, pct: u32) -> (Display, Phone) {
    let (mut d, mut p) = phone(None);
    p.surface.fill(ground);
    show(&mut d, &mut p, Rect::new(0, 0, W, H));
    let status = 1u32 << 31 | minute | 1 << 16 | 1 << 17 | pct << 18;
    let mut m = Message::new(EXECUTE, SCREEN_SYNC, SYNC_FOCUSED | SYNC_APP);
    m.put_text(b"Home");
    m.data[24..28].copy_from_slice(&status.to_le_bytes());
    p.now += 16_700_000;
    call(&mut d, &mut p, m);
    (d, p)
}

/// The box of pixels (x0, y0, x1, y1, exclusive) in x0..x1 of rows 0..72 that are not `ground`
/// (by more than a faint edge's 24 of 255, as the reference was measured).
fn ink_box(p: &Phone, x0: u32, x1: u32, ground: u32) -> (u32, u32, u32, u32) {
    let mut b = (W, H, 0, 0);
    for y in 0..72 {
        for x in x0..x1 {
            if !near(p.pixel(x, y), ground, 24) {
                b = (b.0.min(x), b.1.min(y), b.2.max(x + 1), b.3.max(y + 1));
            }
        }
    }
    b
}

fn near(a: u32, b: u32, d: u32) -> bool {
    (0..3).all(|k| (((a >> (8 * k)) & 255) as i32 - ((b >> (8 * k)) & 255) as i32).unsigned_abs() <= d)
}

#[test]
fn round4_the_band_prints_the_time_wifi_and_battery_as_the_reference() {
    // look-1 and look-5 (handoff/screens/home-search.png, measured there): the time '8:14' in
    // tabular figures at 12 px, ink 49..98 x 23..40; Wi-Fi's three arcs 574..604 x 23..44 (since
    // Faceplate 7be4554: owner-band-nosim, 575..603 with its outer arc a ghost); the battery a
    // pill 612..668 x 20..44 (28 wide since Faceplate e5e53c9: the figure and 4 each side, never
    // under 28; corner 6) in the ink at 46 %, filled in the
    // whole ink as far as the charge, a nub 4 x 8 at 670, and '91' in the ground in its middle
    if !cfg!(band_over_app) {
        return;
    }
    let ground = 0xffe0_dfd8;
    let ink = 0xff1f_1d1c;
    let (_d, p) = band_over(ground, 8 * 60 + 14, 91);
    // (Inter since the Studio port, 552178de: 49..101; Space Grotesk's was 49..99)
    assert_eq!(ink_box(&p, 0, 200, ground), (49, 23, 101, 41), "the time");
    assert_eq!(ink_box(&p, 550, 606, ground), (566, 23, 596, 44), "Wi-Fi");
    assert_eq!(ink_box(&p, 606, W, ground), (612, 20, 674, 44), "the battery and its nub");
    assert!(near(p.pixel(624, 32), ink, 2), "filled: {:08x}", p.pixel(624, 32));
    let soft = 0xff00_0000 | (0..3).fold(0, |a, k| {
        let (g, i) = (((ground >> (8 * k)) & 255) as f32, ((ink >> (8 * k)) & 255) as f32);
        a | (((g + (i - g) * 0.46) as u32) << (8 * k))
    });
    assert!(near(p.pixel(672, 32), soft, 3), "the nub at 46 %: {:08x} {soft:08x}", p.pixel(672, 32));
    // the number in the ground over the fill, about 627..653 (owner-band-cell 626.6..653.4)
    let number = ink_box_of(&p, |c| near(c, ground, 60));
    assert!(number.0 >= 625 && number.2 <= 656 && number.1 >= 22 && number.3 <= 42, "the number: {number:?}");
    // half full: the right half the body's 46 % only
    let (_d, p) = band_over(ground, 8 * 60 + 14, 50);
    assert!(near(p.pixel(662, 32), soft, 3), "past the charge, the body only: {:08x} {soft:08x}", p.pixel(662, 32));
    assert!(near(p.pixel(622, 32), ink, 2));
    // over a dark ground the print is light, and the number dark
    let (_d, p) = band_over(0xff14_121a, 17 * 60 + 19, 91);
    assert!(near(p.pixel(624, 32), ui::LIGHT_INK, 2), "{:08x}", p.pixel(624, 32));
    assert_eq!(ink_box(&p, 606, W, 0xff14_121a).0, 612);
}

/// The box of pixels inside the battery's body (clear of its round corners) that `f` picks.
fn ink_box_of(p: &Phone, f: impl Fn(u32) -> bool) -> (u32, u32, u32, u32) {
    let mut b = (W, H, 0, 0);
    for y in 22..42 {
        for x in 615..665 {
            if f(p.pixel(x, y)) {
                b = (b.0.min(x), b.1.min(y), b.2.max(x + 1), b.3.max(y + 1));
            }
        }
    }
    b
}

#[test]
fn round4_the_time_in_tabular_figures() {
    // look-5: tabular figures, the same advance for every figure (the '1' with its foot, not the
    // narrow proportional one at the left of a 16 px slot)
    if !cfg!(band_over_app) {
        return;
    }
    let ground = 0xffe0_dfd8;
    let (_d, a) = band_over(ground, 11 * 60 + 11, 91);
    let (_d, b) = band_over(ground, 18 * 60 + 18, 91);
    // '11:11' and '18:18' take the same width
    assert_eq!(ink_box(&a, 0, 200, ground).2.abs_diff(ink_box(&b, 0, 200, ground).2) <= 2, true, "{:?} {:?}", ink_box(&a, 0, 200, ground), ink_box(&b, 0, 200, ground));
    // the '1' has its foot: ink across most of its cell on its last rows
    let foot = (48..62).filter(|&x| a.pixel(x, 39) != ground).count();
    assert!(foot >= 8, "the foot of the '1': {foot} px");
}

#[test]
fn round4_both_ways_print_the_same() {
    // a board that lets Display read the surface composes each row in Display's own memory; one
    // that does not copies it into scanout and paints there: the same pixels either way
    if !cfg!(band_over_app) {
        return;
    }
    let run = |cached: bool| {
        let mut shots = Vec::new();
        let (mut d, mut p) = home_with_liquid(EDGE, cached);
        shots.push(p.screen[..PIXELS].to_vec());
        pull_open(&mut d, &mut p, EDGE);
        for k in 0..30 {
            p.now += 16_700_000;
            sync_island(&mut d, &mut p, EDGE);
            if k % 6 == 0 {
                shots.push(p.screen[..PIXELS].to_vec());
            }
        }
        let (mut d, mut p) = agent_in_front(EDGE);
        p.cached = cached;
        for x in [0.0f32, -0.03, -0.3] {
            lip(&mut d, &mut p, LIP_HOLD, x, false);
            shots.push(p.screen[..PIXELS].to_vec());
        }
        p.surface.fill(HOME);
        show(&mut d, &mut p, Rect::new(0, 0, W, H));
        shots.push(p.screen[..PIXELS].to_vec());
        shots
    };
    let (a, b) = (run(true), run(false));
    for (k, (a, b)) in a.iter().zip(b.iter()).enumerate() {
        let off: Vec<usize> = (0..a.len()).filter(|&i| !near(a[i], b[i], 2)).collect();
        if let (Some(&f), Some(&l)) = (off.first(), off.last()) {
            eprintln!("shot {k}: {} differ, first {},{} {:08x}/{:08x} last {},{} {:08x}/{:08x}", off.len(), f % 720, f / 720, a[f], b[f], l % 720, l / 720, a[l], b[l]);
        }
        assert!(off.len() < 200, "shot {k}: {} pixels differ between the two ways", off.len());
    }
}

#[test]
#[ignore]
fn round4_timings_on_this_mac() {
    // what the overlay prints cost on this Mac (the phone is about 6-9 times slower): run with
    // `--ignored round4_timings --nocapture`
    use std::time::Instant;
    let time = |name: &str, n: u32, mut f: Box<dyn FnMut()>| {
        let t = Instant::now();
        for _ in 0..n {
            f();
        }
        eprintln!("{name}: {:.1} us a call", t.elapsed().as_secs_f64() * 1e6 / n as f64);
    };
    // the liquid at rest and the edge (both every frame)
    let (mut d, mut p) = home_with_liquid(EDGE, true);
    time("rest + edge, a frame", 200, Box::new(move || {
        p.now += 16_700_000;
        sync_island(&mut d, &mut p, EDGE);
    }));
    let (mut d, mut p) = home_with_liquid(NO_EDGE, true);
    time("rest, no edge, a frame", 200, Box::new(move || {
        p.now += 16_700_000;
        sync_island(&mut d, &mut p, NO_EDGE);
    }));
    let (mut d, mut p) = phone(None);
    time("a SYNC with nothing over the app", 200, Box::new(move || {
        p.now += 16_700_000;
        sync(&mut d, &mut p, SYNC_FOCUSED | SYNC_APP, "Home");
    }));
    // the band alone, after a frame of Home's that reached it
    let (mut d, mut p) = home_with_liquid(NO_EDGE, true);
    time("Home's full frame + the band and the liquid it left", 100, Box::new(move || {
        p.now += 16_700_000;
        show(&mut d, &mut p, Rect::new(0, 0, W, H));
    }));
    // the outline held at 0.7 (whole, one colour) and at 0.95 (the page seen through it)
    for x in [-0.3f32, -0.05] {
        let (mut d, mut p) = agent_in_front(EDGE);
        lip(&mut d, &mut p, LIP_HOLD, 0.0, false);
        let mut k = 0;
        time(&format!("the outline at {:.2}, moved", 1.0 + x), 100, Box::new(move || {
            k += 1;
            lip(&mut d, &mut p, LIP_HOLD, x + if k % 2 == 0 { 0.004 } else { 0.0 }, false);
        }));
    }
    // a pour, frame by frame
    let (mut d, mut p) = home_with_liquid(EDGE, true);
    pull_open(&mut d, &mut p, EDGE);
    let t = Instant::now();
    let mut most = 0.0f64;
    for _ in 0..30 {
        p.now += 16_700_000;
        let f = Instant::now();
        sync_island(&mut d, &mut p, EDGE);
        most = most.max(f.elapsed().as_secs_f64() * 1e6);
    }
    eprintln!("the pour: {:.1} us a frame, the most {most:.1}", t.elapsed().as_secs_f64() * 1e6 / 30.0);
    // the same with the beam read and every print's rows costed against it (beam_ready), Display's
    // own timer bringing its passes
    let (mut d, mut p) = home_with_liquid(EDGE, true);
    p.with_panel(0.0, HOME);
    p.panel.as_mut().unwrap().lines = 2900;
    pull_open(&mut d, &mut p, EDGE);
    let t = Instant::now();
    let mut most = 0.0f64;
    let start = p.now;
    let mut passes = 0;
    while p.now < start + 500_000_000 {
        let ms = d.next_tick_ms(p.now, true).unwrap_or(16).max(1);
        p.now += ms as u64 * 1_000_000;
        let f = Instant::now();
        d.tick(&mut p);
        most = most.max(f.elapsed().as_secs_f64() * 1e6);
        passes += 1;
    }
    eprintln!("the pour with the beam: {passes} passes in 0.5 s, {:.1} us a pass, the most {most:.1}", t.elapsed().as_secs_f64() * 1e6 / passes as f64);
}

#[test]
fn display_enforces_screen_share_consent_indicator_and_revocation() {
    fn sync_pid(d: &mut Display, p: &mut Phone, flags: u32, title: &str, pid: u32) -> Message {
        let mut m = Message::new(EXECUTE, SCREEN_SYNC, flags);
        m.put_text(title.as_bytes());
        m.tail[..4].copy_from_slice(&pid.to_le_bytes());
        d.call(p, OPEN, m)
    }

    let (mut d, mut p) = phone(None);
    sync_pid(&mut d, &mut p, SYNC_FOCUSED | SYNC_APP, "MYAPP", 42);

    // Without a real user ALLOW tap, Display refuses SHARE_CONSUME.
    assert_eq!(d.call(&mut p, OPEN, Message::new(EXECUTE, SCREEN_SHARE, SHARE_CONSUME).with_arg(42)).op, DENIED);
    // Asking for a non-foreground pid is also refused by Display.
    let mut bad = Message::new(EXECUTE, SCREEN_PROMPT, trusted::CAP_SCREEN_APP).with_arg(99);
    bad.put_text(b"OTHER");
    assert_eq!(d.call(&mut p, OPEN, bad).op, DENIED);

    // Ask for the foreground app (pid 42) and approve on Display's trusted prompt.
    let mut ask = Message::new(EXECUTE, SCREEN_PROMPT, trusted::CAP_SCREEN_APP).with_arg(42);
    ask.put_text(b"MYAPP");
    assert_eq!(d.call(&mut p, OPEN, ask).op, OK);
    let [x, y, w, h] = trusted::prompt_rect(trusted::ALLOW);
    p.now += 2_000_000_000;
    tap(&mut d, &mut p, (x + w / 2) as i32, (y + h / 2) as i32);
    let r = sync_pid(&mut d, &mut p, SYNC_FOCUSED | SYNC_APP, "MYAPP", 42);
    assert_ne!(r.value & ST_SCREEN_SHARE, 0);
    assert_ne!(r.arg & EV_ALLOW, 0);

    // Trusted SCR indicator is drawn by Display in the top band.
    let has_scr = (ui::SCREEN_SHARE_X0..ui::SCREEN_SHARE_X1).any(|bx| (20..44).any(|by| p.pixel(bx, by) == ui::SCREEN_SHARE_PILL));
    assert!(has_scr, "Display must draw the SCR pill while screen share is active");

    // Authorized pid succeeds; a different foreground pid is refused by Display.
    assert_eq!(d.call(&mut p, OPEN, Message::new(EXECUTE, SCREEN_SHARE, SHARE_CONSUME).with_arg(42)).op, OK);
    assert_eq!(d.call(&mut p, OPEN, Message::new(EXECUTE, SCREEN_SHARE, SHARE_CONSUME).with_arg(77)).op, DENIED);
    sync_pid(&mut d, &mut p, SYNC_FOCUSED | SYNC_APP, "OTHER", 77);
    assert_eq!(d.call(&mut p, OPEN, Message::new(EXECUTE, SCREEN_SHARE, SHARE_CONSUME).with_arg(42)).op, DENIED);
    assert_eq!(d.call(&mut p, OPEN, Message::new(EXECUTE, SCREEN_SHARE, SHARE_CONSUME).with_arg(77)).op, DENIED);

    // Tapping the SCR pill in Display's trusted band revokes immediately.
    sync_pid(&mut d, &mut p, SYNC_FOCUSED | SYNC_APP, "MYAPP", 42);
    let tap_x = ((ui::SCREEN_SHARE_X0 + ui::SCREEN_SHARE_X1) / 2) as i32;
    p.now += 500_000_000;
    tap(&mut d, &mut p, tap_x, (BAND_H / 2) as i32);
    let r = sync_pid(&mut d, &mut p, SYNC_FOCUSED | SYNC_APP, "MYAPP", 42);
    assert_eq!(r.value & ST_SCREEN_SHARE, 0);
    assert_ne!(r.arg & EV_SCREEN_REVOKED, 0);
    assert_eq!(d.call(&mut p, OPEN, Message::new(EXECUTE, SCREEN_SHARE, SHARE_CONSUME).with_arg(42)).op, DENIED);

    // One-shot mode allows exactly one consume and then clears itself in Display.
    let mut once = Message::new(EXECUTE, SCREEN_PROMPT, trusted::CAP_SCREEN_ONCE).with_arg(42);
    once.put_text(b"MYAPP");
    assert_eq!(d.call(&mut p, OPEN, once).op, OK);
    p.now += 2_000_000_000;
    tap(&mut d, &mut p, (x + w / 2) as i32, (y + h / 2) as i32);
    let r = sync_pid(&mut d, &mut p, SYNC_FOCUSED | SYNC_APP, "MYAPP", 42);
    assert_ne!(r.value & ST_SCREEN_SHARE, 0);
    assert_eq!(d.call(&mut p, OPEN, Message::new(EXECUTE, SCREEN_SHARE, SHARE_CONSUME).with_arg(42)).op, OK);
    let r = sync_pid(&mut d, &mut p, SYNC_FOCUSED | SYNC_APP, "MYAPP", 42);
    assert_eq!(r.value & ST_SCREEN_SHARE, 0);
    assert_eq!(d.call(&mut p, OPEN, Message::new(EXECUTE, SCREEN_SHARE, SHARE_CONSUME).with_arg(42)).op, DENIED);
}

#[test]
fn round4_the_band_draws_cellular_signal_bars_with_and_without_wifi() {
    if !cfg!(band_over_app) {
        return;
    }
    let ground = 0xffe0_dfd8;
    let ink = 0xff1f_1d1c;
    let paint_status = |extra: u32| -> Phone {
        let (mut d, mut p) = phone(None);
        p.surface.fill(ground);
        show(&mut d, &mut p, Rect::new(0, 0, W, H));
        let status = (1u32 << 31) | (8 * 60 + 14) | (1 << 17) | (91 << 18) | extra;
        let mut m = Message::new(EXECUTE, SCREEN_SYNC, SYNC_FOCUSED | SYNC_APP);
        m.put_text(b"Home");
        m.data[24..28].copy_from_slice(&status.to_le_bytes());
        p.now += 16_700_000;
        call(&mut d, &mut p, m);
        p
    };

    // Bit 25..27 == 0 and no Wi-Fi leaves 520..610 empty (the battery, 28 wide since Faceplate
    // e5e53c9, begins at 612).
    let empty = paint_status(0);
    assert_eq!(ink_box(&empty, 520, 610, ground), (W, H, 0, 0));

    // Cellular only: four bars where Wi-Fi would stand, ending 8 left of the battery (563..596),
    // leaving x < 557 untouched (Faceplate bars.js `.cell`).
    let cell_0 = paint_status(1 << 25);
    let cell_4 = paint_status(5 << 25);
    assert_eq!(ink_box(&cell_4, 512, 557, ground), (W, H, 0, 0));
    let box_only = ink_box(&cell_4, 557, 606, ground);
    assert!(box_only.0 >= 562 && box_only.2 <= 598 && box_only.1 >= 20 && box_only.3 <= 46,
        "cellular icon box: {box_only:?}");
    let count_ink = |p: &Phone, x0: u32, x1: u32| -> usize {
        (20..46)
            .flat_map(|y| (x0..x1).filter(move |&x| near(p.pixel(x, y), ink, 8)))
            .count()
    };
    assert!(count_ink(&cell_4, 562, 598) > count_ink(&cell_0, 562, 598),
        "4 active bars should paint more full-ink pixels than 0 bars");

    // Wi-Fi + Cellular: Wi-Fi stays in 566..596 and cellular shifts left into 512..560.
    let both = paint_status((1 << 16) | (5 << 25));
    assert_eq!(ink_box(&both, 562, 606, ground), (566, 23, 596, 44));
    let left = ink_box(&both, 512, 560, ground);
    assert!(left.0 < left.2 && left.2 <= 560 && left.1 >= 20 && left.3 <= 46,
        "cellular icon left of Wi-Fi: {left:?}");
}

#[test]
fn film_of_the_liquid_edge() {
    // The liquid as the compositor draws it, at moments of the scoop, the voice and the drain,
    // written as PPM pictures to LIQUID_DIR (compare with the design's frames: os/edge.js, scoop)
    let dir = std::env::var("LIQUID_DIR").ok();
    use ui::{droplet, edge};
    let mut d = droplet::Droplet::new();
    let mut e = edge::Edge::new();
    d.show();
    let (mut t, dt) = (0.0f32, 1.0 / 60.0);
    let shots = [(0.15, "a"), (0.35, "b"), (0.6, "c"), (0.9, "d"), (1.25, "e"), (1.9, "f"), (2.6, "g"), (4.0, "h"), (5.0, "i"), (5.3, "j"), (5.7, "k"), (6.2, "l"), (6.6, "m")];
    let mut k = 0;
    while k < shots.len() {
        if t >= 0.0 && !e.visible() && t < 4.5 {
            e.start();
        }
        e.phase = edge::LISTENING;
        // a voice from 3 s to 4.5 s: syllables
        let v = if (3.0..4.5).contains(&t) { (0.5 + 0.5 * (t * 9.0).sin()).powi(2) } else { 0.0 };
        e.push(v);
        if t >= 4.5 {
            e.stop();
        }
        if !e.visible() && t > 4.5 {
            d.hide();
        }
        d.calm = e.visible();
        d.step(dt);
        e.step(dt, &d.outline(), false);
        t += dt;
        // between the corners' rows the paint's one height a side is the same as `cover`
        if let Some((l, r)) = e.sides(800) {
            for x in (0..40).chain(W - 40..W) {
                let k = if x < W / 2 { l - x as f32 } else { r - (W - 1 - x) as f32 }.clamp(0.0, 1.0);
                assert!((k - e.cover(x, 800)).abs() < 0.02, "{x}: {k} {}", e.cover(x, 800));
            }
        }
        if t >= shots[k].0 && dir.is_none() {
            k += 1;
        } else if t >= shots[k].0 {
            let dir = dir.as_deref().unwrap();
            let mut out = format!("P6\n{W} {H}\n255\n").into_bytes();
            let mut dots = vec![false; (W * H) as usize];
            d.dots(|cx, cy, r| {
                for y in (cy - r - 1.0) as u32..(cy + r + 2.0) as u32 {
                    for x in (cx - r - 1.0) as u32..(cx + r + 2.0) as u32 {
                        if ((x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - cy).powi(2)).sqrt() <= r {
                            dots[(y * W + x) as usize] = true;
                        }
                    }
                }
            });
            for y in 0..H {
                for x in 0..W {
                    let c = e.cover(x, y).max(d.cover(x, y));
                    let g = (0xf3 as f32 * (1.0 - c)) as u8;
                    out.extend(if dots[(y * W + x) as usize] { [0xff, 0x5a, 0x14] } else { [g, g, g] });
                }
            }
            std::fs::write(format!("{dir}/liquid-{}.ppm", shots[k].1), out).unwrap();
            k += 1;
        }
    }
}

/// (9 Dec, the owner: "we have a slider but you can't control the display brightness on the phone
/// yet") Settings' slider reaches the board: the trusted UI's `brightness N` is SCREEN_BRIGHTNESS,
/// which Display hands to the board's `set_brightness` and keeps; asked with u32::MAX it says what
/// it keeps and asks the board nothing; a value past 100 changes nothing. (Whether the board's
/// call lights the panel is the board's: services/display/process.rs.)
#[test]
fn the_brightness_asked_for_reaches_the_board() {
    let (mut d, mut p) = phone(None);
    let r = d.call(&mut p, OPEN, Message::new(EXECUTE, SCREEN_BRIGHTNESS, 40));
    assert_eq!((r.op, r.arg), (Message::result(0).op, 40));
    assert_eq!(p.lit.last(), Some(&40));
    let asked = p.lit.len();
    assert_eq!(d.call(&mut p, OPEN, Message::new(EXECUTE, SCREEN_BRIGHTNESS, u32::MAX)).arg, 40);
    assert_eq!(d.call(&mut p, OPEN, Message::new(EXECUTE, SCREEN_BRIGHTNESS, 150)).arg, 40);
    assert_eq!(p.lit.len(), asked, "a question or a value past 100 asks the board nothing");
}

/// (9 Dec, the owner: "when the allowance comes down I still get this weird grey screen that
/// doesn't appear smoothly but appears all janky, wiping or glitching on ... with a nice ease
/// out") Studio's question over the app comes in on ONE movement (Faceplate interactions.systemAsk):
/// every panel frame the whole screen is composed again from the app's own surface, the scrim a
/// little deeper and the card a little higher, never laid over what scanout already shows; the
/// card rises from wholly under the foot to its place and the scrim deepens to 18 % on the same
/// critically damped glide, both without a step back, and the last frame is the question at rest.
#[cfg(band_over_app)]
#[test]
fn in_studio_the_question_comes_in_on_one_movement() {
    for layer in [false, true] {
        let (mut d, mut p) = phone_with(None, layer);
        p.surface.fill(0xfff3_f2ed);
        show(&mut d, &mut p, Rect::new(0, 0, W, H));
        let mut m = Message::new(EXECUTE, SCREEN_SYNC, SYNC_FOCUSED | SYNC_APP);
        m.put_text(b"Compass");
        m.tail[7] = 2;
        call(&mut d, &mut p, m);
        let mut m = Message::new(EXECUTE, SCREEN_PROMPT, trusted::CAP_LOCATION).with_arg(321);
        m.put_text(b"Compass");
        assert_eq!(call(&mut d, &mut p, m).op, OK);
        // the card's top (the first row of white at x = 360 under the band) and the scrim's tone
        // (the app's ivory, darkened) at a place the card never covers
        let top = |p: &Phone| (72..H).find(|&y| p.pixel(360, y) == 0xffff_ffff).unwrap_or(H);
        let ground = |p: &Phone| p.pixel(360, 300) & 0xff;
        let (mut tops, mut grounds) = (vec![top(&p)], vec![ground(&p)]);
        for _ in 0..40 {
            p.now += 16_700_000;
            d.tick(&mut p);
            tops.push(top(&p));
            grounds.push(ground(&p));
            // the app's surface is never laid over twice: the scrim is never deeper than 18 %
            assert!(ground(&p) >= (0xed * 210) / 256, "the scrim too deep: {:x}", p.pixel(360, 300));
        }
        assert!(tops[0] > 1400, "it starts under the foot, not at its place: {tops:?}");
        assert!(grounds[0] > 0xe0, "the scrim starts light: {grounds:?}");
        assert!(tops.windows(2).all(|w| w[1] <= w[0]), "the card only rises: {tops:?}");
        assert!(grounds.windows(2).all(|w| w[1] <= w[0]), "the scrim only deepens: {grounds:?}");
        // a glide, not a jump: several frames on the way, none of them more than a fifth of it
        let way = tops[0] - tops[40];
        assert!(tops.windows(2).filter(|w| w[0] != w[1]).count() >= 8, "{tops:?}");
        assert!(tops.windows(2).all(|w| w[0] - w[1] <= way / 4), "a step too large: {tops:?}");
        // at rest: as the question stands drawn at once (the card at its place, the scrim 18 %)
        let rest = tops[40];
        assert!(tops[32..].iter().all(|&t| t == rest), "at rest by 0.53 s: {tops:?}");
        assert_eq!(ground(&p), (0xed * (256 - 46)) >> 8, "black at 18 % over the app");
        assert!((892..1020).any(|y| (296..424).any(|x| p.pixel(x, y) == 0xff3a_3a3a)) || rest < 1100, "its picture or its place");
        // standing still, Display is not called back once a frame for it
        assert!(d.next_tick_ms(p.now, true).is_none_or(|ms| ms > 100), "{:?}", d.next_tick_ms(p.now, true));
        // and the keys are where a tap finds them
        let [x, y, w, h] = trusted::studio_rect(trusted::ALLOW);
        assert_eq!(p.pixel(x + w / 2, y + 6), 0xff00_0000, "Allow, black, at its place");
        let _ = h;
    }
}

/// (9 Dec, the owner: "the agent, when it goes down from inactive to active ... at the end it just
/// goes back into the edge of the phone, not smoothly. And the dots are orange, not white") With the
/// liquid edge as its form the droplet comes out on the calm spring (os/agent.js `show`, interactions
/// `droplet.calm`, critically damped): never past its place and back into the edge, at the top over
/// the camera or beside the power key; and in Studio its dots are white.
#[test]
fn with_the_liquid_edge_the_droplet_comes_out_without_going_back_and_its_dots_are_white_in_studio() {
    use ui::droplet;
    for (top, mid, out) in [(true, 180.0, 39.0), (false, 297.5, 15.0)] {
        let mut d = droplet::Droplet::new();
        d.set_top(top);
        d.calm = true;
        d.show();
        let mut was = 0.0f32;
        let mut most = 0.0f32;
        for f in 0..90 {
            d.step(1.0 / 60.0);
            let now = d.reach_at(mid);
            // (out, and the breath: 1.6 at most, still rising over the first 0.7 s)
            if f < 40 {
                assert!(now >= was - 0.01, "top {top}: back into the edge at frame {f}: {was} then {now}");
            }
            most = most.max(now);
            was = now;
        }
        assert!(most <= out + 1.6 + 0.05, "top {top}: past its place ({most} over {out} and its breath)");
        assert!(was > out - 2.0, "top {top}: out ({was})");
        // without the edge (calm off) it keeps its own spring, as before
        let mut d = droplet::Droplet::new();
        d.set_top(top);
        d.show();
        let most = (0..40).map(|_| { d.step(1.0 / 60.0); d.reach_at(mid) }).fold(0.0, f32::max);
        assert!(most > out + 1.6, "top {top}: the shape spring still wobbles out ({most})");
    }
    if !cfg!(band_over_app) {
        return;
    }
    // the phone: the agent there with the edge, in Studio (tail[7] bit 1): white dots on the black
    for (studio, ink) in [(true, 0xffff_ffffu32), (false, ui::DOTS_ACCENT)] {
        let (mut d, mut p) = phone(None);
        p.surface.fill(HOME);
        show(&mut d, &mut p, Rect::new(0, 0, W, H));
        for _ in 0..40 {
            p.now += 16_700_000;
            let mut m = Message::new(EXECUTE, SCREEN_SYNC, SYNC_FOCUSED | SYNC_APP);
            m.put_text(b"Notes");
            m.tail[4] = VOICE_ACTIVE;
            m.tail[7] = if studio { 2 } else { 0 };
            m.data[28..32].copy_from_slice(&EDGE);
            call(&mut d, &mut p, m);
        }
        // (beside the power key: 297.5 along, its dots half way out)
        let seen = (540..660).flat_map(|y| (640..W).map(move |x| (x, y))).filter(|&(x, y)| p.pixel(x, y) == ink).count();
        assert!(seen > 6, "studio {studio}: its dots in {ink:x}: {seen}");
    }
}

#[test]
fn screen_touch_packs_and_unwraps_hardware_timestamps_across_wraps() {
    use crate::protocol::{pack_touch_times, unpack_touch_times, TOUCH_HAS_TIME, TOUCH_REPORTS};

    // 1. Zero hw timestamps keep legacy `arg == n` wire layout for mock callers.
    let (mut key, mut arg, mut tail) = (99u32, 99u32, [9u8; 4]);
    pack_touch_times(2, &[0, 0], &mut key, &mut arg, &mut tail);
    assert_eq!((key, arg, tail), (0, 2, [0; 4]));
    let mut unpacked = [0u64; TOUCH_REPORTS];
    assert!(!unpack_touch_times(2, key, arg, &tail, 1_000_000, &mut unpacked));

    // 2. 6-report 120 Hz batch (8333 us intervals) round-trips within <= 64 us.
    let base = 12_345_678u64;
    let src = [base, base + 8_333, base + 16_666, base + 25_000, base + 33_333, base + 41_667];
    pack_touch_times(6, &src, &mut key, &mut arg, &mut tail);
    assert_eq!(arg & 0xf, 6);
    assert_ne!(arg & TOUCH_HAS_TIME, 0);
    assert!(unpack_touch_times(6, key, arg, &tail, src[5] + 4_000, &mut unpacked));
    assert_eq!(unpacked[5], src[5]);
    for k in 0..6 {
        assert!(unpacked[k].abs_diff(src[k]) <= 64, "k={k}: got={} want={}", unpacked[k], src[k]);
    }

    // 3. 41-bit microsecond wraparound preserves exact timestamps.
    let wrap = 1u64 << 41;
    let w_src = [wrap - 25_000, wrap - 16_667, wrap - 8_333, wrap + 400];
    pack_touch_times(4, &w_src, &mut key, &mut arg, &mut tail);
    let mut w_out = [0u64; TOUCH_REPORTS];
    assert!(unpack_touch_times(4, key, arg, &tail, wrap + 2_500, &mut w_out));
    assert_eq!(w_out[3], w_src[3]);
    for k in 0..4 {
        assert!(w_out[k].abs_diff(w_src[k]) <= 64, "wrap k={k}: got={} want={}", w_out[k], w_src[k]);
    }

    // 4. Display::touches propagates `ring_next_meta_ns` hardware timestamps.
    let (mut d, mut p) = phone(None);
    p.now = 500_000_000;
    p.ring_live = true;
    p.ring_ns = VecDeque::from([
        (360, 1200, true, 0x80, 480_000_000),
        (360, 1140, true, 0x80, 488_333_000),
        (360, 1080, false, 0x80, 496_666_000),
    ]);
    let r = d.call(&mut p, OPEN, Message::new(EXECUTE, SCREEN_TOUCH, 0));
    assert_eq!(r.op, OK);
    assert_eq!(r.arg & 0xf, 3);
    assert_ne!(r.arg & TOUCH_HAS_TIME, 0);
    let mut got = [0u64; TOUCH_REPORTS];
    assert!(unpack_touch_times(3, r.key, r.arg, &r.tail[4..8], p.now / 1000, &mut got));
    assert_eq!(got[2], 496_666);
    assert!(got[1].abs_diff(488_333) <= 64);
    assert!(got[0].abs_diff(480_000) <= 64);
}

#[test]
fn ring_ticks_32bit_wrap_unwraps_cleanly() {
    // Same wrap arithmetic used in `services/display/process.rs::ring_ticks_ns`.
    let unwrap32 = |now_ticks: u64, sample32: u32| -> u64 {
        let age = (now_ticks as u32).wrapping_sub(sample32);
        if age < 0x8000_0000 { now_ticks.saturating_sub(u64::from(age)) } else { now_ticks }
    };
    let freq = 19_200_000u64; // Fogona 19.2 MHz
    let now_ticks = (1u64 << 32) + 160_000; // 8.33 ms past 2^32 wrap (223.7s uptime)
    let prev_ticks = (1u64 << 32) - 320_000; // 16.67 ms before wrap (sample = 25 ms ago)
    assert_eq!(unwrap32(now_ticks, prev_ticks as u32), prev_ticks);
    assert_eq!((now_ticks - unwrap32(now_ticks, prev_ticks as u32)) * 1_000 / freq, 25);
}

#[test]
fn fingerprint_unlock_respects_cold_boot_lockout_and_enable_toggle() {
    const FP_MAGIC: u32 = 0x3130_5046;
    const FP_IDENTIFY: u32 = 4;
    const FP_MATCH: u32 = 4;
    const FP_NOMATCH: u32 = 5;

    let (mut d, mut p) = phone(Some("2468"));
    p.ring_live = true;
    // 1. Cold boot with passcode set (volume still unopened): match MUST NOT unlock, SCREEN_FP is DENIED.
    assert_eq!(mode(&mut d, &mut p), Mode::Lock);
    assert_eq!(call(&mut d, &mut p, Message::new(EXECUTE, SCREEN_FP, 1)).op, DENIED);
    p.fp = Some(FpState { magic: FP_MAGIC, enrolled_cnt: 1, op_kind: FP_IDENTIFY, op_status: FP_MATCH, last_id: 1, event_seq: 1 });
    p.now += 50_000_000;
    d.tick(&mut p);
    assert_eq!(mode(&mut d, &mut p), Mode::Lock, "cold boot requires passcode first");

    // 2. Enter passcode once to open volume.
    for c in "2468".bytes() {
        ring_key(&mut d, &mut p, (c - b'1') as usize);
    }
    ring_key(&mut d, &mut p, 11);
    for _ in 0..100 {
        if d.state(&mut p) & ST_CHECKING == 0 {
            break;
        }
        p.now += 8_000_000;
        d.tick(&mut p);
    }
    assert_eq!(mode(&mut d, &mut p), Mode::App);

    // 3. While unlocked, Settings enables fingerprint unlock (`SCREEN_FP(1)`).
    let r = call(&mut d, &mut p, Message::new(EXECUTE, SCREEN_FP, 1));
    assert_eq!(r.op, OK);
    assert_eq!(r.arg, 1);

    // Pre-lock match (same event_seq=1) is already consumed before lock; locking via SCREEN_LOCK ignores it!
    let l = call(&mut d, &mut p, Message::new(EXECUTE, SCREEN_LOCK, 0));
    assert_eq!(l.arg, 1);
    assert_eq!(mode(&mut d, &mut p), Mode::Lock);
    assert_eq!(d.next_tick_ms(p.now, true), Some(50), "fast 50ms FP polling when locked and armed");
    p.now += 50_000_000;
    d.tick(&mut p);
    assert_eq!(mode(&mut d, &mut p), Mode::Lock, "stale match from before lock must not unlock");

    // 4. Five non-matches trigger lockout (`ST_FP_LOCKOUT`); then even a match is ignored until passcode.
    for seq in 2..=6u32 {
        p.fp = Some(FpState { magic: FP_MAGIC, enrolled_cnt: 1, op_kind: FP_IDENTIFY, op_status: FP_NOMATCH, last_id: 0, event_seq: seq });
        p.now += 50_000_000;
        d.tick(&mut p);
        assert_eq!(mode(&mut d, &mut p), Mode::Lock);
    }
    assert_ne!(d.state(&mut p) & ST_FP_LOCKOUT, 0);
    p.fp = Some(FpState { magic: FP_MAGIC, enrolled_cnt: 1, op_kind: FP_IDENTIFY, op_status: FP_MATCH, last_id: 1, event_seq: 7 });
    p.now += 50_000_000;
    d.tick(&mut p);
    assert_eq!(mode(&mut d, &mut p), Mode::Lock, "locked out after 5 failures");

    // Passcode clears lockout.
    for c in "2468".bytes() {
        ring_key(&mut d, &mut p, (c - b'1') as usize);
    }
    ring_key(&mut d, &mut p, 11);
    for _ in 0..100 {
        if d.state(&mut p) & ST_CHECKING == 0 {
            break;
        }
        p.now += 8_000_000;
        d.tick(&mut p);
    }
    assert_eq!(mode(&mut d, &mut p), Mode::App);
    assert_eq!(d.state(&mut p) & ST_FP_LOCKOUT, 0);

    // 5. Lock again -> fresh match now unlocks immediately!
    call(&mut d, &mut p, Message::new(EXECUTE, SCREEN_LOCK, 0));
    assert_eq!(mode(&mut d, &mut p), Mode::Lock);
    p.fp = Some(FpState { magic: FP_MAGIC, enrolled_cnt: 1, op_kind: FP_IDENTIFY, op_status: FP_MATCH, last_id: 1, event_seq: 8 });
    p.now += 50_000_000;
    d.tick(&mut p);
    assert_eq!(mode(&mut d, &mut p), Mode::App, "fresh biometric match unlocks opened device");
    assert_eq!(d.state(&mut p) & ST_LOCKED, 0);

    // 6. Disable FP unlock (`SCREEN_FP(0)`) and lock -> match must NOT unlock.
    assert_eq!(call(&mut d, &mut p, Message::new(EXECUTE, SCREEN_FP, 0)).op, OK);
    call(&mut d, &mut p, Message::new(EXECUTE, SCREEN_LOCK, 0));
    assert_eq!(mode(&mut d, &mut p), Mode::Lock);
    p.fp = Some(FpState { magic: FP_MAGIC, enrolled_cnt: 1, op_kind: FP_IDENTIFY, op_status: FP_MATCH, last_id: 1, event_seq: 9 });
    p.now += 50_000_000;
    d.tick(&mut p);
    assert_eq!(mode(&mut d, &mut p), Mode::Lock, "disabled fingerprint unlock refuses match");
}

#[test]
fn every_scanout_pixel_mutation_bumps_seq_and_covers_changed_rows() {
    // M2 invariant: in bell mode there is no 0.5 s forced refresh to mask
    // scanout writes that bypass mark_dirty. Verify that every compositor
    // server step that alters any pixel bumps tail[3] (seq) and records
    // [y0, y1) covering every mutated row.
    let mut d = Display::new();
    let mut p = Phone::new();
    let mut snap = p.screen[..PIXELS].to_vec();
    let mut last_seq = p.screen[PIXELS + 3];

    let check_step = |label: &str, p: &mut Phone, snap: &mut Vec<u32>, last_seq: &mut u32| {
        let mut min_y = H;
        let mut max_y = 0u32;
        for y in 0..H {
            let off = (y * W) as usize;
            if p.screen[off..off + W as usize] != snap[off..off + W as usize] {
                min_y = min_y.min(y);
                max_y = max_y.max(y + 1);
            }
        }
        if min_y < max_y {
            let seq = p.screen[PIXELS + 3];
            let y0 = p.screen[PIXELS + 1];
            let y1 = p.screen[PIXELS + 2];
            assert_ne!(seq, *last_seq, "{label}: pixels changed in rows {min_y}..{max_y} without bumping seq");
            assert!(y0 <= min_y && y1 >= max_y, "{label}: dirty rows {y0}..{y1} do not cover mutated rows {min_y}..{max_y}");
            // Ack like the host so the next step starts a fresh dirty range.
            p.screen[PIXELS + 4] = seq;
            *last_seq = seq;
            snap.copy_from_slice(&p.screen[..PIXELS]);
        }
    };

    // 1. Initial sync + focus + band render.
    let mut sync = Message::new(EXECUTE, SCREEN_SYNC, SYNC_FOCUSED | SYNC_APP);
    sync.put_text(b"Home");
    call(&mut d, &mut p, sync);
    check_step("initial sync", &mut p, &mut snap, &mut last_seq);

    // 2. Open app frame present.
    p.surfaces[0].fill(0xff11_2233);
    let mut show = Message::new(EXECUTE, SCREEN_SHOW, 0);
    show.arg = (H << 16) | W;
    call(&mut d, &mut p, show);
    check_step("open show", &mut p, &mut snap, &mut last_seq);

    // 3. Partial open app update (middle band).
    for y in 300..500 {
        let off = (y * W) as usize;
        p.surfaces[1][off..off + W as usize].fill(0xff44_5566);
    }
    let mut show2 = Message::new(EXECUTE, SCREEN_SHOW, 0);
    show2.arg = (200 << 16) | W;
    show2.data[0] = 1;
    show2.data[1] = 0;
    show2.data[2..4].copy_from_slice(&0u16.to_le_bytes());
    show2.data[4..6].copy_from_slice(&300u16.to_le_bytes());
    call(&mut d, &mut p, show2);
    check_step("partial open show", &mut p, &mut snap, &mut last_seq);

    // 4. Band title update.
    let mut sync2 = Message::new(EXECUTE, SCREEN_SYNC, SYNC_FOCUSED | SYNC_APP);
    sync2.put_text(b"Calculator");
    call(&mut d, &mut p, sync2);
    check_step("band update", &mut p, &mut snap, &mut last_seq);

    // 5. Lock overlay + screen off (clear) + wake redraw.
    call(&mut d, &mut p, Message::new(EXECUTE, SCREEN_LOCK, 0));
    check_step("lock overlay", &mut p, &mut snap, &mut last_seq);
    call(&mut d, &mut p, Message::new(EXECUTE, SCREEN_LOCK, POWER_LOCK_SCREEN_OFF));
    check_step("screen off clear", &mut p, &mut snap, &mut last_seq);
    call(&mut d, &mut p, Message::new(EXECUTE, SCREEN_LOCK, 0));
    check_step("wake lock redraw", &mut p, &mut snap, &mut last_seq);
}

#[test]
fn screen_sync_ground_matches_studio_light_dark_and_elfenbein_with_zero_seam() {
    let status: u32 = (1 << 31) | (3 * 60 + 28) | (1 << 16) | (1 << 17) | (87 << 18);
    let (mut d, mut p) = phone(None);

    let send_sync = |d: &mut Display, p: &mut Phone, studio: bool, ground: Option<u32>| {
        p.now += 16_700_000;
        let mut flags = SYNC_FOCUSED | SYNC_APP;
        if let Some(g) = ground {
            flags |= sync_ground_bits(g);
        }
        let mut m = Message::new(EXECUTE, SCREEN_SYNC, flags);
        m.put_text(b"Home");
        m.data[24..28].copy_from_slice(&status.to_le_bytes());
        m.tail[7] = if studio { 2 } else { 0 };
        call(d, p, m);
    };

    let has_ink = |p: &Phone, pred: fn(u32) -> bool| -> bool {
        (0..BAND_H).any(|y| (30..130).any(|x| pred(p.pixel(x, y))))
    };

    // 1. Studio Light (#FFFFFF): zero stone #DDDDDB/#E0DFD8 seam; time uses dark STUDIO_INK.
    p.surface.fill(0xffff_ffff);
    show(&mut d, &mut p, Rect::new(0, 0, W, H));
    send_sync(&mut d, &mut p, true, Some(0xffff_ffff));
    assert_eq!(p.pixel(2, 2), 0xffff_ffff);
    assert_eq!(p.pixel(360, 8), ui::BG, "the idle cue stays dark in Studio Light");
    assert_eq!(p.pixel(360, 35), ui::BG);
    assert_eq!(p.pixel(360, BAND_H - 1), 0xffff_ffff);
    assert!(has_ink(&p, |px| ui::luma(px) < 40), "Studio light band prints dark ink");

    // 2. Switching live to Studio Dark (#0F0F0F -> #000000): top band repaints dark with light ink.
    for dark_ground in [0xff0f_0f0fu32, 0xff00_0000u32] {
        p.surface.fill(dark_ground);
        show(&mut d, &mut p, Rect::new(0, 0, W, H));
        send_sync(&mut d, &mut p, true, Some(dark_ground));
        assert_eq!(p.pixel(2, 2), dark_ground);
        assert_eq!(p.pixel(360, 8), ui::BG, "the idle cue stays dark in Studio Dark");
        assert_eq!(p.pixel(360, 35), ui::BG);
        assert_eq!(p.pixel(360, BAND_H - 1), dark_ground);
        assert!(has_ink(&p, |px| ui::luma(px) > 200), "Studio dark band prints light ink for {dark_ground:#x}");
    }

    // 3. Elfenbein (#E0DFD8), including Studio form + Elfenbein theme (`head_fade` must not white-wash).
    for studio in [false, true] {
        p.surface.fill(0xffe0_dfd8);
        show(&mut d, &mut p, Rect::new(0, 0, W, H));
        send_sync(&mut d, &mut p, studio, Some(0xffe0_dfd8));
        assert_eq!(p.pixel(200, 0), 0xffe0_dfd8, "studio={studio}: row 0 stays #E0DFD8");
        assert_eq!(p.pixel(360, 0), if cfg!(band_over_app) { ui::BG } else { 0xffe0_dfd8 });
        assert_eq!(p.pixel(360, 35), ui::BG, "studio={studio}: the camera ring stays dark");
    }

    // 4. Night / Elfenbein dark (#1F1D1C).
    p.surface.fill(0xff1f_1d1c);
    show(&mut d, &mut p, Rect::new(0, 0, W, H));
    send_sync(&mut d, &mut p, false, Some(0xff1f_1d1c));
    assert_eq!(p.pixel(2, 2), 0xff1f_1d1c);
    assert_eq!(p.pixel(360, 8), ui::BG);
    assert!(has_ink(&p, |px| ui::luma(px) > 200));

    // 5. Omitting SYNC_HAS_GROUND preserves legacy BAND_BG fallback when !band_over_app.
    send_sync(&mut d, &mut p, false, None);
    if !cfg!(band_over_app) {
        assert_eq!(p.pixel(2, 2), ui::BAND_BG);
    }
}

// Independently evaluate each protected pixel, including both fixed dark
// edges of the lit ring. Adjacent app pixels can still use any ordinary color.
fn assert_trust_ring(p: &Phone, active: bool) {
    let guard_diameter = if cfg!(band_over_app) { 64 } else { 40 };
    for y in 0..BAND_H {
        for x in 328..392 {
            let dx = 2 * x + 1 - 720;
            let dy = 2 * y as i32 + 1 - 48;
            let distance = dx * dx + dy * dy;
            if distance <= guard_diameter * guard_diameter {
                let expected = if active && distance <= 36 * 36 && distance > 26 * 26 {
                    ui::ACCENT
                } else { ui::BG };
                assert_eq!(p.pixel(x as u32, y), expected, "protected pixel ({x}, {y})");
            }
        }
    }
}

fn assert_classic_panel(p: &Phone, color: u32) {
    assert_trust_ring(p, false);
    let panel = p.panel();
    for y in 0..H {
        let span = trusted::trust_ring_span(y);
        for x in 0..W {
            if !span.is_some_and(|(l, r)| (l..r).contains(&x)) {
                assert_eq!(panel[(y * W + x) as usize], color, "classic pixel ({x},{y})");
            }
        }
    }
}

#[test]
fn idle_camera_ring_is_fixed_and_cannot_be_spoofed_by_theme_or_app() {
    for layer in [false, true] {
        let (mut d, mut p) = phone_with(None, layer);
        for ground in [0xffff_ffff, 0xff0f_0f0f, 0xffc5_d2ea, 0xffaf_c6fe,
            ui::ACCENT, 0xffc9_aafe, 0xffd1_c5fe] {
            let mut theme = Message::new(EXECUTE, SCREEN_SYNC,
                SYNC_FOCUSED | SYNC_APP | sync_ground_bits(ground));
            theme.put_text(b"Notes");
            theme.tail[7] = 2;
            assert_eq!(call(&mut d, &mut p, theme).op, OK);
            let mut forged = theme;
            forged.value = SYNC_FOCUSED | SYNC_APP | sync_ground_bits(ui::ACCENT);
            assert_eq!(d.call(&mut p, 99, forged).op, DENIED);
            for damage in [Rect::new(0, 0, W, H), Rect::new(340, 4, 380, 44)] {
                // Try the exact genuine ring over a purple app background.
                p.surface.fill(ui::ACCENT);
                for y in 4..44 {
                    for x in 340..380 {
                        let dx = 2 * x as i32 + 1 - 720;
                        let dy = 2 * y as i32 + 1 - 48;
                        let distance = dx * dx + dy * dy;
                        if distance <= 40 * 40 {
                            p.surface[(y * W + x) as usize] = if distance <= 36 * 36 &&
                                distance > 26 * 26 { ui::ACCENT } else { ui::BG };
                        }
                    }
                }
                assert_eq!(show(&mut d, &mut p, damage).op, OK);
                pass(&mut d, &mut p, 100);
                assert_trust_ring(&p, false);
                assert_eq!(p.pixel(360, 800), ui::ACCENT, "the app may still use violet");
            }
        }
    }
}

#[cfg(band_over_app)]
#[test]
fn transparent_band_separates_the_camera_ring_from_larger_app_rings() {
    for layer in [false, true] {
        let (mut d, mut p) = phone_with(None, layer);
        let mut theme = Message::new(EXECUTE, SCREEN_SYNC,
            SYNC_FOCUSED | SYNC_APP | sync_ground_bits(0xfff0_f0f0));
        theme.put_text(b"Notes");
        theme.tail[7] = 2;
        assert_eq!(call(&mut d, &mut p, theme).op, OK);
        p.surface.fill(0xfff0_f0f0);
        // A slightly larger imitation just outside the original protected disk,
        // and a second ring outside even the new margin.
        for y in 0..64 {
            for x in 320..400 {
                let dx = 2 * x as i32 + 1 - 720;
                let dy = 2 * y as i32 + 1 - 48;
                let distance = dx * dx + dy * dy;
                if (44 * 44 < distance && distance <= 56 * 56) ||
                    (64 * 64 < distance && distance <= 74 * 74) {
                    p.surface[(y * W + x) as usize] = ui::ACCENT;
                }
            }
        }
        for damage in [Rect::new(0, 0, W, H), Rect::new(320, 0, 400, 64),
            Rect::new(381, 20, 388, 29), Rect::new(355, 0, 365, 5)] {
            assert_eq!(show(&mut d, &mut p, damage).op, OK);
            pass(&mut d, &mut p, 100);
            assert_eq!(p.pixel(384, 24), ui::BG, "the slightly larger fake must disappear");
            assert_trust_ring(&p, false);
        }
        // In the copied path the hostile outer ring is still visible beyond the
        // protected area, separated from the true cue by the dark margin.
        if !layer {
            assert_eq!(p.pixel(391, 24), ui::BG);
            let outside = p.pixel(394, 24);
            assert_ne!(outside, ui::BG);
            assert_ne!(outside, p.pixel(400, 24), "the app's outside ring remains visible through the band fade");
        }
    }
}

#[test]
fn two_tone_trust_cue_provides_contrast_on_light_and_dark_surfaces() {
    fn luminance(color: u32) -> f64 {
        let linear = |shift: u32| {
            let s = ((color >> shift) & 255) as f64 / 255.0;
            if s <= 0.04045 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * linear(16) + 0.7152 * linear(8) + 0.0722 * linear(0)
    }
    // With two luminances separated by at least 9:1, any uniform adjacent
    // luminance has at least 3:1 contrast to one of the two marker colors.
    let separation = (luminance(ui::ACCENT) + 0.05) / (luminance(ui::BG) + 0.05);
    assert!(separation >= 9.0, "contrast separation {separation}");
}

#[cfg(band_over_app)]
#[test]
fn in_studio_dark_a_prompt_keeps_light_band_ink() {
    let status: u32 = (1 << 31) | (3 * 60 + 28) | (1 << 17) | (87 << 18);
    let (mut d, mut p) = phone(None);
    p.surface.fill(0xff0f_0f0f);
    show(&mut d, &mut p, Rect::new(0, 0, W, H));
    let mut m = Message::new(EXECUTE, SCREEN_SYNC, SYNC_FOCUSED | SYNC_APP | sync_ground_bits(0xff0f_0f0f));
    m.put_text(b"Compass");
    m.data[24..28].copy_from_slice(&status.to_le_bytes());
    m.tail[7] = 2;
    call(&mut d, &mut p, m);
    let mut ask = Message::new(EXECUTE, SCREEN_PROMPT, trusted::CAP_LOCATION).with_arg(321);
    ask.put_text(b"Compass");
    assert_eq!(call(&mut d, &mut p, ask).op, OK);
    assert_ne!(p.pixel(360, 8), ui::ACCENT, "the cue stays idle as the prompt enters");
    for _ in 0..34 {
        p.now += 16_700_000;
        d.tick(&mut p);
    }
    let bright: usize = (16..48).map(|y| (30..130).filter(|&x| ui::luma(p.pixel(x, y)) > 200).count()).sum();
    assert!(bright > 150, "Studio dark prompt band must keep light ink ({bright})");
    pass(&mut d, &mut p, 1000);
    assert_eq!(p.pixel(360, 8), ui::ACCENT, "the settled prompt shows violet");
}

#[cfg(band_over_app)]
#[test]
fn fixed_camera_ring_changes_only_when_the_prompt_settles() {
    for (ground, surface) in [(0xffff_ffff, 0xffff_ffff), (0xff0f_0f0f, 0xff0f_0f0f),
        (0xffc5_d2ea, 0xffc5_d2ea), (0xffaf_c6fe, 0xffaf_c6fe), (0xff0f_0f0f, 0xffff_ffff)] {
        let (mut d, mut p) = phone(None);
        p.surface.fill(surface);
        show(&mut d, &mut p, Rect::new(0, 0, W, H));
        let mut sync = Message::new(EXECUTE, SCREEN_SYNC,
            SYNC_FOCUSED | SYNC_APP | sync_ground_bits(ground));
        sync.put_text(b"Notes");
        sync.tail[7] = 2;
        call(&mut d, &mut p, sync);
        pass(&mut d, &mut p, 100);
        assert_trust_ring(&p, false);
        let mut ask = Message::new(EXECUTE, SCREEN_PROMPT, trusted::CAP_LOCATION).with_arg(321);
        ask.put_text(b"Notes");
        assert_eq!(call(&mut d, &mut p, ask).op, OK);
        let mut neutral_frames = 0;
        for _ in 0..100 {
            p.now += 16_700_000;
            d.tick(&mut p);
            if p.pixel(360, 8) == ui::ACCENT {
                assert_trust_ring(&p, true);
                break;
            }
            neutral_frames += 1;
            assert_trust_ring(&p, false);
        }
        assert!(neutral_frames > 0, "the genuine marker must wait for settled motion");
        assert_eq!(p.pixel(360, 8), ui::ACCENT);
        let [x, y, w, h] = trusted::studio_rect(trusted::DENY);
        let _ = tap(&mut d, &mut p, (x + w / 2) as i32, (y + h / 2) as i32);
        for _ in 0..60 {
            p.now += 16_700_000;
            d.tick(&mut p);
            assert_trust_ring(&p, false);
        }
        assert_trust_ring(&p, false);
    }
}

// Mission #206: exercise the real Display request handler with an app surface that
// continuously changes underneath it, and check the panel, not just the scene state.
#[test]
fn trusted_prompt_cue_and_controls_survive_app_present_floods() {
    for layer in [false, true] {
        for studio in [false, cfg!(band_over_app)] {
            let (mut d, mut p) = phone_with(None, layer);
            let mut m = Message::new(EXECUTE, SCREEN_SYNC, SYNC_FOCUSED | SYNC_APP);
            m.put_text(b"Notes");
            m.tail[7] = (studio as u8) << 1;
            call(&mut d, &mut p, m);
            // The app may choose the exact accent color, yet the protected cue
            // remains the opaque system background.
            p.surface.fill(ui::ACCENT);
            assert_eq!(show(&mut d, &mut p, Rect::new(0, 0, W, H)).op, OK);
            assert_trust_ring(&p, false);
            assert_eq!(p.pixel(360, 800), ui::ACCENT);
            let mut ask = Message::new(EXECUTE, SCREEN_PROMPT, trusted::CAP_MIC).with_arg(321);
            ask.put_text(b"Notes");
            // Direct callers that lack the Display endpoint's trusted Runtime badge cannot raise it.
            for badge in [0, 1, 10, 22, 99, u32::MAX] {
                assert_eq!(d.call(&mut p, badge, ask).op, DENIED);
            }
            assert_eq!(call(&mut d, &mut p, ask).op, OK);
            pass(&mut d, &mut p, 1000);
            assert_eq!(mode(&mut d, &mut p), Mode::Prompt);
            assert_trust_ring(&p, true);
            let btn = |b| if studio { trusted::studio_rect(b) } else { trusted::prompt_rect(b) };
            let [x, y, w, h] = btn(trusted::ALLOW);
            let panel = p.panel();
            let control = Rect::new(x + 16, y + 16, x + w - 16, y + h - 16);
            for (n, damage) in [Rect::new(0, 0, W, H), Rect::new(0, 0, W, BAND_H), control,
                Rect::new(359, 0, 361, 1), Rect::new(0, H - 1, W, H)].into_iter().cycle().take(10).enumerate() {
                p.surface.fill(0xff00_ee00 | n as u32);
                assert_eq!(show(&mut d, &mut p, damage).op, BUSY);
                for yy in control.y0..control.y1 {
                    for xx in control.x0..control.x1 {
                        assert_eq!(p.pixel(xx, yy), panel[(yy * W + xx) as usize], "the real button changed");
                    }
                }
                assert_eq!(p.pixel(360, 8), ui::ACCENT);
            }
            // Repeating the same request is idempotent. Changing any visible metadata is not.
            assert_eq!(call(&mut d, &mut p, ask).op, OK);
            let mut different = ask;
            different.put_text(b"Other app");
            assert_eq!(call(&mut d, &mut p, different).op, DENIED);
            different = ask;
            different.tail[0] = 1;
            assert_eq!(call(&mut d, &mut p, different).op, DENIED);
            assert_eq!(d.ui.prompt.unwrap().title(), b"Notes");
            let _ = tap(&mut d, &mut p, (x + w / 2) as i32, (y + h / 2) as i32);
            let answer = sync(&mut d, &mut p, SYNC_FOCUSED | SYNC_APP, "Notes");
            assert_eq!(answer.arg & (EV_ANSWER | EV_ALLOW), EV_ANSWER | EV_ALLOW);
            assert_eq!(u32::from_le_bytes(answer.data[..4].try_into().unwrap()), 321);
            assert_eq!(sync(&mut d, &mut p, SYNC_FOCUSED | SYNC_APP, "Notes").arg & EV_ANSWER, 0);
            pass(&mut d, &mut p, 1000);
            assert_trust_ring(&p, false);
        }
    }
}

#[cfg(band_over_app)]
#[test]
fn unreadable_surface_on_prompt_close_restores_client_and_input() {
    let (mut d, mut p) = phone_with(None, false);
    p.cached = true;
    p.surface.fill(0xff125645);
    show(&mut d, &mut p, Rect::new(0, 0, W, H));
    let mut front = Message::new(EXECUTE, SCREEN_SYNC, SYNC_FOCUSED | SYNC_APP);
    front.put_text(b"Notes");
    front.tail[7] = 2;
    call(&mut d, &mut p, front);
    let ask = Message::new(EXECUTE, SCREEN_PROMPT, trusted::CAP_MIC).with_arg(78);
    assert_eq!(call(&mut d, &mut p, ask).op, OK);
    pass(&mut d, &mut p, 2000);
    assert_eq!(p.pixel(360, 8), ui::ACCENT);
    // The incoming sheet had a readable app surface. It disappears just
    // before the outgoing sheet starts, so the closing copy is the fallback.
    p.cached = false;
    let [x, y, w, h] = trusted::studio_rect(trusted::ALLOW);
    let _ = tap(&mut d, &mut p, (x + w / 2) as i32, (y + h / 2) as i32);
    assert_eq!(mode(&mut d, &mut p), Mode::App);
    assert!(!d.comp.scene.covered());
    assert_eq!(p.pixel(360, 800), 0xff125645);
    assert_ne!(p.pixel(360, 8), ui::ACCENT);
    assert_eq!(tap(&mut d, &mut p, 360, 700), vec![(360, 700, true), (360, 700, false)]);
}

#[test]
fn question_coverage_and_usb_wait_for_the_final_flip() {
    for studio in [false, cfg!(band_over_app)] {
        let (mut d, mut p) = phone_with(None, false);
        p.cached = true;
        p.double_buffered = true;
        p.surface.fill(0xff375421);
        show(&mut d, &mut p, Rect::new(0, 0, W, H));
        let mut front = Message::new(EXECUTE, SCREEN_SYNC, SYNC_FOCUSED | SYNC_APP);
        front.put_text(b"Notes");
        front.tail[7] = (studio as u8) << 1;
        call(&mut d, &mut p, front);
        d.ui.pass.usb = true;
        p.keys.usb = true;
        call(&mut d, &mut p, front);
        pass(&mut d, &mut p, 1000);
        assert_ne!(p.usb_word & USB_CLEAR, 0, "USB was clear before the question");
        let ask = Message::new(EXECUTE, SCREEN_PROMPT, trusted::CAP_MIC).with_arg(78);
        assert_eq!(call(&mut d, &mut p, ask).op, OK);
        pass(&mut d, &mut p, 2000);
        let [x, y, w, h] = if studio { trusted::studio_rect(trusted::ALLOW) } else { trusted::prompt_rect(trusted::ALLOW) };
        let (x, y) = ((x + w / 2) as i32, (y + h / 2) as i32);
        assert!(finger(&mut d, &mut p, x, y, true).is_empty());
        if !studio {
            // Classic's final frame is painted on the answer.
            p.flip_on_commit = true;
        }
        assert!(finger(&mut d, &mut p, x, y, false).is_empty());
        if studio {
            // Studio completes its existing animation, but the last frame's
            // hardware flip has not yet retired.
            assert_eq!(mode(&mut d, &mut p), Mode::Prompt);
            p.now += 1_000_000_000;
            p.flip_on_commit = true;
            d.tick(&mut p);
        }
        assert!(p.flip_pending, "closing frame was submitted");
        p.reclaim_late_flip = true;
        p.now += 2_000_000_000;
        d.tick(&mut p);
        call(&mut d, &mut p, Message::new(EXECUTE, SCREEN_BACK, 0));
        assert!(p.flip_pending, "the late-flip heuristic cannot retire a trusted question");
        assert!(d.comp.scene.covered());
        assert_eq!(mode(&mut d, &mut p), Mode::Prompt);
        assert_eq!(p.usb_word & USB_CLEAR, 0);
        assert!(tap(&mut d, &mut p, 360, 800).is_empty());
        assert_eq!(show(&mut d, &mut p, Rect::new(0, 0, W, H)).op, BUSY);
        assert_eq!(call(&mut d, &mut p, ask).op, DENIED);
        p.flip_pending = false;
        d.tick(&mut p);
        assert_eq!(mode(&mut d, &mut p), Mode::App);
        assert!(!d.comp.scene.covered());
        assert_eq!(tap(&mut d, &mut p, 360, 800), vec![(360, 800, true), (360, 800, false)]);
        pass(&mut d, &mut p, 1000);
        assert_ne!(p.usb_word & USB_CLEAR, 0, "USB returned only after retirement and hold");
    }
}

#[test]
fn a_pending_prompt_answer_cannot_be_reassigned_to_another_capability() {
    let (mut d, mut p) = phone(None);
    let pid = 84;
    let mic = Message::new(EXECUTE, SCREEN_PROMPT, trusted::CAP_MIC).with_arg(pid);
    let camera = Message::new(EXECUTE, SCREEN_PROMPT, trusted::CAP_CAMERA).with_arg(pid);
    assert_eq!(call(&mut d, &mut p, mic).op, OK);
    pass(&mut d, &mut p, 2000);
    let [x, y, w, h] = trusted::prompt_rect(trusted::ALLOW);
    assert!(tap(&mut d, &mut p, (x + w / 2) as i32, (y + h / 2) as i32).is_empty());
    // No SCREEN_SYNC has collected the microphone answer. A second
    // capability for this same PID must not replace or inherit that answer.
    assert_eq!(call(&mut d, &mut p, camera).op, DENIED);
    let answer = sync(&mut d, &mut p, SYNC_FOCUSED | SYNC_APP, "Notes");
    assert_eq!(answer.arg & (EV_ANSWER | EV_ALLOW), EV_ANSWER | EV_ALLOW);
    assert_eq!(u32::from_le_bytes(answer.data[..4].try_into().unwrap()), pid);

    assert_eq!(call(&mut d, &mut p, camera).op, OK);
    pass(&mut d, &mut p, 2000);
    let [x, y, w, h] = trusted::prompt_rect(trusted::DENY);
    assert!(tap(&mut d, &mut p, (x + w / 2) as i32, (y + h / 2) as i32).is_empty());
    let answer = sync(&mut d, &mut p, SYNC_FOCUSED | SYNC_APP, "Notes");
    assert_eq!(answer.arg & (EV_ANSWER | EV_ALLOW), EV_ANSWER);
    assert_eq!(u32::from_le_bytes(answer.data[..4].try_into().unwrap()), pid);
}

#[test]
fn focus_loss_during_retirement_does_not_leave_client_covered() {
    let (mut d, mut p) = phone(None);
    p.double_buffered = true;
    p.surface.fill(0xff236153);
    show(&mut d, &mut p, Rect::new(0, 0, W, H));
    let ask = Message::new(EXECUTE, SCREEN_PROMPT, trusted::CAP_MIC).with_arg(78);
    assert_eq!(call(&mut d, &mut p, ask).op, OK);
    pass(&mut d, &mut p, 2000);
    let [x, y, w, h] = trusted::prompt_rect(trusted::ALLOW);
    let (x, y) = ((x + w / 2) as i32, (y + h / 2) as i32);
    assert!(finger(&mut d, &mut p, x, y, true).is_empty());
    p.flip_on_commit = true;
    assert!(finger(&mut d, &mut p, x, y, false).is_empty());
    assert!(p.flip_pending && d.comp.scene.covered());

    // The visible app leaves while the final normal frame is pending.
    let lost = sync(&mut d, &mut p, 0, "");
    assert_eq!(lost.arg & (EV_ANSWER | EV_ALLOW), EV_ANSWER | EV_ALLOW);
    assert!(finger(&mut d, &mut p, 360, 800, true).is_empty());
    assert!(finger(&mut d, &mut p, 360, 800, false).is_empty());
    sync(&mut d, &mut p, SYNC_FOCUSED | SYNC_APP, "Notes");
    // Focus can bounce back before the final flip retires. The original
    // sheet still owns the glass and must still own its input.
    assert!(p.flip_pending && d.comp.scene.covered());
    assert_eq!(mode(&mut d, &mut p), Mode::Prompt);
    assert!(tap(&mut d, &mut p, 360, 800).is_empty());
    p.flip_pending = false;
    d.tick(&mut p);
    assert_eq!(mode(&mut d, &mut p), Mode::App);
    assert!(!d.comp.scene.covered());
    assert_eq!(tap(&mut d, &mut p, 360, 800), vec![(360, 800, true), (360, 800, false)]);
}

#[test]
fn focus_return_under_an_abandoned_question_waits_for_restoration() {
    let (mut d, mut p) = phone(None);
    p.double_buffered = true;
    p.surface.fill(0xff236153);
    show(&mut d, &mut p, Rect::new(0, 0, W, H));
    let ask = Message::new(EXECUTE, SCREEN_PROMPT, trusted::CAP_MIC).with_arg(78);
    assert_eq!(call(&mut d, &mut p, ask).op, OK);
    pass(&mut d, &mut p, 2000);
    p.flip_pending = true;
    let lost = sync(&mut d, &mut p, 0, "");
    assert_ne!(lost.arg & EV_PROMPT_GONE, 0);
    sync(&mut d, &mut p, SYNC_FOCUSED | SYNC_APP, "Notes");
    assert_eq!(mode(&mut d, &mut p), Mode::Prompt);
    assert!(tap(&mut d, &mut p, 360, 800).is_empty());
    p.flip_pending = false;
    p.flip_on_commit = true;
    d.tick(&mut p);
    assert!(p.flip_pending);
    assert_ne!(p.pixel(360, 8), ui::ACCENT);
    assert_eq!(mode(&mut d, &mut p), Mode::Prompt);
    assert!(tap(&mut d, &mut p, 360, 800).is_empty());
    p.flip_pending = false;
    d.tick(&mut p);
    assert_eq!(mode(&mut d, &mut p), Mode::App);
    assert_eq!(tap(&mut d, &mut p, 360, 800), vec![(360, 800, true), (360, 800, false)]);
}

#[test]
fn waking_without_a_passcode_cannot_reopen_input_before_question_replacement() {
    let (mut d, mut p) = phone(None);
    p.double_buffered = true;
    p.surface.fill(0xff236153);
    show(&mut d, &mut p, Rect::new(0, 0, W, H));
    let ask = Message::new(EXECUTE, SCREEN_PROMPT, trusted::CAP_MIC).with_arg(79);
    assert_eq!(call(&mut d, &mut p, ask).op, OK);
    pass(&mut d, &mut p, 2000);
    assert_eq!(p.pixel(360, 8), ui::ACCENT);
    p.flip_pending = true;
    assert_eq!(d.call(&mut p, RUNTIME_BADGE, Message::new(EXECUTE, POWER, 1)).op, OK);
    sync(&mut d, &mut p, SYNC_FOCUSED | SYNC_APP, "Notes");
    assert_eq!(mode(&mut d, &mut p), Mode::Prompt);
    assert!(tap(&mut d, &mut p, 360, 800).is_empty());
    p.flip_pending = false;
    p.flip_on_commit = true;
    d.tick(&mut p);
    assert!(p.flip_pending);
    assert_eq!(mode(&mut d, &mut p), Mode::Prompt);
    assert!(tap(&mut d, &mut p, 360, 800).is_empty());
    p.flip_pending = false;
    d.tick(&mut p);
    assert_eq!(mode(&mut d, &mut p), Mode::App);
    assert_eq!(tap(&mut d, &mut p, 360, 800), vec![(360, 800, true), (360, 800, false)]);
}

#[test]
fn a_classic_partial_present_retires_the_whole_abandoned_question() {
    let (mut d, mut p) = phone(None);
    p.double_buffered = true;
    p.surface.fill(0xff236153);
    show(&mut d, &mut p, Rect::new(0, 0, W, H));
    let ask = Message::new(EXECUTE, SCREEN_PROMPT, trusted::CAP_MIC).with_arg(78);
    assert_eq!(call(&mut d, &mut p, ask).op, OK);
    pass(&mut d, &mut p, 2000);
    assert_eq!(p.pixel(360, 8), ui::ACCENT);
    p.flip_on_commit = true;
    let r = d.call(&mut p, RUNTIME_BADGE, Message::new(EXECUTE, PRESENT, 1).with_arg(1));
    assert_eq!(r.op, OK);
    assert!(p.flip_pending);
    assert_classic_panel(&p, 0xff00_ff00);
    sync(&mut d, &mut p, SYNC_FOCUSED | SYNC_APP, "Notes");
    assert_eq!(mode(&mut d, &mut p), Mode::Prompt);
    assert!(tap(&mut d, &mut p, 360, 800).is_empty());
    p.flip_pending = false;
    d.tick(&mut p);
    assert_eq!(mode(&mut d, &mut p), Mode::App);
    assert_eq!(tap(&mut d, &mut p, 360, 800), vec![(360, 800, true), (360, 800, false)]);
}

#[test]
fn an_unpainted_prompt_does_not_arm_during_a_stalled_scanout() {
    for layer in [false, true] {
        let (mut d, mut p) = phone_with(None, layer);
        let mut ask = Message::new(EXECUTE, SCREEN_PROMPT, trusted::CAP_MIC).with_arg(78);
        ask.put_text(b"Notes");
        p.reclaim_late_flip = true;
        p.flip_pending = true;
        assert_eq!(call(&mut d, &mut p, ask).op, OK);
        assert_eq!(mode(&mut d, &mut p), Mode::Prompt);
        let [x, y, w, h] = trusted::prompt_rect(trusted::ALLOW);
        let (x, y) = ((x + w / 2) as i32, (y + h / 2) as i32);
        p.now += 2_000_000_000;
        d.tick(&mut p);
        call(&mut d, &mut p, Message::new(EXECUTE, SCREEN_BACK, 0));
        assert!(p.flip_pending, "a timeout is not proof that the question reached the glass");
        assert!(tap(&mut d, &mut p, x, y).is_empty());
        assert_eq!(sync(&mut d, &mut p, SYNC_FOCUSED | SYNC_APP, "Notes").arg & EV_ANSWER, 0);
        // A ready buffer allows paint, not immediate approval. The quiet interval starts here.
        p.flip_pending = false;
        d.tick(&mut p);
        assert_eq!(p.pixel(360, 8), ui::ACCENT);
        assert!(finger(&mut d, &mut p, x, y, true).is_empty());
        assert!(finger(&mut d, &mut p, x, y, false).is_empty());
        assert_eq!(sync(&mut d, &mut p, SYNC_FOCUSED | SYNC_APP, "Notes").arg & EV_ANSWER, 0);
        assert!(tap(&mut d, &mut p, x, y).is_empty());
        assert_eq!(sync(&mut d, &mut p, SYNC_FOCUSED | SYNC_APP, "Notes").arg & (EV_ANSWER | EV_ALLOW), EV_ANSWER | EV_ALLOW);
    }
}

#[test]
fn questions_withdraw_on_focus_loss_sleep_and_competing_snapshot() {
    for layer in [false, true] {
        let (mut d, mut p) = phone_with(None, layer);
        let mut ask = Message::new(EXECUTE, SCREEN_PROMPT, trusted::CAP_MIC).with_arg(79);
        ask.put_text(b"Notes");
        assert_eq!(call(&mut d, &mut p, ask).op, OK);
        let mut snapshot = Message::new(EXECUTE, SCREEN_SNAPSHOT, SNAPSHOT_BEGIN);
        snapshot.data[..4].copy_from_slice(&5u32.to_le_bytes());
        assert_eq!(call(&mut d, &mut p, snapshot).op, OK);
        assert!(d.ui.snapshot_prompt);
        assert_eq!(d.ui.prompt.unwrap().pid, 79);
        assert_eq!(call(&mut d, &mut p, ask).op, DENIED);
        let mut cancel = snapshot;
        cancel.value = SNAPSHOT_CANCEL;
        assert_eq!(call(&mut d, &mut p, cancel).op, OK);
        assert!(!d.ui.snapshot_prompt);
        assert_eq!(d.ui.prompt.unwrap().pid, 79);
        assert_eq!(sync(&mut d, &mut p, SYNC_FOCUSED | SYNC_APP, "Notes").arg & EV_ANSWER, 0);
        let lost = sync(&mut d, &mut p, 0, "");
        assert_eq!(lost.arg & (EV_PROMPT_GONE | EV_ANSWER), EV_PROMPT_GONE);
        assert_eq!(u32::from_le_bytes(lost.data[16..20].try_into().unwrap()), 79);
        assert!(d.ui.prompt.is_none());
        assert_eq!(call(&mut d, &mut p, ask).op, DENIED);
        sync(&mut d, &mut p, SYNC_FOCUSED | SYNC_APP, "Notes");
        assert_eq!(call(&mut d, &mut p, ask).op, OK);
        assert_eq!(d.call(&mut p, RUNTIME_BADGE, Message::new(EXECUTE, POWER, 1)).op, OK);
        let awake = sync(&mut d, &mut p, SYNC_FOCUSED | SYNC_APP, "Notes");
        assert_eq!(awake.arg & (EV_PROMPT_GONE | EV_ANSWER), EV_PROMPT_GONE);
        assert!(d.ui.prompt.is_none());
        // A snapshot confirmation itself cannot be replaced by an app asking for a permission.
        let mut focused = Message::new(EXECUTE, SCREEN_SYNC, SYNC_FOCUSED | SYNC_APP);
        focused.put_text(b"Notes");
        // put_text covers the tail; set the foreground identity last.
        focused.tail[..4].copy_from_slice(&5u32.to_le_bytes());
        call(&mut d, &mut p, focused);
        show(&mut d, &mut p, Rect::new(0, 0, W, H));
        snapshot.value = SNAPSHOT_ASK_GRANT;
        assert_eq!(call(&mut d, &mut p, snapshot).op, OK);
        assert!(d.ui.snapshot_prompt);
        assert_eq!(call(&mut d, &mut p, ask).op, DENIED);
        assert!(d.ui.prompt.is_none());
    }
}

#[cfg(band_over_app)]
#[test]
fn band_handoff_is_cancelled_when_a_trusted_prompt_covers_the_screen() {
    let (mut d, mut p) = phone(None);
    assert!(finger(&mut d, &mut p, 360, 5, true).is_empty());
    assert_eq!(finger(&mut d, &mut p, 360, 100, true), vec![(360, 5, true), (360, 100, true)]);
    let mut ask = Message::new(EXECUTE, SCREEN_PROMPT, trusted::CAP_MIC).with_arg(83);
    ask.put_text(b"Notes");
    assert_eq!(call(&mut d, &mut p, ask).op, OK);
    // The app receives only the old location at cancellation, never the new location under the prompt.
    let reports = finger(&mut d, &mut p, 580, 1000, true);
    assert_eq!(reports, vec![(360, 100, false)]);
    assert!(finger(&mut d, &mut p, 580, 1000, false).is_empty());
    assert_eq!(sync(&mut d, &mut p, SYNC_FOCUSED | SYNC_APP, "Notes").arg & EV_ANSWER, 0);
}

#[test]
fn protected_migration_prompt_checks_foreground_and_distinguishes_its_answer() {
    let (mut d, mut p) = phone(None);
    let sync_pid = |d: &mut Display, p: &mut Phone, pid: u32| {
        let mut m = Message::new(EXECUTE, SCREEN_SYNC, SYNC_FOCUSED | SYNC_APP);
        m.put_text(b"Store");
        m.tail[..4].copy_from_slice(&pid.to_le_bytes());
        d.call(p, OPEN, m)
    };
    sync_pid(&mut d, &mut p, 42);
    let mut ask = Message::new(EXECUTE, SCREEN_PROMPT, CAP_CREDENTIAL_MIGRATION).with_arg(42);
    ask.put_text(b"Signal");
    let mut bad = ask;
    bad.arg = 43;
    assert_eq!(d.call(&mut p, OPEN, bad).op, DENIED);
    assert_eq!(d.call(&mut p, OPEN, ask).op, OK);
    let [x, y, w, h] = trusted::prompt_rect(trusted::ALLOW);
    p.now += 2_000_000_000;
    tap(&mut d, &mut p, (x + w / 2) as i32, (y + h / 2) as i32);
    assert_eq!(d.call(&mut p, OPEN, ask).op, DENIED, "an uncollected answer cannot approve another migration");
    let r = sync_pid(&mut d, &mut p, 42);
    assert_eq!(r.arg & (EV_ANSWER | EV_ALLOW | EV_CREDENTIAL_MIGRATION), EV_ANSWER | EV_ALLOW | EV_CREDENTIAL_MIGRATION);
    assert_eq!(d.call(&mut p, OPEN, ask).op, OK);
    sync_pid(&mut d, &mut p, 99);
    p.now += 1_000_000_000;
    tap(&mut d, &mut p, (x + w / 2) as i32, (y + h / 2) as i32);
    let r = sync_pid(&mut d, &mut p, 99);
    assert_eq!(r.arg & EV_ALLOW, 0, "focus loss withdraws credential migration");
}
