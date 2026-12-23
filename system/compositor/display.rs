//! The compositor: the one process that writes scanout for clients. The
//! Display process (services/display/process.rs) is this code over the real
//! framebuffer; the host tests run it over arrays.
//!
//! A client's present goes scene.rs `submit` (which rows may change), then
//! one composition: every damaged rectangle is drawn from the client's
//! surface with the blits in blit.rs, the rows written are cleaned to memory
//! for the display engine, the changed rows are published for the QEMU
//! viewer, and the time it took is recorded against the frame budget. The
//! clients are the built-in apps (240 x 400, scaled) and the Open Runtime
//! (two full 720 x 1600 surfaces, `present_open`); the system's own drawing
//! (the band and the trusted UI, ui.rs) goes through `finish` too.
//!
//! The Open Runtime's two surfaces. It draws a frame into one (its back
//! surface) and hands it over with SHOW; that one becomes the front surface,
//! which Display copies into scanout or shows as the hardware layer
//! (planes.rs), and the runtime draws its next frame into the other. With the
//! layer on, the handed-over surface waits (`pending`) until the display
//! engine has finished reading the frame (`frame_done`, the end-of-frame
//! interrupt), and only then is the layer pointed at it and the old front
//! given back: the panel never reads a surface the runtime is drawing into.
//! `back` says which surface the runtime may draw into and whether it may
//! now (runtime/open/flip.rs keeps its side).
use super::blit;
use super::planes;
use super::scene::{Budget, Rect, Refusal, Scene, H, SCREEN, STATS_WORDS, W};

/// Visible pixels, and the words after them that the panel never shows (the
/// last scanout frame is mapped whole).
pub const PIXELS: usize = (W * H) as usize;
pub const TAIL_WORDS: usize = 32;
/// In the tail: the QEMU viewer's dirty record (magic, first and last changed
/// row, a sequence number and the sequence the viewer has copied; the Open
/// Runtime keeps the same one, runtime/open/scanout.rs), then the frame
/// budget record (scene.rs `Budget::words`).
const DIRTY_MAGIC: u32 = 0x5452_4944; // "DIRT"
/// Tail word 5: the frame doorbell is armed (the host waits for rings, not a
/// timer), and word 6 its protocol: bit 0, at most one ring outstanding
/// (a ring only when `seen` equals the sequence before the bump).
pub const BELL_AT: usize = 5;
pub const BELL_MAGIC: u32 = 0x314C_4542; // "BEL1"
pub const BELL_PROTOCOL: u32 = 1;
pub const STATS_AT: usize = 16;

/// A built-in app's surface, in its own pixels.
pub const CLASSIC_W: usize = 240;
pub const CLASSIC_H: usize = 400;
/// Each of its pixels is three screen pixels wide and four high.
const CLASSIC_SX: u32 = W / CLASSIC_W as u32;
const CLASSIC_SY: u32 = H / CLASSIC_H as u32;

pub trait Hardware {
    /// Row `y` of built-in app `client`'s surface.
    fn classic_row(&mut self, client: u32, y: usize, out: &mut [u32; CLASSIC_W]);
    /// Scanout: PIXELS pixels, then TAIL_WORDS words.
    fn scanout(&mut self) -> &mut [u32];
    /// Read the committed scanout row (the front buffer on page-flipped boards).
    fn scanout_row(&mut self, y: usize) -> &[u32] {
        &self.scanout()[y * W as usize..(y + 1) * W as usize]
    }
    /// A wrapping counter and its rate.
    fn ticks(&mut self) -> u32;
    fn ticks_per_ms(&mut self) -> u32;
    /// Copy rectangle `r` of the Open Runtime's surface `buf` (0 or 1;
    /// 720 x 1600, the same coordinates) to scanout.
    fn open_rows(&mut self, _buf: usize, _r: Rect) {}
    /// Record whether Open Runtime surface `buf` was written directly in DRAM
    /// by GPU DMA (skipping CPU cache clean before hardware A2D blit).
    fn set_open_gpu_dma(&mut self, _buf: usize, _gpu_dma: bool) {}
    /// Optional hardware 2D blit of rectangle `r` from Open surface `buf`
    /// directly to scanout. Returns true if handled; false falls back to CPU.
    fn blit_open(&mut self, _buf: usize, _r: Rect) -> bool {
        false
    }
    /// Rows y0..y1 of scanout were written: write them back to memory, where
    /// the display engine reads them (scanout is mapped cached).
    fn clean(&mut self, _y0: u32, _y1: u32) {}
    /// The system font's columns for a character (src/glyphs.h), if it has one.
    fn glyph(&self, _c: u8) -> Option<[u8; 5]> {
        None
    }
    /// The board can show the Open Runtime's surface as a hardware layer
    /// over scanout (planes.rs). Without one, its rows are copied.
    fn has_open_layer(&mut self) -> bool {
        false
    }
    /// Show the Open Runtime's surface `buf` on rows `rows` of the screen as
    /// that layer (Some), or stop showing it (None). With the layer on
    /// already, only its surface changes: called at the end of a frame.
    /// False: it did not happen.
    fn open_layer(&mut self, _rows: Option<Rect>, _buf: usize) -> bool {
        false
    }
    /// Whether `open_layer` stages shadow registers latched atomically on the
    /// next VSync by `scanout_commit` (Fogona MDSS DPU) rather than taking
    /// effect immediately after `frame_done` (Moto DISP_OVL0).
    fn open_layer_shadow_latched(&self) -> bool {
        false
    }
    /// Whether the hardware overlay stage (`DMA0`) alpha-blends transparent ARGB8888
    /// `SCANOUT` over full-screen `VIG0` (`OPEN_SURFACE[0/1]` rows `0..1600`).
    fn open_layer_alpha(&self) -> bool {
        false
    }
    /// Inform hardware overlay pipe (`DMA0`) how many rows from row 0 it should scan (`BAND_H..=H`).
    fn set_overlay_height(&mut self, _h: u32) {}
    /// Active overlay height in rows (`0` unless dual-pipe alpha overlay is active).
    fn overlay_height(&self) -> u32 {
        0
    }
    /// Rectangle `r` of the Open Runtime's surface `buf` (mapped cached) back
    /// to memory, where the layer reads it.
    fn clean_open(&mut self, _buf: usize, _r: Rect) {}
    /// Signal the end of the display engine's next frame (`frame_done`), or
    /// stop: asked for only while a surface waits to be shown.
    fn want_frame_done(&mut self, _on: bool) {}
    /// Set panel backlight brightness (0..=100 percent; 0 turns backlight off).
    fn set_brightness(&mut self, _percent: u8) {}
    /// The Open Runtime's surface `buf` (720 x 1600, the screen's coordinates) as Display may
    /// read it, on a board that maps it so (read-only, cached): the band and the liquid are then
    /// composed over its pixels in Display's own memory and each row written to scanout once,
    /// never read back (scanout is device memory on the Moto G Play: every read is a bus
    /// transaction). None: they are painted in scanout over a copy of the rows, as before.
    fn open_surface(&mut self, _buf: usize) -> Option<&[u32]> {
        None
    }
    /// Like `open_surface`, but scopes any read-only CPU cache invalidation to rows `y0..y1`
    /// when `gpu_dma[buf]` is active (avoiding 4.6 MiB invalidation for a 72-row `band_ink` read).
    fn open_surface_rows(&mut self, buf: usize, _y0: u32, _y1: u32) -> Option<&[u32]> {
        self.open_surface(buf)
    }
    /// Write `px` into scanout's row `y` from column `x0` on (one store a pixel, in order: scanout
    /// may be device memory, where every access must be aligned to its own size).
    fn put_row(&mut self, y: u32, x0: u32, px: &[u32]) {
        let at = (y * W + x0) as usize;
        if let Some(d) = self.scanout().get_mut(at..at + px.len()) {
            blit::copy(d, px);
        }
    }
    /// Whether hardware scanout uses page-flipped double buffering (`true` = Fogona MDSS).
    fn scanout_double_buffered(&self) -> bool {
        false
    }
    /// Whether the back scanout buffer is free to accept new pixels right now.
    fn scanout_ready(&self) -> bool {
        true
    }
    /// Both planes can be armed by the same commit.
    fn scanout_pair_ready(&self) -> bool {
        self.scanout_ready()
    }
    /// Block briefly until any pending scanout flip completes (only for synchronous clear/classic).
    fn wait_scanout_ready(&mut self) {}
    /// Poll whether a double-buffered `VIG0` hardware flip just latched at VSync
    /// before the `FRAME_SIGNAL` IRQ ran, allowing `frame_done` to retire early cleanly.
    fn scanout_poll_hw(&mut self) -> bool {
        false
    }
    /// Complete an overdue double-buffered scanout flip if VSync IRQ was delayed.
    fn scanout_poll_late(&mut self) -> bool {
        false
    }
    /// Record rectangle `r` as freshly overwritten in the current back scanout buffer.
    fn scanout_wrote(&mut self, _r: Rect) {}
    /// Replaced every pixel of the active alpha plane, including transparent
    /// pixels. No old rows need copying or clearing at commit.
    fn scanout_replaced_overlay(&mut self, height: u32) {
        self.scanout_wrote(Rect::new(0, 0, W, height));
    }
    /// Sync any remaining stale regions from front -> back and arm MDSS VSync flip.
    fn scanout_commit(&mut self) {}
    /// Bring the back buffer up to the front one wherever it is stale, before what is drawn
    /// over it reads it back (the band's ink, the liquid pouring over what is shown): what the
    /// commit would copy anyway, copied before rather than after.
    fn scanout_sync_back(&mut self) {}
    /// The emulator's frame doorbell is wired (QEMU's second UART, armed by
    /// the host for this boot: docs/design/doorbell-frame-signaling.md). Only
    /// then is `ring_doorbell` called, and only then is `BELL_MAGIC` published.
    fn doorbell_armed(&self) -> bool {
        false
    }
    /// Tell the host the viewer's record changed (one byte to the doorbell).
    /// Called only when the host had caught up and may be asleep; never spins.
    fn ring_doorbell(&mut self) {}
}

/// The panel's scan line, as a board reads it (server.rs `Board::scan_line`): the line now and
/// the lines a frame (blanking included). None: no beam to race (QEMU, or a board whose line
/// counter is not mapped), and rows are written whenever they are asked for, as before.
pub type Beam<H> = fn(&mut H) -> Option<(u32, u32)>;

/// Rows ahead of the scan line the display engine has fetched already (runtime/open/scanout.rs
/// MARGIN), and how far ahead of it, past those, a write that outruns it starts.
pub const BEAM_MARGIN: u32 = 32;
const BEAM_LEAD: u32 = 16;
/// (9 Dec, night, the owner: "text zigzags when scrolling fast") what the beam did to writes, counted for
/// the phone's status page (words 445-447): writes in the beam's order with no beam to read, waits for the
/// beam to leave rows that ran out (those rows written under it: a tear), and prints let go while the beam
/// was on their rows (server.rs `beam_fits`).
pub static BEAM_NONE: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
pub static BEAM_LATE: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
pub static BEAM_FORCED: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
fn count(c: &core::sync::atomic::AtomicU32) {
    c.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
}

/// A write never waits longer than this for the beam to leave the rows it was on.
const BEAM_WAIT_MS: u32 = 2;

/// The line from which rows y0..y1 may be written top down behind the beam (scanout.rs
/// `leave_line`): it leaves them before the writer, five times its speed, catches it up.
pub fn leave_line(y0: u32, y1: u32) -> u32 {
    y1 - (y1 - y0) * 3 / 20
}

/// Rows y0..y1 may be written top down now with the panel never showing a row of them half
/// changed: the beam is above them (the writer outruns it) or past their leave line.
pub fn beam_clear(line: u32, y0: u32, y1: u32) -> bool {
    y0 >= y1 || line >= leave_line(y0, y1) || line + BEAM_MARGIN < y0
}

/// Rows y0..y1 written top down from now, the beam on `line` of `lines` a frame (`line_ns` each),
/// the writer needing a lead of `need` ns on a beam that set out from y0 with it never to be
/// caught up (`beam_need`): None, they reach the panel whole in one frame if written now; else
/// how long to wait (ns) for a moment they would. Either the beam reaches y0 next far enough
/// behind the writer (above them, or gone round past them: what it scans next frame is all new),
/// or, while it is on them, once it has left their last row. A write no moment could keep ahead
/// of is let go as soon as the beam is off its rows (it catches the writer up at worst, never a
/// row the writer is on).
pub fn beam_fit(line: u32, lines: u32, line_ns: u64, y0: u32, y1: u32, need: u64) -> Option<u64> {
    if y0 >= y1 {
        return None;
    }
    let lines = lines.max(y1 + BEAM_MARGIN + 1);
    let line = line % lines;
    let fits = |d: u32| d as u64 * line_ns >= BEAM_MARGIN as u64 * line_ns + need;
    let on = line < y1 && line + BEAM_MARGIN >= y0;
    if !on {
        // lines until it next reaches y0
        let d = if line < y0 { y0 - line } else { lines - line + y0 };
        if fits(d) {
            return None;
        }
    }
    // the best moment there is: the beam just past their last row
    if !fits(lines - y1 + y0) {
        return if on { Some((y1 - line) as u64 * line_ns) } else { None };
    }
    Some(if line < y1 { y1 - line } else { lines - line + y1 } as u64 * line_ns)
}

/// The lead (ns) a top-down writer of rows y0.. needs on a beam that sets out from y0 with it, never
/// to be caught up: row k (from y0) takes `cost(k)` ns to write, and the beam reaches it k lines in.
pub fn beam_need(line_ns: u64, mut cost: impl FnMut(u32) -> u64, rows: u32) -> u64 {
    let (mut t, mut need) = (0u64, 0u64);
    for k in 0..rows {
        t += cost(k);
        need = need.max(t.saturating_sub(k as u64 * line_ns));
    }
    need
}

/// The order to write rows y0..y1 in with the beam at `line` (the rows it has just passed
/// painted, never the rows it is about to scan): top down at once when it is clear of them;
/// else first the rows ahead of it from past its margin (outrun: on the screen this frame),
/// then the rows it has passed (on the screen next frame), and last the rows it was on, once it
/// has left them. Each run is top down; empty ones are (0, 0).
pub fn beam_runs(line: Option<u32>, y0: u32, y1: u32) -> [(u32, u32); 3] {
    match line {
        Some(l) if !beam_clear(l, y0, y1) => {
            let ahead = (l + BEAM_MARGIN + BEAM_LEAD).clamp(y0, y1);
            let passed = l.clamp(y0, y1);
            [(ahead, y1), (y0, passed), (passed, ahead)]
        }
        _ => [(y0, y1), (0, 0), (0, 0)],
    }
}

/// Wait (at most BEAM_WAIT_MS) until the beam has left rows y0..y1: past y1, or round to the
/// top of the next frame above y0.
pub fn beam_leave<H: Hardware>(hw: &mut H, beam: Beam<H>, y0: u32, y1: u32) {
    let (t0, per) = (hw.ticks(), hw.ticks_per_ms().max(1));
    loop {
        let Some((line, _)) = beam(hw) else { return };
        if line >= y1 || line + BEAM_MARGIN < y0 {
            return;
        }
        if hw.ticks().wrapping_sub(t0) >= BEAM_WAIT_MS * per {
            count(&BEAM_LATE);
            return;
        }
    }
}

/// Rows y0..y1 by `write(hw, a, b)` (rows a..b, top down) in the beam's order (`beam_runs`).
pub fn beam_write<H: Hardware>(hw: &mut H, beam: Beam<H>, y0: u32, y1: u32, mut write: impl FnMut(&mut H, u32, u32)) {
    let line = beam(hw).map(|(l, _)| l);
    if line.is_none() {
        count(&BEAM_NONE);
    }
    let runs = beam_runs(line, y0, y1);
    for (k, &(a, b)) in runs.iter().enumerate() {
        if a >= b {
            continue;
        }
        if k == 2 {
            beam_leave(hw, beam, a, b);
        }
        write(hw, a, b);
    }
}

/// No beam: the board cannot read one.
pub fn no_beam<H: Hardware>(_: &mut H) -> Option<(u32, u32)> {
    None
}

/// What the Open Runtime may draw into: its back surface, and whether
/// Display reads it in no way now (false: the frame before waits for the
/// end of the panel's frame; ask again). `layer`: the front surface is the
/// hardware layer (the runtime need not wait for the beam before SHOW).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Back {
    pub buf: usize,
    pub ready: bool,
    pub layer: bool,
}

/// A surface handed over with the layer on waits this many counter ticks
/// per millisecond (two frames) at most for the end of the panel's frame:
/// without it (no interrupt), it is shown at the next request anyway.
pub const FLIP_LATE_MS: u32 = 34;

/// The Open Runtime's rows are copied and cleaned to memory this many at a
/// time: it checked the beam just before it asked (runtime/open/scanout.rs),
/// and each band must reach DRAM well ahead of the panel.
pub const OPEN_BAND: u32 = 16;

pub struct Compositor {
    pub scene: Scene,
    pub budget: Budget,
    /// The rows the Open Runtime's surface is shown on as a hardware layer
    /// (planes.rs), or None: its rows are copied into scanout.
    pub layer: Option<Rect>,
    layer_client: u32,
    /// Compositions that cleaned the surface for the layer instead of
    /// copying it.
    pub layer_frames: u32,
    /// The Open Runtime's surface with its latest frame shown (copied, or on
    /// the layer); None until it hands one over.
    pub front: Option<usize>,
    /// A surface handed over while the layer shows `front`, and the counter
    /// when it was: shown at the end of the panel's frame.
    pub pending: Option<(usize, u32)>,
    /// A staged app flip that must latch with the matching Agent mask.
    /// Its flip deadline starts only once both planes can be armed.
    pub pair_overlay: bool,
    /// Surfaces put on the layer at the end of a frame, and those put on it
    /// late, without the end-of-frame signal (FLIP_LATE_MS).
    pub flips: u32,
    pub late_flips: u32,
    /// The client's rows under the band changed and wait for the band to be printed over
    /// them (`recopy_top`, then the band, at once: never one without the other).
    pub top_wanted: bool,
    /// Overlay rows that must be recomposed on app damage, without changing touch ownership.
    pub top_rows: u32,
    /// The agent's liquid edge round the screen (how far in from the top, the right, the foot
    /// and the left, device px, as it stands and as it was printed): the composition never
    /// copies the app's pixels bare there; it leaves them to the overlay's print (`ring_left`),
    /// which gives them back under it.
    pub ring: [u32; 4],
    pub ring_left: bool,
    /// Rows and columns the system draws over the app (the power key's droplet, as it stands
    /// and as it was last printed): the composition never copies the app's pixels there bare,
    /// even for an instant (the panel would show the app without the liquid over it: the owner,
    /// 3 December, "the screen flashes and glitches as if broken"); it leaves them to the
    /// overlay's print (`overlay_left`), which gives them back with the liquid over them in one
    /// write.
    pub overlay: Rect,
    pub overlay_wanted: bool,
    /// What of the app's frames the composition left to the overlay's print since its last.
    pub overlay_left: Rect,
    /// Deferred layer->scanout copy when transitioning off zero-copy while `DMA0` flip is in flight.
    uncover_copy: Option<(usize, Rect)>,
}

impl Compositor {
    pub const fn new() -> Compositor {
        Compositor {
            scene: Scene::new(),
            budget: Budget::new(),
            layer: None,
            layer_client: 0,
            layer_frames: 0,
            front: None,
            pending: None,
            pair_overlay: false,
            flips: 0,
            late_flips: 0,
            top_wanted: false,
            top_rows: 0,
            ring: [0; 4],
            ring_left: false,
            overlay: Rect::new(0, 0, 0, 0),
            overlay_wanted: false,
            overlay_left: Rect::new(0, 0, 0, 0),
            uncover_copy: None,
        }
    }

    /// Complete any deferred layer->scanout background copy once `hw.scanout_ready()` becomes true.
    pub fn flush_uncover_copy(&mut self, hw: &mut impl Hardware) {
        if !hw.scanout_ready() {
            return;
        }
        if let Some((buf, rows)) = self.uncover_copy.take() {
            let t0 = hw.ticks();
            copy_open(hw, buf, rows);
            hw.scanout_wrote(rows);
            self.record(hw, t0, rows.area(), rows.y0, rows.y1, false);
        }
    }

    /// The surface the Open Runtime may draw into (the one Display neither
    /// copies from nor shows), and whether it may now.
    pub fn back(&self) -> Back {
        let shown = self.pending.map(|(b, _)| b).or(self.front).unwrap_or(1);
        Back { buf: 1 - shown, ready: self.pending.is_none(), layer: self.layer.is_some() }
    }

    /// The Open Runtime handed over surface `buf` with its next frame.
    fn hand_over(&mut self, hw: &mut impl Hardware, buf: usize) {
        match self.layer {
            // On the layer at the end of the panel's frame; the layer reads
            // the front surface until then.
            Some(_) if self.front != Some(buf) => {
                self.pending = Some((buf, hw.ticks()));
                if !hw.open_layer_shadow_latched() {
                    hw.want_frame_done(true);
                }
            }
            // Copied (or a client that drew into the surface on the layer).
            _ => {
                self.front = Some(buf);
                if self.pending.take().is_some() && !hw.open_layer_shadow_latched() {
                    hw.want_frame_done(false);
                }
            }
        }
    }

    /// The display engine finished reading a frame (its interrupt), or
    /// `late`: a surface waited FLIP_LATE_MS without one. The surface handed
    /// over goes on the layer now and the old front is the runtime's again.
    /// True if one did.
    pub fn frame_done(&mut self, hw: &mut impl Hardware, late: bool) -> bool {
        let hw_vblank = late && hw.scanout_poll_hw();
        if late && !hw_vblank && hw.scanout_poll_late() {
            self.flips = self.flips.wrapping_add(1);
            self.late_flips = self.late_flips.wrapping_add(1);
        }
        if self.pair_overlay {
            return false;
        }
        let Some((buf, since)) = self.pending else { return false };
        if late && !hw_vblank && hw.ticks().wrapping_sub(since) < FLIP_LATE_MS * hw.ticks_per_ms() {
            return false;
        }
        self.pending = None;
        if let Some(r) = self.layer {
            if !hw.open_layer_shadow_latched() {
                hw.open_layer(Some(r), buf);
            }
        }
        if !hw.open_layer_shadow_latched() {
            hw.want_frame_done(false);
        }
        self.front = Some(buf);
        self.flips = self.flips.wrapping_add(1);
        if late && !hw_vblank {
            self.late_flips = self.late_flips.wrapping_add(1);
        }
        true
    }

    /// Turn the hardware layer on or off as the scene now allows
    /// (planes::open_layer_rows for the Open Runtime, `open`; 0 when the
    /// caller knows it is not in front: the layer goes). Before
    /// anything is drawn for a change of scene: off before a built-in app,
    /// the lock screen or the pad is drawn in scanout under it, and on only
    /// once what the panel will read of the surface is in memory.
    pub fn sync_layer(&mut self, hw: &mut impl Hardware, open: u32) {
        let shown = self.front.is_some() || self.pending.is_some();
        // With the band over the client's pixels its rows are composed in scanout (the client's
        // top with the band printed over it) and the layer shows the rest; while the agent's
        // liquid lies over the client's rows there is no layer (the liquid is printed in scanout
        // over the client's pixels: a layer over scanout would hide it).
        let alpha = hw.open_layer_alpha();
        let blocking_overlay = !alpha && (!self.overlay.is_empty() || self.ring != [0; 4]);
        let want = if hw.has_open_layer() && shown && !blocking_overlay {
            planes::open_layer_rows(&self.scene, open)
                .map(|r| if self.scene.under() && !alpha { Rect::new(r.x0, r.y0.max(self.scene.band_rows()), r.x1, r.y1) } else { r })
                .filter(|r| !r.is_empty())
        } else {
            None
        };
        if want == self.layer {
            return;
        }
        if let Some(old) = self.layer.take() {
            hw.open_layer(None, 0);
            // A surface waiting for the end of the frame is the latest: it is
            // what is copied now, and the runtime may draw into the other.
            if let Some((buf, _)) = self.pending.take() {
                if !hw.open_layer_shadow_latched() {
                    hw.want_frame_done(false);
                }
                self.front = Some(buf);
            }
            // Scanout under the layer was not kept up: it holds whatever was
            // drawn there before (the lock screen, another app). While the
            // client is still in front and the screen on, its rows get what
            // the layer showed an instant ago, from its surface, so scanout
            // is what the copy would have left. Also when system UI is about
            // to cover them: a prompt over an app draws only its box, and
            // around it the panel shows scanout.
            let rows = old.intersect(&self.scene.client_rows());
            let still = want.is_none() && self.scene.front() == self.layer_client && self.scene.is_on() && !rows.is_empty();
            if let (true, Some(buf)) = (still, self.front) {
                hw.wait_scanout_ready();
                if hw.open_layer_shadow_latched() && !hw.scanout_ready() {
                    self.uncover_copy = Some((buf, rows));
                } else {
                    self.uncover_copy = None;
                    let t0 = hw.ticks();
                    copy_open(hw, buf, rows);
                    hw.scanout_wrote(rows);
                    self.record(hw, t0, rows.area(), rows.y0, rows.y1, false);
                }
            }
        }
        if let (Some(r), Some(buf)) = (want, self.front) {
            self.uncover_copy = None;
            hw.clean_open(buf, r);
            if hw.open_layer(Some(r), buf) {
                self.layer = Some(r);
                self.layer_client = open;
                self.scene.damage.clear();
            }
        }
    }

    /// Built-in app `client` (in front: Runtime forwards a present from no
    /// other, runtime/process.rs) changed rows first..end of its surface.
    // (never inlined: its two rows, 3.8 KB, would be in the frame of whatever took it in, Display's
    // serve loop, and so under every other path on Display's stack)
    #[inline(never)]
    pub fn present_classic(&mut self, hw: &mut impl Hardware, client: u32, first: u32, end: u32) -> Result<Rect, Refusal> {
        self.present_classic_with(hw, client, first, end, |_, _| false)
    }

    /// Compose a classic app with system-owned pixels written into each expanded row
    /// before scanout. The callback reports whether it changed the reusable source row.
    #[inline(never)]
    pub fn present_classic_with(&mut self, hw: &mut impl Hardware, client: u32, first: u32, end: u32,
        mut system_row: impl FnMut(u32, &mut [u32]) -> bool) -> Result<Rect, Refusal> {
        // A built-in app repaints itself when it comes to the front, so the
        // rows it did not name stay as they are.
        if self.scene.front() != client || self.scene.scale() != (CLASSIC_SX, CLASSIC_SY) {
            self.scene.set_front(client, CLASSIC_SX, CLASSIC_SY)?;
            self.scene.damage.clear();
        }
        // The Open Runtime's layer goes before the app's rows are drawn under it.
        if self.layer.take().is_some() {
            hw.open_layer(None, 0);
            if let Some((buf, _)) = self.pending.take() {
                if !hw.open_layer_shadow_latched() {
                    hw.want_frame_done(false);
                }
                self.front = Some(buf);
            }
        }
        self.uncover_copy = None;
        let shown = self.scene.submit(client, Rect::new(0, first, CLASSIC_W as u32, end))?;
        hw.wait_scanout_ready();
        let t0 = hw.ticks();
        let sy = CLASSIC_SY;
        let allowed = self.scene.client_region();
        let mut src = [0u32; CLASSIC_W];
        let mut line = [0u32; W as usize];
        let mut pixels = 0;
        for i in 0..self.scene.damage.len() {
            let r = self.scene.damage.rect(i).intersect(&allowed);
            // The surface row on screen row y, and how many more screen
            // rows show it.
            let (mut row, mut left) = (r.y0 / sy, 0);
            let mut masked = false;
            for y in r.y0..r.y1 {
                if left == 0 {
                    hw.classic_row(client, row as usize, &mut src);
                    blit::widen3(&mut line, &src);
                    left = (row + 1) * sy - y;
                    row += 1;
                } else if masked {
                    blit::widen3(&mut line, &src);
                }
                left -= 1;
                masked = system_row(y, &mut line);
                draw(hw, y, r.x0, r.x1, &line);
            }
            hw.scanout_wrote(r);
            pixels += r.area();
        }
        self.scene.damage.clear();
        self.finish(hw, t0, pixels, shown.y0, shown.y1);
        Ok(shown)
    }

    /// The Open Runtime (`client`, with its full-size surfaces) drew a frame
    /// into surface `buf`, of which `r` changed, and hands it over (whether
    /// or not anything of it may be shown now: it is the latest, and the
    /// rows come from it when they may). Who is in front is not the client's
    /// to say: `scene.set_front` is called for it when Runtime has put it
    /// there (server.rs).
    pub fn present_open<H: Hardware>(&mut self, hw: &mut H, client: u32, r: Rect, buf: usize) -> Result<Rect, Refusal> {
        self.present_open_with(hw, client, r, buf, no_beam::<H>)
    }

    /// The same, its rows written in the order of the panel's beam (`beam_write`).
    pub fn present_open_with<H: Hardware>(&mut self, hw: &mut H, client: u32, r: Rect, buf: usize, beam: Beam<H>) -> Result<Rect, Refusal> {
        if buf > 1 {
            return Err(Refusal::Invalid);
        }
        if client == 0 || self.scene.front() != client {
            self.hand_over(hw, buf);
            return Err(Refusal::NotFront);
        }
        if self.scene.scale() != (1, 1) {
            return Err(Refusal::Invalid);
        }
        self.hand_over(hw, buf);
        let shown = self.scene.submit(client, r)?;
        self.sync_layer(hw, client);
        self.compose_open_with(hw, beam);
        Ok(shown)
    }

    /// Draw every damaged client row from the Open Runtime's front surface
    /// (never a system row: each rectangle is cut to the client's region
    /// first). With the layer on, the rows of the surface waiting to go on
    /// it are cleaned to memory instead.
    pub fn compose_open<H: Hardware>(&mut self, hw: &mut H) {
        self.compose_open_with(hw, no_beam::<H>)
    }

    /// The same, each rectangle's rows written in the order of the panel's beam.
    pub fn compose_open_with<H: Hardware>(&mut self, hw: &mut H, beam: Beam<H>) {
        let Some(buf) = self.pending.map(|(b, _)| b).or(self.front) else {
            // Nothing handed over yet: scanout keeps what it shows.
            self.scene.damage.clear();
            return;
        };
        let allowed = self.scene.client_region();
        // The layer shows the surface itself: its changed rows need only
        // reach memory (Display's clean), and scanout is not written, so
        // `DMA0` (`!hw.scanout_ready()`) never blocks `OpenRT` updates.
        let layer = self.layer.filter(|l| *l == allowed);
        if layer.is_none() && !hw.scanout_ready() {
            return;
        }
        let beam = if hw.scanout_double_buffered() { no_beam::<H> } else { beam };
        let t0 = hw.ticks();
        let (mut pixels, mut lo, mut hi) = (0, H, 0);
        // Damage under the protected band changes its adaptive ink even when the app is
        // shown directly by an alpha-blended hardware layer. Keep cleaning the layer's
        // whole damaged rectangle, while asking the overlay to repaint in the same draw.
        let under = self.scene.under();
        let band = self.scene.band_rows().max(self.top_rows);
        let f = self.ring;
        let inner = Rect::new(f[3], f[0], W - f[1], H - f[2]);
        for i in 0..self.scene.damage.len() {
            let mut r = self.scene.damage.rect(i).intersect(&allowed);
            if under && r.y0 < band {
                self.top_wanted |= !r.is_empty();
                if layer.is_none() {
                    r = r.intersect(&Rect::new(0, band, W, H));
                }
            }
            if f != [0; 4] && layer.is_none() {
                let c = r.intersect(&inner);
                if c != r {
                    self.ring_left = true;
                    self.overlay_wanted = true;
                }
                r = c;
            }
            if r.is_empty() {
                continue;
            }
            if layer.is_some() {
                hw.clean_open(buf, r);
                pixels += r.area();
                continue;
            }
            // under the liquid nothing is copied: the overlay's print gives those pixels back
            // with the liquid over them, in one write, straight after (never the app bare)
            let mid = r.intersect(&self.overlay);
            if !mid.is_empty() {
                self.overlay_wanted = true;
                self.overlay_left = self.overlay_left.bound(&mid);
                let parts = [
                    Rect::new(r.x0, r.y0, r.x1, mid.y0),
                    Rect::new(r.x0, mid.y1, r.x1, r.y1),
                    Rect::new(r.x0, mid.y0, mid.x0, mid.y1),
                    Rect::new(mid.x1, mid.y0, r.x1, mid.y1),
                ];
                for part in parts {
                    if !part.is_empty() {
                        copy_beamed(hw, beam, buf, part);
                        hw.scanout_wrote(part);
                    }
                }
            } else {
                copy_beamed(hw, beam, buf, r);
                hw.scanout_wrote(r);
            }
            pixels += r.area();
            lo = lo.min(r.y0);
            hi = hi.max(r.y1);
        }
        self.scene.damage.clear();
        if let Some(l) = layer {
            if hw.open_layer_shadow_latched() {
                hw.open_layer(Some(l), buf);
            }
            self.layer_frames = self.layer_frames.wrapping_add(1);
        }
        // Cleaned band by band above.
        self.record(hw, t0, pixels, lo, hi, false);
    }

    /// The app's own pixels on rows `0..rows` again, from its surface (the band is drawn
    /// over them anew: what was drawn there before must not show through twice).
    pub fn recopy_top(&mut self, hw: &mut impl Hardware, rows: u32) -> bool {
        let Some(buf) = self.pending.map(|(b, _)| b).or(self.front) else { return false };
        let r = Rect::new(0, 0, W, rows.min(H));
        let t0 = hw.ticks();
        // by the processor, never the GPU's copy: the band is printed over these rows by the
        // processor right after, reading what is under it
        copy_rows(hw, buf, r);
        hw.scanout_wrote(r);
        self.top_wanted = false;
        self.finish(hw, t0, r.area(), 0, r.y1);
        true
    }

    /// There is a surface of the app's to give rows back from.
    pub fn has_surface(&self) -> bool {
        self.pending.is_some() || self.front.is_some()
    }

    /// The surface the app's latest frame is in (what is given back from).
    pub fn shown_buf(&self) -> Option<usize> {
        self.pending.map(|(b, _)| b).or(self.front)
    }

    /// A print of the system's own that wrote `pixels` of rows y0..y1 from counter reading t0,
    /// its rows cleaned as it went: recorded against the frame budget (and the viewer told).
    pub fn noted(&mut self, hw: &mut impl Hardware, t0: u32, pixels: u64, y0: u32, y1: u32) {
        self.record(hw, t0, pixels, y0, y1, false);
    }

    /// The app's own pixels in `r` again, by the processor (the droplet is drawn over them).
    pub fn recopy(&mut self, hw: &mut impl Hardware, r: Rect) -> bool {
        let Some(buf) = self.pending.map(|(b, _)| b).or(self.front) else { return false };
        let r = r.intersect(&SCREEN);
        if r.is_empty() {
            return false;
        }
        copy_rows(hw, buf, r);
        hw.scanout_wrote(r);
        true
    }

    /// The system's own drawing: `r` filled with `color`, where it is the
    /// system's to draw (the band, or anywhere while the screen is covered).
    pub fn system_fill(&mut self, hw: &mut impl Hardware, r: Rect, color: u32) -> Rect {
        let r = self.scene.system_rect(r);
        if !r.is_empty() {
            hw.wait_scanout_ready();
            let t0 = hw.ticks();
            for y in r.y0..r.y1 {
                if let Some(d) = hw.scanout().get_mut((y * W + r.x0) as usize..(y * W + r.x1) as usize) {
                    blit::fill(d, color);
                }
            }
            hw.scanout_wrote(r);
            self.finish(hw, t0, r.area(), r.y0, r.y1);
        }
        r
    }

    /// The screen goes dark (the phone sleeps or wakes: the app in front
    /// draws again when it is shown).
    pub fn clear(&mut self, hw: &mut impl Hardware) {
        if self.layer.take().is_some() {
            hw.open_layer(None, 0);
            if let Some((buf, _)) = self.pending.take() {
                if !hw.open_layer_shadow_latched() {
                    hw.want_frame_done(false);
                }
                self.front = Some(buf);
            }
        }
        self.uncover_copy = None;
        hw.wait_scanout_ready();
        let t0 = hw.ticks();
        if let Some(d) = hw.scanout().get_mut(..PIXELS) {
            blit::fill(d, 0);
        }
        hw.scanout_wrote(SCREEN);
        self.scene.damage.clear();
        self.finish(hw, t0, SCREEN.area(), 0, H);
    }

    /// A composition that began at counter reading t0 wrote `pixels` of
    /// rows y0..y1: clean them, tell the viewer, and record the cost.
    pub fn finish(&mut self, hw: &mut impl Hardware, t0: u32, pixels: u64, y0: u32, y1: u32) {
        self.record(hw, t0, pixels, y0, y1, true);
    }

    pub fn record(&mut self, hw: &mut impl Hardware, t0: u32, pixels: u64, y0: u32, y1: u32, clean: bool) {
        if y0 < y1 {
            if clean {
                hw.clean(y0, y1.min(H));
            }
            let armed = hw.doorbell_armed();
            let ring = hw.scanout().get_mut(PIXELS..).is_some_and(|tail| {
                publish_bell(tail, armed);
                let old = mark_dirty(tail, y0, y1);
                armed && old.is_some_and(|old| host_caught_up(tail, old))
            });
            if ring {
                hw.ring_doorbell();
            }
        }
        let (t1, rate) = (hw.ticks(), hw.ticks_per_ms());
        self.budget.record(t0, t1, rate, pixels);
        let words = self.budget.words();
        if let Some(stats) = hw.scanout().get_mut(PIXELS + STATS_AT..PIXELS + STATS_AT + STATS_WORDS) {
            // The magic last: a reader that sees it sees a whole record.
            for (i, d) in stats.iter_mut().enumerate().skip(1) {
                unsafe { core::ptr::write_volatile(d, words[i % STATS_WORDS]) };
            }
            if let Some(d) = stats.first_mut() {
                unsafe { core::ptr::write_volatile(d, words[0]) };
            }
        }
    }
}

/// Rectangle `r` of the Open Runtime's surface `buf` into scanout, its rows in the beam's order.
fn copy_beamed<H: Hardware>(hw: &mut H, beam: Beam<H>, buf: usize, r: Rect) {
    beam_write(hw, beam, r.y0, r.y1, |hw, a, b| copy_open(hw, buf, Rect::new(r.x0, a, r.x1, b)));
}

/// Rectangle `r` of the Open Runtime's surface `buf` into scanout and to
/// memory, OPEN_BAND rows at a time.
fn copy_open(hw: &mut impl Hardware, buf: usize, r: Rect) {
    if hw.blit_open(buf, r) {
        return;
    }
    copy_rows(hw, buf, r);
}

/// The same by the processor, OPEN_BAND rows at a time.
fn copy_rows(hw: &mut impl Hardware, buf: usize, r: Rect) {
    let mut y = r.y0;
    while y < r.y1 {
        let end = (y + OPEN_BAND).min(r.y1);
        hw.open_rows(buf, Rect::new(r.x0, y, r.x1, end));
        hw.clean(y, end);
        y = end;
    }
}

/// Columns x0..x1 of screen row `y`, from a row of 720 pixels.
fn draw(hw: &mut impl Hardware, y: u32, x0: u32, x1: u32, row: &[u32]) {
    let at = (y * W) as usize;
    if let (Some(d), Some(s)) = (hw.scanout().get_mut(at + x0 as usize..at + x1 as usize), row.get(x0 as usize..x1 as usize)) {
        blit::copy(d, s);
    }
}

/// Tell the QEMU viewer rows y0..y1 changed, merged with any it has not
/// copied yet. The viewer reads these words while they are written, so they
/// are written in this order and the sequence number last. The sequence
/// number before the bump, if the record was written.
fn mark_dirty(tail: &mut [u32], y0: u32, y1: u32) -> Option<u32> {
    if tail.len() < 5 {
        return None;
    }
    let dirty = tail.as_mut_ptr();
    unsafe {
        let (seq, seen) = (dirty.add(3).read_volatile(), dirty.add(4).read_volatile());
        let (mut a, mut b) = (y0, y1);
        if dirty.read_volatile() == DIRTY_MAGIC && seen != seq {
            a = a.min(dirty.add(1).read_volatile());
            b = b.max(dirty.add(2).read_volatile());
        }
        dirty.add(1).write_volatile(a);
        dirty.add(2).write_volatile(b.min(H));
        dirty.write_volatile(DIRTY_MAGIC);
        core::sync::atomic::fence(core::sync::atomic::Ordering::Release);
        dirty.add(3).write_volatile(seq.wrapping_add(1));
        Some(seq)
    }
}

/// Whether the host had copied every frame before the bump from `old`: then
/// it may be asleep waiting for the doorbell, and must be rung. Otherwise a
/// ring is still outstanding (or the host is copying) and it will see the
/// new sequence number itself: at most one ring is ever in flight.
///
/// The guest half of the handshake (docs/design/doorbell-frame-signaling.md
/// §4): the sequence number is stored before `seen` is read again, across a
/// full barrier (StoreLoad). The host stores `seen`, fences and reads the
/// sequence number again, so either this read sees the host caught up and the
/// doorbell rings, or the host's read sees the bump: no commit is left
/// unannounced, whatever the interleaving.
fn host_caught_up(tail: &[u32], old: u32) -> bool {
    core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
    tail.get(4).is_some_and(|seen| unsafe { core::ptr::read_volatile(seen) } == old)
}

/// Say in tail words 5 and 6 whether the doorbell is armed, before the
/// sequence number that goes with it (written only when it changes).
fn publish_bell(tail: &mut [u32], armed: bool) {
    let (Some(&magic), Some(&protocol)) = (tail.get(BELL_AT), tail.get(BELL_AT + 1)) else {
        return;
    };
    let want = if armed { (BELL_MAGIC, BELL_PROTOCOL) } else { (0, 0) };
    if (magic, protocol) != want {
        let at = tail.as_mut_ptr();
        unsafe {
            at.add(BELL_AT + 1).write_volatile(want.1);
            at.add(BELL_AT).write_volatile(want.0);
        }
    }
}
