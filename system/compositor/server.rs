//! The Display process's requests, with the hardware behind `Board` (the
//! real one is services/display/process.rs; the host tests fake it): the
//! built-in apps' presents and the screen blanking that come through
//! Runtime's workers, and the Open Runtime's calls (runtime/protocol.rs
//! SCREEN_*).
//!
//! The Open Runtime draws into a surface of its own and says which rows
//! changed (SHOW); Display composes them below the band, never while system
//! UI covers the screen (scene.rs). The band, the lock screen, the passcode
//! pad and the prompts are drawn here (ui.rs) under the rules of trusted.rs.
//! Touches come to Display first (TOUCH): from Touch's interrupt ring on the
//! handset, from Touch itself when asked to sample. Each one is routed by
//! scene.rs; the Open Runtime is handed only those that land on its rows
//! while nothing covers them. The passcode is checked here, against
//! Storage's key block, through a window only Display and Storage share.
//!
//! What the trusted UI needs does not wait for the Open Runtime to call:
//! Display has a timer and Touch's signal of its own (process.rs), and on
//! each (`tick`, `touch_arrived`) it runs the idle lock, a slice of a
//! passcode check, and, while an overlay is up, reads the touches itself.
//! While one is up the Open Runtime is not woken for a touch and its state
//! word says no finger is down, so it learns neither where nor when a key
//! of the lock screen or the pad was pressed.
use super::display::{self, beam_write, Compositor, Hardware};
use super::scene::{Rect, Refusal, Route, H, W};
use super::trusted::{self, Ask, Info, Mode, State, Ui, Vault, BAND_H, TITLE};
use super::ui::{self, Pen};
use crate::protocol::*;

#[path = "../../services/storage/vfsproto.rs"]
pub mod vfsproto;
/// An owner's update, as its manifest says whose it is (`Display::ask_system`).
#[path = "../package-manager/ota.rs"]
mod ota;

/// The Open Runtime, as the scene and the badges know it.
pub const OPEN: u32 = OPEN_COMPONENT;
/// Runtime's workers call with this badge (supervisor.c `workers`).
pub const RUNTIME_BADGE: u32 = 3;
/// The Bluetooth service (component 23, AArch64): it asks for the pairing
/// prompt itself (runtime/protocol.rs BLUETOOTH_COMPONENT).
pub const BLUETOOTH: u32 = BLUETOOTH_COMPONENT;
/// What one slice of a passcode check may take, per call.
const SLICE_NS: u64 = 4_000_000;
/// A press on the band held this long goes Home.
const HOLD_NS: u64 = 1_000_000_000;
/// Short tap on the left/right voice ear (Pixel V10 AgentStatusControls, tuned for one-handed taps).
const VOICE_TAP_MAX_NS: u64 = 450_000_000;
const VOICE_TAP_DEBOUNCE_NS: u64 = 450_000_000;
const VOICE_TAP_SLOP_SQ: i32 = 48 * 48;
/// Display's own passes (`next_tick_ms`): while an overlay is up and touches
/// must be sampled (QEMU), while it is up with Touch's ring (its countdown,
/// its taps' arming), while a passcode is being checked, and while the top
/// voice glow is animating.
const COVERED_SAMPLE_MS: u32 = 16;
const COVERED_RING_MS: u32 = 250;
const FP_POLL_MS: u32 = 50;
const CHECKING_MS: u32 = 8;

const FP_MAGIC: u32 = 0x3130_5046;
const FP_CMD_IDENTIFY: u32 = 4;
const FP_OS_MATCH: u32 = 4;
const FP_OS_NOMATCH: u32 = 5;
const FP_OS_BAD_QUALITY: u32 = 6;
const FP_MAX_FAILURES: u32 = 5;

/// Snapshot of the Fingerprint service's read-only status page.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct FpState {
    pub magic: u32,
    pub enrolled_cnt: u32,
    pub op_kind: u32,
    pub op_status: u32,
    pub last_id: u32,
    pub event_seq: u32,
}
const VOICE_ANIM_MS: u32 = 50;
const ISLAND_ANIM_MS: u32 = 16;
/// A panel frame (60 Hz) until the beam says otherwise (Board::scan_line).
const FRAME_NS: u64 = 16_666_667;
/// Studio's question coming in (Faceplate os/interactions.js `systemAsk`): the OS's glide, a
/// critically damped spring of response 0.344 s (its ω, 2π / 0.344), at rest once (1 + ωt)e^(−ωt)
/// is under 1/2000 of the way (ωt 9.23, 0.505 s); its scrim black at 18 % (`--fp-scrim` in
/// Studio); drawn ASK_STRIP rows at a time.
const ASK_OMEGA: f32 = core::f32::consts::TAU / 0.344;
const ASK_REST: f32 = 9.23;
const ASK_SCRIM: f32 = 0.18;
/// The agent's liquid poured round the whole screen (edgeSpan scoop): off, the droplet alone.
const POUR_ROUND: bool = false;
/// (9 Dec, the owner: "pop-ups should ... ease out") answered, the question goes as a sheet goes
/// (Faceplate fp-sheet): back under the foot on the OS's closing glide, 0.32 s, critically damped.
const ASK_OUT_OMEGA: f32 = core::f32::consts::TAU / 0.32;
const ASK_STRIP: u32 = 16;
/// A paced print whose rows the beam is on waits for it this long at most, there and then;
/// longer, Display comes back when the beam will have left them (its timer).
const SPIN_NS: u64 = 500_000;
/// A closing waits at most two panel frames for the app under it to hand over a frame.
const CLOSE_WAIT_NS: u64 = 33_400_000;
/// The pour waits this long at most for the agent's page to be handed over once it is in front.
const PAGE_WAIT_NS: u64 = 250_000_000;
/// A finger that came down on the band over an app and goes down this far (px, more down than
/// sideways) is the app's from where it came down: Home pulls search from the very top edge
/// (the owner, 3 December: the top-edge pull "still buggy"; a pull begun on the band never
/// reached Home). Twenty px is Home's own slop for that pull, ten logical px.
const BAND_HANDOFF: i32 = 20;
/// After the pad or a question went, a computer on the cable still may not look or tap for this
/// long: the frames that held it are off the glass and out of the scanout buffers by then.
const USB_HOLD_NS: u64 = 250_000_000;
const SNAPSHOT_ANSWER_NS: u64 = 12_000_000_000;
const SNAPSHOT_READ_NS: u64 = 4_000_000_000;

#[derive(Clone, Copy, PartialEq, Eq)]
enum SnapshotState {
    Idle,
    Waiting,
    Approved,
    Declined,
}

struct Snapshot {
    id: u32,
    until: u64,
    state: SnapshotState,
    offset: usize,
    armed: bool,
    mode: Mode,
    front: u32,
    requester: u32,
    grant_prompt: bool,
}

/// Display-private, read/write pages allocated by the supervisor.
#[cfg(target_os = "none")]
const SNAPSHOT_RGB: usize = 0x0280_0000;

#[cfg(not(target_os = "none"))]
std::thread_local! {
    static SNAPSHOT_RGB: core::cell::RefCell<Vec<u8>> = core::cell::RefCell::new(vec![0; SNAPSHOT_BYTES]);
}

// Display has a single event loop. Host worlds run on separate test threads.
fn snapshot_rgb<R>(f: impl FnOnce(&mut [u8]) -> R) -> R {
    #[cfg(target_os = "none")]
    return f(unsafe { core::slice::from_raw_parts_mut(SNAPSHOT_RGB as *mut u8, SNAPSHOT_BYTES) });
    #[cfg(not(target_os = "none"))]
    return SNAPSHOT_RGB.with(|rgb| f(&mut rgb.borrow_mut()));
}

/// One multi-touch contact read from Touch's controller snapshot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TouchSlot {
    pub id: u8,
    pub x: i32,
    pub y: i32,
    pub ev: u8,
    pub p: u8,
    pub down: bool,
}

/// Primary single-touch state plus up to `TOUCH_SLOTS` concurrent contacts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TouchSample {
    pub x: i32,
    pub y: i32,
    pub down: bool,
    pub any_down: bool,
    pub primary_id: u8,
    pub count: usize,
    pub slots: [TouchSlot; TOUCH_SLOTS],
}

pub trait Board: Hardware {
    /// A monotonic clock.
    fn now_ns(&mut self) -> u64;
    /// The next report Touch put in its interrupt ring (handset), oldest first.
    fn ring_next(&mut self) -> Option<(i32, i32, bool)>;
    /// Same as `ring_next`, plus optional primary slot metadata (`0x80 | (slot_id & 0x0f)`).
    fn ring_next_meta(&mut self) -> Option<(i32, i32, bool, u8)> {
        self.ring_next().map(|(x, y, d)| (x, y, d, 0))
    }
    /// Same as `ring_next_meta`, plus hardware timestamp in monotonic ns (`0` if unavailable).
    fn ring_next_meta_ns(&mut self) -> Option<(i32, i32, bool, u8, u64)> {
        self.ring_next_meta().map(|(x, y, d, meta)| (x, y, d, meta, 0))
    }
    /// Next multi-touch snapshot Touch put in its interrupt ring (Fogona), oldest first.
    fn ring_mt_next(&mut self) -> Option<TouchSample> {
        None
    }
    /// Touch's interrupt ring is running.
    fn ring_live(&mut self) -> bool;
    /// A host input ring may be the authoritative contact source. Sample its events only;
    /// the separate legacy controller cannot report the state of a held host contact.
    fn touch_ring_authoritative(&mut self) -> bool { false }
    /// The controller's state now, from Touch: x, y, finger down.
    fn sample(&mut self) -> Option<(i32, i32, bool)>;
    /// Multi-touch controller snapshot (`TOUCH_SLOTS` max). Defaults to wrapping `sample()`.
    fn sample_multi(&mut self) -> Option<TouchSample> {
        let (x, y, down) = self.sample()?;
        let mut s = TouchSample {
            x,
            y,
            down,
            any_down: down,
            primary_id: 0,
            count: usize::from(down),
            slots: [TouchSlot::default(); TOUCH_SLOTS],
        };
        if down {
            s.slots[0] = TouchSlot { id: 0, x, y, ev: 2, p: 0, down: true };
        }
        Some(s)
    }
    /// The page Display shares with Storage for the key block's requests.
    fn key_window(&mut self) -> &mut [u8];
    /// Send Storage the request in the first `len` bytes of the window: its
    /// answer's code (OK, OFFLINE when there is no disk, ...).
    fn key_send(&mut self, len: usize) -> u32;
    /// Storage's answer to one of STORAGE_OWNER_OS's requests.
    fn owner_os(&mut self, _m: Message) -> Message {
        Message::error(DENIED)
    }
    /// PBKDF2 iterations for a new passcode on this device (kdf.rs
    /// `iterations_for` over a timed kdf::PROBE).
    fn kdf_iterations(&mut self) -> u32;
    /// The panel's scan line now and the lines it scans a frame (blanking included), where the
    /// board can read it (services/display/process.rs). Display then writes the rows the beam
    /// has just passed, never the rows it is about to scan; None: as before, whenever asked.
    fn scan_line(&mut self) -> Option<(u32, u32)> {
        None
    }
    /// What a computer on the cable may do from now on (protocol.rs USB_TAG and USB_*). Seen by
    /// the USB worker before anything Display draws after this returns.
    fn usb_access(&mut self, _word: u32) {}
    /// Latest read-only snapshot from the Fingerprint service (None if not mapped).
    fn fp_state(&mut self) -> Option<FpState> {
        None
    }
}

/// The panel's frames as Display knows them: from the beam where the board reads it, else on a
/// grid of 60 a second laid from the first print after a pause (no beam to keep to, the grid at
/// least never prints twice in one frame and none in the next, the old 15 ms gate's judder).
#[derive(Clone, Copy)]
struct Pace {
    /// A frame's length (measured from the beam's speed where there is one).
    period: u64,
    anchor: u64,
    /// The beam as last read: when, on which line, and the lines it scans a frame (0: no beam).
    read_ns: u64,
    read_line: u32,
    lines: u32,
}

impl Pace {
    const fn new() -> Pace {
        Pace { period: FRAME_NS, anchor: 0, read_ns: 0, read_line: 0, lines: 0 }
    }

    /// A line's time (ns), with the beam as last read.
    fn line_ns(&self) -> u64 {
        (self.period / self.lines.max(1) as u64).max(1)
    }

    /// The beam now (`line`, as the board read it at `now`: read the clock after the line, not
    /// at the start of a call that has worked since), its speed measured from the last read.
    fn read(&mut self, line: Option<(u32, u32)>, now: u64) -> Option<(u32, u32)> {
        self.lines = line.map_or(0, |(_, n)| n);
        if let Some((l, n)) = line {
            let dt = now.saturating_sub(self.read_ns);
            if self.read_ns != 0 && l > self.read_line && dt >= 2_000_000 && dt < self.period / 2 {
                // the lines it moved over that time, and none wrapped (under half a frame): a frame
                // is n of them
                let per = dt * n as u64 / (l - self.read_line) as u64;
                if (10_000_000..25_000_000).contains(&per) {
                    self.period = (self.period * 7 + per) / 8;
                }
            }
            self.read_ns = now;
            self.read_line = l;
        }
        line
    }

    /// When the panel's frame now began: from the beam, or on the grid (laid again from now when
    /// nothing was printed for a while: `last`, the last frame printed).
    fn frame(&mut self, now: u64, line: Option<(u32, u32)>, last: u64) -> u64 {
        match line {
            Some((l, n)) => now.saturating_sub(l as u64 * self.period / n.max(1) as u64),
            None => {
                if self.anchor == 0 || now.saturating_sub(last) > 3 * self.period {
                    self.anchor = now;
                }
                self.anchor + now.saturating_sub(self.anchor) / self.period * self.period
            }
        }
    }

    /// `frame` began after `last` (another of the panel's frames).
    fn after(&self, frame: u64, last: u64) -> bool {
        last == 0 || frame >= last + self.period / 2
    }
}

/// One screen row composed in Display's own memory (`print_overlays`), and the top droplet's
/// reach a column, now and as last printed: in static memory, not on Display's stack.
#[cfg(not(test))]
static mut ROW: [u32; W as usize] = [0; W as usize];
#[cfg(not(test))]
static mut COLS: [[f32; W as usize]; 2] = [[0.0; W as usize]; 2];

#[cfg(not(test))]
fn row_buf() -> &'static mut [u32; W as usize] {
    // (Display is one thread; one print uses it at a time)
    unsafe { &mut *core::ptr::addr_of_mut!(ROW) }
}

#[cfg(not(test))]
fn cols() -> &'static mut [[f32; W as usize]; 2] {
    unsafe { &mut *core::ptr::addr_of_mut!(COLS) }
}

// (the host tests run many Displays at once, each on a thread of its own: a buffer each)
#[cfg(test)]
fn row_buf() -> &'static mut [u32; W as usize] {
    std::thread_local!(static ROW: *mut [u32; W as usize] = Box::into_raw(Box::new([0; W as usize])));
    unsafe { &mut *ROW.with(|r| *r) }
}

/// The droplet as it was last printed (what of it is on the screen: given back as it moves), in
/// static memory too (Display's own struct lives on its stack).
#[cfg(not(test))]
static mut PRINTED: ui::Droplet = ui::Droplet::new();

#[cfg(not(test))]
fn printed() -> &'static mut ui::Droplet {
    unsafe { &mut *core::ptr::addr_of_mut!(PRINTED) }
}

#[cfg(test)]
fn printed() -> &'static mut ui::Droplet {
    std::thread_local!(static PRINTED: *mut ui::Droplet = Box::into_raw(Box::new(ui::Droplet::new())));
    unsafe { &mut *PRINTED.with(|d| *d) }
}

#[cfg(test)]
fn cols() -> &'static mut [[f32; W as usize]; 2] {
    std::thread_local!(static COLS: *mut [[f32; W as usize]; 2] = Box::into_raw(Box::new([[0.0; W as usize]; 2])));
    unsafe { &mut *COLS.with(|c| *c) }
}

/// What one overlay print covers (`print_overlays`).
#[derive(Clone, Copy)]
struct Job {
    /// The band's rows whole (its content or the app's rows under it changed), how far down it
    /// reaches, and its print.
    band: bool,
    band_rows: u32,
    palette: ui::HeaderColors,
    voice: ui::VoiceRender,
    /// What the composition left (the app's pixels under the liquid).
    left: Rect,
    /// The liquid moved: where it stands now and where it was printed; `swept`: beside the key,
    /// both whole and one colour, only the span between their two edges changed.
    drop: bool,
    swept: bool,
    /// Pouring out to fill the screen: nothing is given back from the app's surface (it holds the
    /// agent's page by now), the pour only grows over what scanout shows.
    launching: bool,
    /// The droplet is painted (not while a closing waits for the app under it), and the one
    /// printed last is on the screen; `hold`: a closing waits, and rows printed again (the band's)
    /// are given the liquid as it was printed, which is what the screen shows.
    now: bool,
    was: bool,
    hold: bool,
    /// The top droplet's reach is in `cols` (0: now, 1: as printed).
    top: bool,
    /// The liquid round the screen is printed with it (`whole`: all of the band the app's frames
    /// left to it, else at each row as far as it reaches now or as printed).
    ring: bool,
    whole: bool,
    /// The droplet's outline now and as printed (worked out once a print), and where its three
    /// loading dots stand, now and as printed.
    on: ui::droplet::Outline,
    ow: ui::droplet::Outline,
    dn: Option<(u32, u32, u32, u32)>,
    dw: Option<(u32, u32, u32, u32)>,
    /// The surface the app's pixels come from, and whether Display may read it (else they are
    /// copied into scanout and painted over there).
    buf: usize,
    cached: bool,
    /// True when DMA0 hardware alpha-blends transparent ARGB8888 `SCANOUT` over full-screen `VIG0`.
    alpha_overlay: bool,
}

impl Job {
    const EMPTY: Job = Job {
        band: false,
        band_rows: 0,
        palette: ui::HeaderColors::INITIAL,
        voice: ui::VoiceRender::ZERO,
        left: Rect::new(0, 0, 0, 0),
        drop: false,
        swept: false,
        launching: false,
        now: false,
        was: false,
        hold: false,
        top: false,
        ring: false,
        whole: false,
        on: ui::droplet::Outline::ZERO,
        ow: ui::droplet::Outline::ZERO,
        dn: None,
        dw: None,
        buf: 0,
        cached: false,
        alpha_overlay: false,
    };
}

/// The print being made (`print_overlays`), in static memory as well: on Display's stack it was
/// most of the print's frame (with the passes under it, a stack two pages deep had a few hundred
/// bytes left).
#[cfg(not(test))]
static mut JOB: Job = Job::EMPTY;

#[cfg(not(test))]
fn job_buf() -> &'static mut Job {
    unsafe { &mut *core::ptr::addr_of_mut!(JOB) }
}

#[cfg(test)]
fn job_buf() -> &'static mut Job {
    std::thread_local!(static JOB: *mut Job = Box::into_raw(Box::new(Job::EMPTY)));
    unsafe { &mut *JOB.with(|j| *j) }
}

/// The band's content as the Open Runtime gave it last.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Band {
    status: u32,
    /// In Studio's print (the Open Runtime's SYNC: the look's `form`, tail[7] bit 1).
    studio: bool,
    /// Active theme ground (`0xffRRGGBB`) from SYNC `value` (`SYNC_HAS_GROUND`), if provided.
    ground: Option<u32>,
    title: [u8; TITLE],
    len: usize,
    app: bool,
    installed: bool,
    indicators: u32,
}

#[derive(Clone, Copy)]
struct BandPress {
    down_ns: u64,
    sx: i32,
    sy: i32,
    moved: bool,
}

/// Active user-authorized app-scoped screen share grant owned by Display.
#[derive(Clone, Copy, PartialEq, Eq)]
struct ScreenShare {
    pid: u32,
    one_shot: bool,
}

/// Rows given back and painted over at once (the band, the droplet): small enough that the
/// panel, reading the memory as it is written, never catches a strip half done.
const STRIP: u32 = 4;

/// What the runtime says of the agent (SCREEN_SYNC data[28..32]: its island's tone, then the
/// island's version, the agent's phase and whether it has answered). Faceplate round 31: the
/// island itself is out of use (interactions.island, islandLine, agentIsle); the edge and the
/// droplet are the agent's.
#[derive(Clone, Copy, Default)]
struct IslandState {
    phase: u8,
    answered: bool,
    tone: u32,
    /// The agent's form is the edge (bit 6): the liquid round the screen.
    edged: bool,
}

impl IslandState {
    fn update(&mut self, word: [u8; 4], active: bool) {
        let flags = word[3];
        self.phase = flags & 3;
        self.answered = flags & 4 != 0;
        self.tone = 0xff00_0000 | (word[0] as u32) << 16 | (word[1] as u32) << 8 | word[2] as u32;
        self.edged = active && flags & 0x40 != 0;
    }
}

#[derive(Clone, Copy, Default)]
struct VoiceState {
    agent_mic_only: bool,
    style: ui::VoiceStyle,
    three: bool,
    reduced: bool,
    connecting: bool,
    thinking: bool,
    history_ms: f32,
    out_history: [u8; 12],
    in_history: [u8; 12],
    active: bool,
    muted: bool,
    out_target: f32,
    in_target: f32,
    out_env: f32,
    in_env: f32,
    flash_ear: u8,
    flash_env: f32,
    last_ns: u64,
    clock_s: f32,
    dirty: bool,
}

impl VoiceState {
    fn trigger_flash(&mut self, ear: u8) {
        self.flash_ear = ear;
        self.flash_env = 1.0;
        self.dirty = true;
    }

    fn update(&mut self, flags: u8, out_u8: u8, in_u8: u8, look: u8, island: u8) {
        self.agent_mic_only = flags & VOICE_AGENT_MIC_ONLY != 0;
        self.style = ui::VoiceStyle::decode(look);
        self.reduced = look & 64 != 0;
        self.connecting = look & 128 != 0;
        self.three = island & 128 != 0;
        self.thinking = island & 3 == ui::PHASE_THINKING;
        let active = flags & VOICE_ACTIVE != 0;
        let muted = flags & VOICE_MUTED != 0;
        if active != self.active || muted != self.muted {
            self.dirty = true;
            if !active {
                self.out_env = 0.0;
                self.in_env = 0.0;
                if self.flash_env <= 0.01 {
                    self.last_ns = 0;
                }
            } else if muted {
                self.in_env = 0.0;
            }
        }
        if !active || self.connecting {
            self.out_history.fill(0);
            self.in_history.fill(0);
            self.out_env = 0.;
            self.in_env = 0.;
            self.history_ms = 0.;
        } else if muted {
            self.in_history.fill(0);
        }
        self.dirty |= active;
        self.active = active;
        self.muted = muted;
        self.out_target = if active && !self.connecting { out_u8 as f32 * (1.0 / 255.0) } else { 0.0 };
        self.in_target = if active && !muted && !self.connecting { in_u8 as f32 * (1.0 / 255.0) } else { 0.0 };
    }

    fn animating(&self) -> bool {
        self.active || self.out_env > 0.002 || self.in_env > 0.002 || self.flash_env > 0.01
    }

    /// Animation is timed by Display, independent of app refresh and SYNC frequency.
    fn step(&mut self, now: u64) {
        if !self.animating() {
            return;
        }
        let dt_ms = if self.last_ns == 0 {
            16.0
        } else {
            (now.saturating_sub(self.last_ns) as f32 * 1e-6).clamp(0.0, 100.0)
        };
        self.last_ns = now;
        if dt_ms <= 0.0 {
            return;
        }
        self.clock_s += dt_ms * 0.001;
        if self.clock_s > 6283.185 {
            self.clock_s -= 6283.185;
        }
        if self.flash_env > 0.0 {
            self.flash_env = (self.flash_env - dt_ms / 160.0).max(0.0);
            if self.flash_env <= 0.01 {
                self.flash_env = 0.0;
                self.flash_ear = 0;
            }
            self.dirty = true;
        }
        let glow = self.style == ui::VoiceStyle::Glow;
        let step_env = |env: &mut f32, level: f32| {
            let target = ui::sqrtf(level.clamp(0.0, 1.0));
            let tau = match (glow, target > *env) {
                (true, true) => 45., (true, false) => 190.,
                (false, true) => 40., (false, false) => 180.,
            };
            *env += (target - *env) * (1.0 - ui::expf(-dt_ms / tau));
        };
        if self.active {
            step_env(&mut self.out_env, self.out_target);
        } else {
            self.out_env = 0.0;
        }
        if self.active && !self.muted {
            step_env(&mut self.in_env, self.in_target);
        } else {
            self.in_env = 0.0;
        }
        if self.active {
            self.history_ms += dt_ms;
            while self.history_ms >= 1000. / 30. {
                self.history_ms -= 1000. / 30.;
                self.out_history.rotate_left(1);
                self.out_history[11] = (self.out_env * 255.) as u8;
                self.in_history.rotate_left(1);
                self.in_history[11] = (self.in_env * 255.) as u8;
            }
            self.dirty = true;
        }
    }

    fn render(&self) -> ui::VoiceRender {
        ui::VoiceRender {
            agent_mic_only: self.agent_mic_only,
            style: self.style,
            connecting: self.connecting,
            reduced: self.reduced,
            three: self.three,
            thinking: self.thinking,
            out_history: self.out_history,
            in_history: self.in_history,
            active: self.active,
            muted: self.muted,
            out_env: self.out_env,
            in_env: self.in_env,
            clock_s: self.clock_s,
            flash_ear: self.flash_ear,
            flash_env: self.flash_env,
        }
    }
}

/// Where the prompt for a system of the owner's, or for the one before it, has got to.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SystemStage {
    /// The prompt is up.
    Asked,
    /// Allowed on it: the passcode is next, if there is one.
    Allowed,
    /// The pad is up for the passcode.
    Passcode,
    /// The passcode was right.
    Confirmed,
    Refused,
}

/// That prompt (`Display::ask_system`).
#[derive(Clone, Copy)]
struct SystemAsk {
    pid: u32,
    /// Which of trusted.rs `is_system_cap`'s.
    cap: u32,
    /// The SHA-256 of the manifest the prompt was worded from, for the two worded from one.
    manifest: [u8; 32],
    stage: SystemStage,
}

/// The final frame without the trusted question must reach the panel before
/// normal app input or the cable can become active.
#[derive(Clone, Copy, PartialEq, Eq)]
enum AskRetire {
    Idle,
    Painted,
    Submitted,
}

pub struct Display {
    pub comp: Compositor,
    pub ui: Ui,
    band: Band,
    /// What the band showed when it was last drawn (None: draw it).
    drawn_band: Option<(Mode, Band)>,
    /// The band is drawn over the app's own pixels (a board without a hardware layer, or one with
    /// hardware alpha overlay `DMA0`, while the app is in front): the app has every row.
    over_app: bool,
    /// True once transparent ARGB8888 overlay pixels have been painted into `SCANOUT` while `open_layer_alpha()`.
    alpha_band_live: bool,
    printed_rows: u32,
    /// Pixel V10 dual-ear top voice glow animation state.
    voice: VoiceState,
    /// The island between the agent's two sides (round 22).
    island: IslandState,
    /// The agent's liquid edge round the screen (edgeSpan: scoop), over whatever is in front
    /// while the agent is there with the edge as its form and its page is not in front.
    edge: ui::Edge,
    edge_on: bool,
    edge_ns: u64,
    /// The liquid edge beside the power key: there while the agent is, pulled to open its page.
    droplet: ui::Droplet,
    droplet_ns: u64,
    /// When the finger took the droplet: its gesture's clock counts from here (an f32 of the
    /// nanoseconds since boot steps 8 ms after a day of uptime).
    droplet_t0: u64,
    /// A closing held whole until the app under it hands over a frame, at most until then.
    close_wait: u64,
    /// The droplet moved or changed since that print; a print the runtime asked for at once
    /// (SCREEN_LIP data[1]); the band's content changed since its last print.
    drop_dirty: bool,
    drop_force: bool,
    band_dirty: bool,
    /// The band's print (`band_ink`) as last worked out.
    palette: ui::HeaderColors,
    /// The panel's frames: the one the overlays moved in last (stepped), the one they were
    /// printed in last, and a print waiting for the beam to leave its rows (when to come back).
    pace: Pace,
    frame_now: u64,
    stepped_frame: u64,
    printed_frame: u64,
    print_at: u64,
    /// What the overlay prints cost, for the runtime's log (SYNC and LIP answers): the last and
    /// the most since the last SYNC (µs), and how many since.
    print_us: u32,
    print_most_us: u32,
    prints: u32,
    /// What writing a pixel of an overlay print costs here (picoseconds) and a row besides its
    /// pixels (ns), measured (`learn`); a board's first prints are taken to be slow.
    px_ps: u32,
    row_ns: u32,
    /// The agent's page's own ground as Display saw it in the surface (the colour the pour and
    /// the closing are drawn in: the agent's screen poured out, os.css `.os-agentwin`), and the
    /// tone the agent told when it was seen (the agent's look changing drops it).
    page_tone: Option<(u32, u32)>,
    /// The Open Runtime's contact Display cancelled under it (the pour covering its rows): a lift
    /// owed to it (marked cancelled) before any report of a new one.
    lift_owed: Option<(i32, i32)>,
    /// A frame was handed over since the agent's page came in front (or since the runtime was
    /// told to bring it, `agent_asked`: its refresh may come before it says so).
    page_handed: bool,
    agent_asked: bool,
    /// Since when the agent's page has been in front (0: it is not): its frame waited for at most
    /// PAGE_WAIT_NS, then the page fades in whatever the surface holds (never a pour that covers
    /// the screen for good because no frame came).
    front_since: u64,
    droplet_cover: bool,
    /// The agent's liquid at the top edge (`agentDrop`: top, round 34), and whether the agent's
    /// page was in front at the last pass (its leaving runs the liquid's closing).
    drop_top: bool,
    /// What the Open Runtime said of the next prompt besides its title (SCREEN_PROMPT_WHY).
    pub words: trusted::Words,
    /// A question has been fully painted, then its flip has retired; no tap counts before this.
    prompt_painted: bool,
    prompt_armed: bool,
    /// A question lost its context without an answer; reported separately from the user's answer.
    cancelled_prompt: u32,
    /// (9 Dec) The agent's key stands at the foot of Home and Home is in front (SYNC tail[7] bit
    /// 2): no droplet there.
    key_home: bool,
    agent_was_front: bool,
    /// Notifications and Shield warnings, the lock screen's counts.
    counts: (u32, u32),
    /// The Open Runtime is in front (Runtime said so), and the screen is on.
    focused: bool,
    off: bool,
    /// The key block's state has been read.
    started: bool,
    /// Storage credential gate acknowledged; only a real Display unlock opens it.
    vault_ready: bool,
    vault_lock_confirmed: bool,
    vault_recovery_pending: bool,
    /// The overlay as last switched to (drawn and armed), and whether it
    /// must be drawn again.
    shown: Mode,
    dirty: bool,
    /// A prompt over the lock screen or the pad: clear what they drew.
    clear: bool,
    /// A prompt over the app, not drawn yet: Studio lays its scrim over the app first (once).
    scrim: bool,
    /// (9 Dec, the owner: "this weird grey screen that doesn't appear smoothly but appears all
    /// janky, wiping or glitching on ... a nice ease out") Studio's question coming in over the
    /// app: when it began to (0: at its place, or not coming), and when a frame of it was last
    /// drawn (`ask_frame`).
    ask_ns: u64,
    ask_drawn: u64,
    /// The question last shown (its words, whether it was the snapshot's, whether it was ongoing)
    /// and, once answered, when it began to go (`ask_frame` draws it on its way out).
    ask_last: Option<(Option<trusted::Ask>, bool, bool)>,
    ask_out_ns: u64,
    ask_retire: AskRetire,
    /// Seconds of back-off last drawn.
    wait: u64,
    /// For the Open Runtime's next SYNC: EV_* bits, and the pid answered.
    events: u32,
    answered: u32,
    /// Where the finger was last seen down (a lift is judged there: a
    /// controller's lift sample need not carry a position), and whether it is.
    last_xy: (i32, i32),
    down: bool,
    /// The last sample from Touch, to pass on changes only.
    sampled: Option<(i32, i32, bool)>,
    /// Client-owned multi-touch contacts cached from the latest hardware sample.
    client_slots: [TouchSlot; TOUCH_SLOTS],
    client_slot_count: usize,
    client_primary_id: u8,
    client_any_down: bool,
    mt_latched: bool,
    mt_dirty: bool,
    /// When the last finger came down: the idle lock's clock.
    pub touched_ns: u64,
    /// A press on the band that began then (while no overlay is up).
    band_press: Option<BandPress>,
    /// A press on the band handed to the app (BAND_HANDOFF): its touches are the app's until
    /// it lifts; `band_down` the press the app is still to be told of, where it began.
    band_handed: bool,
    band_down: Option<(i32, i32)>,
    /// Debounce clock for short left/right voice ear taps on the band.
    last_voice_tap_ns: u64,
    /// The key block's wrapping salt for the next passcode change.
    kek: [u8; 16],
    /// Who may ask for the pairing prompt (CAP_PAIR): the Bluetooth service
    /// where it runs (AArch64, cfg bt_service), else the Open Runtime, which
    /// runs the Bluetooth host itself (AArch32).
    pub pair_by: u32,
    /// The pid of the app in front, as the Open Runtime's last SYNC said.
    front_pid: u32,
    /// What became of the Bluetooth service's pairing prompt (PROMPT_*),
    /// until the service's next SYNC.
    bt_state: u32,
    /// Panel backlight brightness (0..=100 percent), restored on screen wake.
    brightness: u8,
    /// Ephemeral user-authorized screen share grant bound to a foreground pid.
    screen_share: Option<ScreenShare>,
    /// The person is being asked about a whole system or USB access (trusted.rs `is_system_cap`).
    system: Option<SystemAsk>,
    /// What `Board::usb_access` was told last (None: nothing yet); whether the pad or a question
    /// was up then, and until when what it left is still kept from the cable.
    usb_word: Option<u32>,
    usb_private: bool,
    usb_hold: u64,
    /// Storage has a disk: something can be kept.
    disk: bool,
    snapshot: Snapshot,
    /// Biometric unlock state (user toggle persisted in Settings, enabled when unlocked).
    fp_unlock: bool,
    fp_available: bool,
    fp_was_locked: bool,
    fp_seen_seq: u32,
    fp_failures: u32,
    fp_note: &'static str,
}

impl Display {
    pub fn new() -> Display {
        *printed() = ui::Droplet::new();
        let band = Band { status: 0, studio: false, ground: None, title: [0; TITLE], len: 0, app: false, installed: false, indicators: 0 };
        Display {
            comp: Compositor::new(),
            ui: Ui::new(),
            band,
            drawn_band: None,
            over_app: false,
            alpha_band_live: false,
            printed_rows: BAND_H,
            voice: VoiceState::default(),
            island: IslandState::default(),
            edge: ui::Edge::new(),
            edge_on: false,
            edge_ns: 0,
            droplet: ui::Droplet::new(),
            droplet_ns: 0,
            droplet_t0: 0,
            close_wait: 0,
            drop_dirty: false,
            drop_force: false,
            band_dirty: true,
            palette: ui::HeaderColors::INITIAL,
            pace: Pace::new(),
            frame_now: 0,
            stepped_frame: 0,
            printed_frame: 0,
            print_at: 0,
            print_us: 0,
            print_most_us: 0,
            prints: 0,
            px_ps: 4_000,
            row_ns: 1_000,
            page_tone: None,
            lift_owed: None,
            page_handed: false,
            agent_asked: false,
            front_since: 0,
            droplet_cover: false,
            drop_top: false,
            words: trusted::Words::NONE,
            prompt_painted: false,
            prompt_armed: false,
            cancelled_prompt: 0,
            key_home: false,
            agent_was_front: false,
            counts: (0, 0),
            focused: false,
            off: false,
            started: false,
            vault_ready: false,
            vault_lock_confirmed: false,
            vault_recovery_pending: false,
            shown: Mode::App,
            dirty: true,
            clear: false,
            scrim: false,
            ask_ns: 0,
            ask_drawn: 0,
            ask_last: None,
            ask_out_ns: 0,
            ask_retire: AskRetire::Idle,
            wait: 0,
            events: 0,
            answered: 0,
            last_xy: (-1, -1),
            down: false,
            sampled: None,
            client_slots: [TouchSlot::default(); TOUCH_SLOTS],
            client_slot_count: 0,
            client_primary_id: 0,
            client_any_down: false,
            mt_latched: false,
            mt_dirty: false,
            touched_ns: 0,
            band_press: None,
            band_handed: false,
            band_down: None,
            last_voice_tap_ns: 0,
            kek: [0; 16],
            pair_by: if cfg!(bt_service) { BLUETOOTH } else { OPEN },
            front_pid: 0,
            bt_state: 0,
            brightness: 100,
            screen_share: None,
            system: None,
            usb_word: None,
            usb_private: true,
            usb_hold: 0,
            disk: false,
            snapshot: Snapshot { id: 0, until: 0, state: SnapshotState::Idle, offset: 0, armed: false, mode: Mode::App, front: 0, requester: 0, grant_prompt: false },
            fp_unlock: false,
            fp_available: false,
            fp_was_locked: false,
            fp_seen_seq: 0,
            fp_failures: 0,
            fp_note: "",
        }
    }

    fn revoke_screen_share(&mut self, notify: bool) {
        if self.screen_share.take().is_some() {
            if notify {
                self.events |= EV_SCREEN_REVOKED;
            }
            self.band.indicators &= !4;
            self.band_dirty = true;
            self.dirty = true;
        }
    }

    fn screen_share_prompt_allowed(&self, pid: u32) -> bool {
        let p = &self.ui.pass;
        !p.locked && p.step.is_none() && self.focused && !self.off && self.band.app && pid != 0 && pid == self.front_pid
    }

    fn clear_snapshot(&mut self) {
        if !self.snapshot.grant_prompt && matches!(self.snapshot.state, SnapshotState::Waiting | SnapshotState::Approved) {
            snapshot_rgb(|rgb| rgb.fill(0));
        }
        self.snapshot.state = SnapshotState::Idle;
    }

    fn snapshot_valid(&self, now: u64) -> bool {
        self.focused && !self.off && self.brightness != 0 && now < self.snapshot.until
            && self.front_pid == self.snapshot.front && self.ui.underlying_mode() == self.snapshot.mode
    }

    #[inline(never)]
    fn snapshot_begin(&mut self, hw: &mut impl Board, now: u64, requester: u32, operation: u32) -> Message {
        if self.snapshot.state != SnapshotState::Idle || !self.focused || self.off || self.brightness == 0 {
            return Message::error(BUSY);
        }
        let mode = self.ui.underlying_mode();
        let grant_prompt = operation == SNAPSHOT_ASK_GRANT;
        let approved = operation == SNAPSHOT_BEGIN_GRANTED;
        // A full-display share may freeze a settled question and put its own confirmation
        // over it. Never capture a question still coming in, or its outgoing sheet.
        if self.question_closing() || (mode == Mode::Prompt && !self.prompt_armed) {
            return Message::error(BUSY);
        }
        if grant_prompt && (mode != Mode::App || self.front_pid != requester) {
            return Message::error(DENIED);
        }
        // Never freeze an entry in progress or Bluetooth's displayed pairing secret.
        if self.ui.pass.digits.len != 0 || self.ui.pass.busy()
            || self.ui.prompt.is_some_and(|p| p.cap == trusted::CAP_PAIR && p.kind != trusted::PAIR_JUST_WORKS)
        {
            return Message::error(SNAPSHOT_PROTECTED);
        }
        if self.down || self.client_any_down || self.ui.taps.held || self.shown != mode {
            return Message::error(BUSY);
        }
        if !grant_prompt && ((mode != Mode::App && self.dirty) || !hw.scanout_ready()
            || (mode == Mode::App && (self.comp.front.is_none() || !self.comp.scene.damage.is_empty())))
        {
            return Message::error(BUSY);
        }

        let layer = self.comp.layer.zip(self.comp.front);
        let ov_h = if hw.open_layer_alpha() { hw.overlay_height() } else { 0 };
        let captured = grant_prompt || snapshot_rgb(|rgb| {
            let tmp = row_buf();
            for (i, dst) in rgb.chunks_exact_mut(SNAPSHOT_W * 3).enumerate() {
                let y = i * 2;
                let has_layer = matches!(layer, Some((r, _)) if (r.y0..r.y1).contains(&(y as u32)));
                if has_layer {
                    let (_, buf) = layer.unwrap();
                    let Some(src) = hw.open_surface_rows(buf, y as u32, y as u32 + 1) else { return false };
                    let at = y * W as usize;
                    if (y as u32) < ov_h {
                        tmp[..W as usize].copy_from_slice(&src[at..at + W as usize]);
                        let ov = hw.scanout_row(y);
                        for (x, pixel) in dst.chunks_exact_mut(3).enumerate() {
                            let sx = x * 2;
                            let p = ui::overlay_blend(tmp[sx], ov[sx]);
                            pixel.copy_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, p as u8]);
                        }
                        continue;
                    }
                    for (&p, pixel) in src[at..at + W as usize].iter().step_by(2).zip(dst.chunks_exact_mut(3)) {
                        pixel.copy_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, p as u8]);
                    }
                } else {
                    let src = hw.scanout_row(y);
                    for (&p, pixel) in src.iter().step_by(2).zip(dst.chunks_exact_mut(3)) {
                        pixel.copy_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, p as u8]);
                    }
                }
            }
            true
        });
        if !captured {
            snapshot_rgb(|rgb| rgb.fill(0));
            return Message::error(DENIED);
        }
        let id = self.snapshot.id.wrapping_add(1).max(1);
        self.snapshot = Snapshot {
            id, until: now + if approved { SNAPSHOT_READ_NS } else { SNAPSHOT_ANSWER_NS },
            state: if approved { SnapshotState::Approved } else { SnapshotState::Waiting },
            offset: 0, armed: false, mode, front: self.front_pid, requester, grant_prompt,
        };
        if !approved {
            self.ui.snapshot_prompt = true;
            self.reset_question_paint(now, mode == Mode::Prompt);
            self.band_handed = false;
            self.band_press = None;
            self.dirty = true;
        }
        Message::result(0).with_arg(id)
    }

    #[inline(never)]
    fn snapshot_request(&mut self, hw: &mut impl Board, m: &Message, now: u64) -> Message {
        let requester = u32::from_le_bytes(m.data[..4].try_into().unwrap());
        if m.op != EXECUTE || requester == 0 {
            return Message::error(INVALID);
        }
        if matches!(m.value, SNAPSHOT_BEGIN | SNAPSHOT_BEGIN_GRANTED | SNAPSHOT_ASK_GRANT) {
            return self.snapshot_begin(hw, now, requester, m.value);
        }
        if m.value == SNAPSHOT_CANCEL && m.arg == 0 && requester == self.snapshot.requester {
            self.clear_snapshot();
            return Message::result(0);
        }
        if m.arg == 0 || m.arg != self.snapshot.id || requester != self.snapshot.requester || !self.snapshot_valid(now) {
            return Message::error(DENIED);
        }
        match (m.value, self.snapshot.state) {
            (SNAPSHOT_CANCEL, _) => {
                self.clear_snapshot();
                Message::result(0)
            }
            (SNAPSHOT_STATUS, SnapshotState::Waiting) => Message::error(BUSY),
            (SNAPSHOT_STATUS, SnapshotState::Approved) => Message::result(0),
            (SNAPSHOT_STATUS, SnapshotState::Declined) => {
                self.clear_snapshot();
                Message::error(SNAPSHOT_DECLINED)
            }
            (SNAPSHOT_TAKE_GRANT, SnapshotState::Approved) if self.snapshot.grant_prompt => {
                self.clear_snapshot();
                Message::result(0)
            }
            (SNAPSHOT_READ, SnapshotState::Approved) if !self.snapshot.grant_prompt => {
                let start = self.snapshot.offset;
                let end = (start + 40).min(SNAPSHOT_BYTES);
                let mut r = Message::result(0).with_arg((end - start) as u32);
                snapshot_rgb(|rgb| r.put_text(&rgb[start..end]));
                self.snapshot.offset = end;
                if end == SNAPSHOT_BYTES {
                    self.clear_snapshot();
                }
                r
            }
            _ => Message::error(DENIED),
        }
    }

    /// One request, by who sent it (the endpoint's badge).
    pub fn call(&mut self, hw: &mut impl Board, badge: u32, m: Message) -> Message {
        match badge {
            RUNTIME_BADGE => self.runtime(hw, m),
            OPEN => self.open(hw, m),
            BLUETOOTH if self.pair_by == BLUETOOTH => self.bluetooth(hw, m),
            _ => Message::error(DENIED),
        }
    }

    /// Runtime's workers: a built-in app's present (Runtime forwards one only
    /// from the app in front, runtime/process.rs), and EXECUTE POWER 1, the
    /// blank before the screen goes off.
    fn runtime(&mut self, hw: &mut impl Board, m: Message) -> Message {
        let now = hw.now_ns();
        if self.idle(hw, now) {
            self.settle(hw, now);
        }
        if m.op == EXECUTE && m.key == POWER {
            self.close_credential_vault(hw);
            self.comp.clear(hw);
            self.comp.scene.set_power(false);
            self.off = true;
            self.clear_snapshot();
            hw.set_brightness(0);
            // The screen going off locks the phone, if there is a passcode.
            self.ui.pass.lock();
            self.revoke_screen_share(true);
            self.settle(hw, now);
            hw.scanout_commit();
            return Message::result(0);
        }
        if m.op != EXECUTE || m.key != PRESENT || !is_app(m.value) {
            return Message::error(INVALID);
        }
        // Rows first..end of the app's surface, as the app counts them.
        let (first, end) = (m.arg >> 16, m.arg & 0xffff);
        if first >= end || end > super::display::CLASSIC_H as u32 {
            return Message::error(INVALID);
        }
        // A built-in app in front: the open apps are not, and the band is theirs.
        self.clear_snapshot();
        self.ui.snapshot_prompt = false;
        if self.comp.scene.front() == OPEN {
            self.focused = false;
            self.settle(hw, now);
        }
        self.comp.scene.set_band(0);
        self.comp.scene.set_under(false);
        self.comp.scene.set_power(true);
        // If a classic app replaces a question on the glass, its first
        // present must replace the whole sheet, even if its damage was partial.
        let replacing_question = self.question_closing() && self.ui.mode() == Mode::App;
        if replacing_question && !hw.scanout_pair_ready() {
            return Message::error(BUSY);
        }
        let (first, end) = if replacing_question { (0, super::display::CLASSIC_H as u32) } else { (first, end) };
        match self.comp.present_classic_with(hw, m.value, first, end, ui::idle_trust_row) {
            Ok(_) => {
                let cue = Rect::new(trusted::TRUST_RING_X - trusted::TRUST_RING_GUARD_RADIUS,
                    trusted::TRUST_RING_TOP, trusted::TRUST_RING_X + trusted::TRUST_RING_GUARD_RADIUS,
                    trusted::TRUST_RING_BOTTOM);
                // Partial classic presents may not touch the cue. It still belongs to Display,
                // while any presented row already had its reserved pixels masked before copy.
                ui::trust_ring(&mut Pen::new(hw, cue), false);
                hw.clean(cue.y0, cue.y1);
                hw.scanout_wrote(cue);
                hw.scanout_commit();
                if replacing_question {
                    self.ask_out_ns = 0;
                    self.ask_retire = AskRetire::Submitted;
                }
                Message::result(0)
            }
            Err(_) => Message::error(INVALID),
        }
    }

    /// The Open Runtime's calls. Every answer carries the state word.
    fn open(&mut self, hw: &mut impl Board, m: Message) -> Message {
        let now = hw.now_ns();
        self.start(hw, now);
        // Whatever it calls (a client that only presents still meets it),
        // and the lock screen covers its rows before the request is served.
        if self.idle(hw, now) {
            self.settle(hw, now);
        }
        self.finish_ask_retire(hw);
        self.arm_painted_prompt(hw);
        // Reading a frozen image does not drive animation or touch handling.
        if m.key == SCREEN_SNAPSHOT && m.value == SNAPSHOT_READ {
            let mut r = self.snapshot_request(hw, &m, now);
            r.value = self.state(hw);
            return r;
        }
        let mut r = match m.key {
            SCREEN_SNAPSHOT => self.snapshot_request(hw, &m, now),
            SCREEN_SYNC => self.sync(hw, &m, now),
            SCREEN_SHOW => self.show(hw, &m),
            SCREEN_BACK => {
                // A surface that waited too long for the end of the panel's
                // frame goes on the layer now (no interrupt came).
                self.poll_frame(hw);
                Message::result(0)
            }
            SCREEN_TOUCH => self.touches(hw, &m, now),
            SCREEN_TOUCH_SLOTS => self.touch_slots(),
            SCREEN_PASSCODE => self.passcode(hw, &m),
            SCREEN_PROMPT | SCREEN_PROMPT_WHY if m.op != EXECUTE => Message::error(INVALID),
            SCREEN_PROMPT if trusted::is_system_cap(m.value) => match self.ask_system(hw, m.arg, m.value) {
                Ok(()) => Message::result(0),
                Err(why) => Message::error(why),
            },
            SCREEN_PROMPT => {
                let ok = if m.value == 0 {
                    self.withdraw(m.arg);
                    // The Runtime is explicitly abandoning this question. An
                    // uncollected answer or dismissal must go with it, before
                    // any later question can reuse the same PID.
                    if m.arg == 0 || self.answered == m.arg {
                        self.events &= !(EV_ANSWER | EV_ALLOW | EV_CREDENTIAL_MIGRATION);
                        self.answered = 0;
                    }
                    if m.arg == 0 || self.cancelled_prompt == m.arg {
                        self.events &= !EV_PROMPT_GONE;
                        self.cancelled_prompt = 0;
                    }
                    true
                } else if !self.focused || self.off || self.ui.snapshot_prompt || self.question_closing()
                    || self.prompt_response_pending()
                {
                    false
                } else if m.value == trusted::CAP_PAIR && self.pair_by != OPEN {
                    // The Bluetooth service asks for its own pairings: a
                    // pairing prompt from the Open Runtime is a forgery.
                    false
                } else if (trusted::is_screen_share_cap(m.value) || m.value == trusted::CAP_CREDENTIAL_MIGRATION)
                    && !self.screen_share_prompt_allowed(m.arg) {
                    false
                } else if m.value == trusted::CAP_CREDENTIAL_MIGRATION
                    && (!self.vault_ready || !self.ui.pass.opened) {
                    false
                } else if m.value == trusted::CAP_CREDENTIAL_MIGRATION
                    && (self.events & EV_ANSWER != 0 || self.ui.prompt.is_some()) {
                    false
                } else {
                    let name = m.text();
                    let ask = if m.value == trusted::CAP_PAIR {
                        Ask::pair(m.arg, &name[..TITLE], &name[24..30], name[30])
                    } else {
                        let mut ask = Ask::new(m.arg, m.value, &name[..TITLE], m.tail[0] == 1);
                        // what the Open Runtime said of this app's prompt just before it
                        if self.words.pid == m.arg {
                            ask.words = self.words;
                        }
                        ask
                    };
                    self.words = trusted::Words::NONE;
                    self.ui.ask(ask)
                };
                if ok { Message::result(0) } else { Message::error(DENIED) }
            }
            SCREEN_PROMPT_WHY => {
                if self.words.take(m.arg, m.value, &m.data) { Message::result(0) } else { Message::error(DENIED) }
            }
            SCREEN_OS_BACK => {
                let r = hw.owner_os(Message::new(STORAGE_OWNER_OS + 2, 0, 0));
                Message::result(0).with_arg((r.op == OK && r.value == 1) as u32)
            }
            SCREEN_USB if m.value == 0 => self.usb_off(hw, now),
            SCREEN_SHARE => match m.value {
                SHARE_REVOKE => {
                    self.clear_snapshot();
                    self.revoke_screen_share(false);
                    Message::result(0)
                }
                SHARE_CONSUME => {
                    let p = &self.ui.pass;
                    let ok = self.screen_share.is_some_and(|s| {
                        s.pid == m.arg
                            && self.front_pid == m.arg
                            && m.arg != 0
                            && !p.locked
                            && p.step.is_none()
                            && self.focused
                            && !self.off
                            && self.ui.mode() == Mode::App
                            && !self.question_closing()
                    });
                    if ok {
                        if self.screen_share.is_some_and(|s| s.one_shot) {
                            self.revoke_screen_share(false);
                        }
                        Message::result(0)
                    } else {
                        Message::error(DENIED)
                    }
                }
                _ => Message::error(INVALID),
            },
            SCREEN_LOCK => {
                if self.ui.pass.is_set() { self.close_credential_vault(hw); }
                self.clear_snapshot();
                let mut r = Message::result(0);
                r.arg = self.ui.pass.lock() as u32;
                self.revoke_screen_share(true);
                self.check_fp(hw, now);
                r
            }
            SCREEN_VAULT_QUERY => {
                let p=&self.ui.pass;
                if self.vault_ready && p.opened && !p.locked && p.step.is_none()
                    && self.focused && !self.off && self.ui.mode()==Mode::App
                    && self.front_pid!=0 && self.front_pid==m.arg && m.value==0 {
                    Message::result(0)
                } else { Message::error(DENIED) }
            }
            SCREEN_FP => {
                if self.ui.pass.locked || self.ui.pass.step.is_some() {
                    Message::error(DENIED)
                } else {
                    self.fp_unlock = m.value != 0;
                    self.fp_failures = 0;
                    self.fp_note = "";
                    self.dirty |= self.ui.mode() == Mode::Lock;
                    Message::result(0).with_arg(self.fp_unlock as u32)
                }
            }
            SCREEN_LIP => self.lip(&m, now),
            SCREEN_BRIGHTNESS => {
                if m.value <= 100 {
                    self.brightness = m.value as u8;
                    if !self.off {
                        hw.set_brightness(self.brightness);
                    }
                }
                let mut r = Message::result(0);
                r.arg = self.brightness as u32;
                r
            }
            _ => Message::error(INVALID),
        };
        self.settle(hw, now);
        self.commit(hw);
        if m.key == SCREEN_SHOW || m.key == SCREEN_BACK {
            // The surface to draw next, after the layer and scanout flip are settled.
            // With copied double-buffered scanout (`SCANOUT[0/1]`), Open's OTHER
            // compositor surface (`b.buf`) is already free to draw the next frame
            // in parallel with VSync once Display has copied the current frame out
            // of Open's front surface (`!open_queued`). Only throttle when an
            // uncopied Open frame is still waiting for VSync so band/voice ticks
            // on VSync can never starve Open for 100 ms.
            let b = self.comp.back();
            let open_queued = !self.comp.scene.damage.is_empty();
            let back_ready = b.ready && (b.layer || !hw.scanout_double_buffered() || hw.scanout_ready() || !open_queued);
            r.data[0] = b.buf as u8;
            r.data[1] = back_ready as u8;
            r.data[2] = b.layer as u8;
            // The mark that these say where to draw (runtime/open/scanout.rs).
            r.data[3] = 0x5f;
            r.data[4] = hw.scanout_double_buffered() as u8;
        }
        if m.key == SCREEN_SYNC {
            r.arg = core::mem::take(&mut self.events);
            // (the runtime has been told to bring the agent's page: its next frame is that page)
            self.agent_asked |= r.arg & EV_AGENT_OPEN != 0;
            r.data[..4].copy_from_slice(&core::mem::take(&mut self.answered).to_le_bytes());
            // what the band's and the liquid's prints cost since the last SYNC (the runtime's
            // log): the most and the last (µs), and how many
            r.data[4..8].copy_from_slice(&core::mem::take(&mut self.print_most_us).to_le_bytes());
            r.data[8..12].copy_from_slice(&core::mem::take(&mut self.prints).to_le_bytes());
            r.data[12..16].copy_from_slice(&self.print_us.to_le_bytes());
            r.data[16..20].copy_from_slice(&core::mem::take(&mut self.cancelled_prompt).to_le_bytes());
        }
        if m.key == SCREEN_LIP && r.op == OK {
            // the print this hold asked for, if it asked for one at once (µs), and the most since
            // the last SYNC
            r.data[..4].copy_from_slice(&self.print_us.to_le_bytes());
            r.data[4..8].copy_from_slice(&self.print_most_us.to_le_bytes());
        }
        r.value = self.state(hw);
        r
    }

    /// The state word every answer to the Open Runtime carries.
    pub fn state(&mut self, hw: &mut impl Board) -> u32 {
        let p = &self.ui.pass;
        let mode = if self.focused && self.question_closing() { Mode::Prompt } else { self.ui.mode() };
        mode as u32
            | (p.locked as u32) * ST_LOCKED
            | (p.opened as u32) * ST_OPENED
            | (p.is_set() as u32) * ST_PIN_SET
            | (p.step.is_some() as u32) * ST_ENTRY
            | (hw.ring_live() as u32) * ST_RING
            | (self.client_down() as u32) * ST_DOWN
            | (self.events != 0) as u32 * ST_EVENTS
            | (self.started as u32) * ST_STARTED
            | (p.busy() as u32) * ST_CHECKING
            | (self.client_multi() as u32) * ST_MULTI
            | (self.screen_share.is_some() as u32) * ST_SCREEN_SHARE
            | ((self.fp_failures >= FP_MAX_FAILURES) as u32) * ST_FP_LOCKOUT
            | (p.usb && p.opened && !p.locked) as u32 * ST_USB
    }

    /// A finger is down, as the Open Runtime may know it: only while nothing
    /// of the system covers its rows (not a key of the lock screen or the
    /// pad). Held when an overlay goes, it is told so in that answer.
    fn client_down(&self) -> bool {
        (self.down || self.client_any_down) && self.focused && self.ui.mode() == Mode::App && !self.comp.scene.covered()
    }

    fn client_multi(&self) -> bool {
        self.mt_dirty && self.focused && self.ui.mode() == Mode::App && !self.comp.scene.covered()
    }

    /// The idle lock: no touch for trusted::AUTO_LOCK_NS. Run on every
    /// request and on Display's own timer, not only when the Open Runtime
    /// syncs.
    fn idle(&mut self, hw: &mut impl Board, now: u64) -> bool {
        let locked = self.started && self.ui.pass.idle(now, self.touched_ns);
        if locked {
            self.close_credential_vault(hw);
            self.clear_snapshot();
            self.events |= EV_IDLE;
            self.revoke_screen_share(true);
        }
        locked
    }

    /// Display's own pass (its timer, process.rs): the idle lock, a slice of
    /// a passcode check, and while an overlay is up its touches, read here,
    /// so neither waits for the Open Runtime's calls.
    pub fn tick(&mut self, hw: &mut impl Board) {
        let now = hw.now_ns();
        if !self.started {
            return;
        }
        let _ = self.idle(hw, now);
        self.finish_ask_retire(hw);
        self.arm_painted_prompt(hw);
        if self.ui.mode() != Mode::App || self.question_closing() {
            self.system_touches(hw, now);
        }
        self.work(hw, now);
        self.check_fp(hw, now);
        self.poll_frame(hw);
        self.settle(hw, now);
        self.commit(hw);
    }

    fn poll_frame(&mut self, hw: &mut impl Board) {
        if self.ui.mode() == Mode::Prompt || self.question_closing() {
            // The ordinary frame timeout assumes that a missed interrupt
            // meant the flip happened. For a question, only a confirmed
            // hardware latch may arm its controls or release its coverage.
            if hw.scanout_poll_hw() {
                self.comp.frame_done(hw, false);
            }
        } else {
            self.comp.frame_done(hw, true);
        }
    }

    // A Home/Agent swap changes what the opaque part of the liquid hides.
    // Keep that surface staged until draw can also write the matching mask.
    // Ordinary app frames still flip independently of the status band.
    fn commit(&mut self, hw: &mut impl Board) {
        if self.comp.pair_overlay {
            if let Some((_, since)) = &mut self.comp.pending {
                if !hw.scanout_pair_ready() {
                    return;
                }
                *since = hw.ticks();
            }
            self.comp.pair_overlay = false;
        }
        hw.scanout_commit();
        if self.ask_retire == AskRetire::Painted {
            self.ask_retire = AskRetire::Submitted;
        }
        self.finish_ask_retire(hw);
        self.arm_painted_prompt(hw);
    }

    fn question_closing(&self) -> bool {
        self.ask_out_ns != 0 || self.ask_retire != AskRetire::Idle
    }

    /// One Open Runtime answer slot carries a PID, not a question ID.
    /// Do not start another question until SYNC consumes the prior response.
    fn prompt_response_pending(&self) -> bool {
        self.events & (EV_ANSWER | EV_PROMPT_GONE) != 0
    }

    fn finish_ask_retire(&mut self, hw: &mut impl Board) {
        if self.ask_retire != AskRetire::Submitted || !hw.scanout_pair_ready()
            || !self.focused || self.off || self.ui.mode() != Mode::App
        {
            return;
        }
        self.ask_retire = AskRetire::Idle;
        self.comp.scene.set_cover(self.droplet_cover);
        self.comp.scene.damage.add(Rect::new(0, 0, W, H));
        self.drawn_band = None;
        self.band_dirty = true;
        self.dirty = true;
    }

    /// The underlying Mode can stay Prompt while an authorized screenshot confirmation replaces
    /// a question, or returns to it. Treat each visible sheet as a fresh question.
    fn reset_question_paint(&mut self, now: u64, nested: bool) {
        self.prompt_painted = false;
        self.prompt_armed = false;
        self.ui.arm(now, self.down);
        if nested && self.ui.studio && cfg!(band_over_app) {
            // Recompose the card over the app's surface, not over a previous trusted card.
            self.ask_ns = 1;
            self.ask_drawn = 0;
            self.ask_last = None;
        }
        self.dirty = true;
    }

    /// Once the question is fully painted and its swap no longer pending, start the
    /// quiet interval. A delayed display flip must never arm an unseen button.
    fn arm_painted_prompt(&mut self, hw: &mut impl Board) {
        if self.prompt_painted && !self.prompt_armed && self.ui.mode() == Mode::Prompt
            && self.focused && !self.off && hw.scanout_pair_ready()
        {
            self.prompt_armed = true;
            self.ui.arm(hw.now_ns(), self.down);
            if self.ui.snapshot_prompt {
                self.snapshot.armed = true;
            }
        }
    }

    /// Touch signalled a report in its ring (handset). True: the Open
    /// Runtime is to be woken for it (nothing covers its rows, and it asks
    /// for its touches, TOUCH; before its first call, its TOUCH is what
    /// starts Display, which then routes them). Otherwise Display reads
    /// them itself.
    pub fn touch_arrived(&mut self, hw: &mut impl Board) -> bool {
        if !self.started || (self.ui.mode() == Mode::App && !self.question_closing()) {
            return true;
        }
        self.tick(hw);
        false
    }

    /// When Display's next pass is due, in milliseconds from `now` (None:
    /// only when called). `ring`: touches arrive by Touch's signal.
    #[cfg(test)]
    pub fn edge_visible(&self) -> bool {
        self.edge.visible()
    }
    #[cfg(test)]
    pub fn liquid(&self) -> (&ui::Edge, &ui::Droplet) {
        (&self.edge, &self.droplet)
    }

    pub fn next_tick_ms(&self, now: u64, ring: bool) -> Option<u32> {
        if !self.started {
            return None;
        }
        let covered = (self.ui.mode() != Mode::App || self.question_closing()) && self.focused && !self.off;
        let mut ms = None;
        let mut at = |m: u32| ms = Some(ms.map_or(m, |n: u32| n.min(m)));
        if self.ui.pass.busy() {
            at(CHECKING_MS);
        }
        if self.vault_recovery_pending && ((!self.vault_lock_confirmed && (self.ui.pass.locked || self.off))
            || self.can_recover_credential_vault()) {
            at(100);
        }
        if self.snapshot.state != SnapshotState::Idle {
            at(self.snapshot.until.saturating_sub(now).div_ceil(1_000_000).max(1) as u32);
        }
        if self.comp.pending.is_some() {
            at(super::display::FLIP_LATE_MS);
        }
        if covered {
            let poll = if self.fp_armed(now) { FP_POLL_MS } else { COVERED_RING_MS };
            at(if ring { poll } else { COVERED_SAMPLE_MS.min(poll) });
            // Studio's question coming in: back at the next panel frame (or when the beam lets it)
            if self.ask_ns != 0 || self.ask_out_ns != 0 {
                let next = if self.print_at > now { self.print_at } else { self.ask_drawn + self.pace.period };
                at((next.saturating_sub(now).div_ceil(1_000_000) as u32).clamp(1, ISLAND_ANIM_MS));
            }
            if self.ask_retire != AskRetire::Idle {
                at(ISLAND_ANIM_MS);
            }
        } else if self.focused && !self.off && self.voice.animating() {
            at(VOICE_ANIM_MS);
        }
        // over the app what moves on its own (the edge, the liquid) moves and is printed once a
        // panel frame: back at the next frame's start, or when the beam will have left the rows
        // of a print that waits for it; a closing held for the app under it, when it may wait no
        // longer
        if self.focused && !self.off && self.over_app {
            let moving = self.droplet.animates() || self.edge.printing() || self.drop_dirty || self.band_dirty || self.drop_force;
            if moving {
                // (with a beam, a moment into the frame: once it has left the band's and the
                // edge's rows, which then print at once, the liquid's further down still ahead of it)
                let lead = if self.pace.lines > 0 { (self.comp.top_rows.max(BAND_H) + display::BEAM_MARGIN) as u64 * self.pace.line_ns() } else { 0 };
                let next = self.printed_frame.max(self.stepped_frame) + self.pace.period + lead;
                let at_ns = if self.print_at > now { self.print_at.min(next) } else { next };
                at((at_ns.saturating_sub(now).div_ceil(1_000_000) as u32).clamp(1, ISLAND_ANIM_MS));
            }
            if self.droplet.waiting() {
                at((self.close_wait.saturating_sub(now).div_ceil(1_000_000) as u32).max(1));
            }
        }
        // the pad or a question has gone: back to tell the cable so when its last frame has too
        if self.ui.pass.usb && !self.usb_private_now() && (self.usb_private || now < self.usb_hold) {
            at(if self.usb_private { 1 } else { (self.usb_hold - now).div_ceil(1_000_000) as u32 });
        }
        if self.ui.pass.is_set() && !self.ui.pass.locked {
            let left = (self.touched_ns + trusted::AUTO_LOCK_NS).saturating_sub(now);
            at((left / 1_000_000).clamp(10, 60_000) as u32 + 1);
        }
        ms
    }

    /// Every report Touch has for Display while an overlay is up: they are
    /// all the system's (the scene routes nothing to a covered client).
    fn system_touches(&mut self, hw: &mut impl Board, now: u64) {
        self.clear_client_mt();
        for _ in 0..4 * TOUCH_REPORTS {
            let Some((x, y, down)) = hw.ring_next() else { break };
            self.sampled = Some((x, y, down));
            let _ = self.panel(x, y, down, now);
        }
        // Discard any MT snapshots recorded while covered so lockscreen/pad touches never leak.
        while hw.ring_mt_next().is_some() {}
        if !hw.ring_live() {
            if let Some((x, y, down)) = self.sample(hw) {
                let _ = self.panel(x, y, down, now);
            }
        }
    }

    fn primary_changed(&mut self, s: (i32, i32, bool)) -> Option<(i32, i32, bool)> {
        let changed = match self.sampled {
            Some((x, y, d)) => d != s.2 || (s.2 && (x, y) != (s.0, s.1)),
            None => s.2,
        };
        self.sampled = Some(s);
        changed.then_some(s)
    }

    /// Touch's state now, if it changed since the last sample: a press, a
    /// finger that moved, a release.
    fn sample(&mut self, hw: &mut impl Board) -> Option<(i32, i32, bool)> {
        let s = hw.sample()?;
        self.primary_changed(s)
    }

    /// The first call: what Storage says of the key block (a passcode locks
    /// the phone before anything is shown).
    fn start(&mut self, hw: &mut impl Board, now: u64) {
        if self.started {
            return;
        }
        self.started = true;
        let info = key_call(hw, vfsproto::UNLOCK, &[0; vfsproto::ENTROPY]);
        self.disk = info.is_some();
        self.vault_ready = info.as_ref().is_some_and(|i| i.state==State::Open && !i.pin_set);
        self.vault_lock_confirmed = false;
        self.vault_recovery_pending = false;
        self.ui.pass.boot(info, now);
    }

    /// Whether the Bluetooth service's pairing prompt may be up: the phone
    /// unlocked, no passcode pad, the screen on, the open apps in front with
    /// an app on screen, and that app the one it was shown over.
    fn pairing_allowed(&self) -> bool {
        let p = &self.ui.pass;
        let over = self.ui.prompt.filter(|a| a.by == BLUETOOTH).map_or(self.front_pid, |a| a.pid);
        !p.locked && p.step.is_none() && self.focused && !self.off && self.band.app && self.front_pid != 0 && over == self.front_pid
    }

    /// The Bluetooth service's calls (runtime/protocol.rs BLUETOOTH_COMPONENT):
    /// its pairing prompt, shown over the app in front, and the answer.
    fn bluetooth(&mut self, hw: &mut impl Board, m: Message) -> Message {
        let now = hw.now_ns();
        self.start(hw, now);
        if self.idle(hw, now) {
            self.settle(hw, now);
        }
        let r = match m.key {
            SCREEN_PROMPT if m.op != EXECUTE => Message::error(INVALID),
            SCREEN_PROMPT if m.value == 0 => {
                self.ui.withdraw_by(BLUETOOTH);
                self.bt_state = 0;
                Message::result(0)
            }
            SCREEN_PROMPT if m.value == trusted::CAP_PAIR => {
                let name = m.text();
                let mut ask = Ask::pair(self.front_pid, &name[..TITLE], &name[24..30], name[30]);
                ask.by = BLUETOOTH;
                if !self.pairing_allowed() || self.ui.snapshot_prompt || self.question_closing() {
                    Message::error(DENIED)
                } else if self.ui.prompt.is_some_and(|p| p.by != BLUETOOTH) {
                    // A consent prompt is up: the pairing waits for it.
                    Message::error(BUSY)
                } else if self.ui.ask(ask) {
                    self.bt_state = PROMPT_UP;
                    Message::result(0)
                } else {
                    Message::error(DENIED)
                }
            }
            SCREEN_SYNC => {
                // What the last touches and the Open Runtime's last SYNC changed.
                self.settle(hw, now);
                let mut r = Message::result(0);
                r.arg = self.bt_state;
                if self.bt_state != PROMPT_UP {
                    self.bt_state = 0;
                }
                r
            }
            _ => Message::error(INVALID),
        };
        self.settle(hw, now);
        r
    }

    fn sync(&mut self, hw: &mut impl Board, m: &Message, now: u64) -> Message {
        let asleep = m.value & SYNC_ASLEEP != 0;
        if asleep {
            self.close_credential_vault(hw);
            self.clear_snapshot();
            self.ui.pass.lock();
            self.revoke_screen_share(true);
        }
        let text = m.text();
        let mut band = Band { status: u32::from_le_bytes(m.data[24..28].try_into().unwrap()), studio: m.tail[7] & 2 != 0, ground: crate::protocol::sync_ground(m.value), title: [0; TITLE], len: 0, app: m.value & SYNC_APP != 0, installed: m.value & SYNC_INSTALLED != 0, indicators: 0 };
        band.indicators = (m.value & SYNC_MIC != 0) as u32 | ((m.value & SYNC_CAM != 0) as u32) << 1 | self.own_lamps();
        for &b in text[..TITLE].iter().take_while(|&&b| b != 0) {
            band.title[band.len] = trusted::clean(b);
            band.len += 1;
        }
        self.band = band;
        let counts = (m.arg & 0xffff, m.arg >> 16);
        if counts != self.counts {
            self.counts = counts;
            self.dirty = true;
        }
        let was_off = self.off;
        self.focus(m.value & SYNC_FOCUSED != 0 && !asleep);
        if was_off && !self.off {
            hw.set_brightness(self.brightness);
        }
        self.front_pid = u32::from_le_bytes([m.tail[0], m.tail[1], m.tail[2], m.tail[3]]);
        self.voice.update(m.tail[4], m.tail[5], m.tail[6], m.tail[7], m.data[31]);
        self.island.update([m.data[28], m.data[29], m.data[30], m.data[31]], m.tail[4] & VOICE_ACTIVE != 0);
        self.drop_top = m.tail[7] & 1 != 0;
        self.key_home = m.tail[7] & 4 != 0;
        // (never while a prompt or the screenshot's confirmation is up: its keys stay where
        // they were drawn)
        if self.ui.prompt.is_none() && !self.ui.snapshot_prompt && !self.question_closing() {
            // (Studio's prompts are only in the phone's Display: elsewhere the plain ones, and their keys)
            self.ui.studio = m.tail[7] & 2 != 0 && cfg!(band_over_app);
        }
        self.work(hw, now);
        let _ = self.idle(hw, now);
        Message::result(0)
    }

    /// The Open Runtime is in front now (or not). Coming to the front, its
    /// surface is shown below the band, and the band and any overlay are
    /// drawn again.
    fn focus(&mut self, on: bool) {
        if !on {
            self.focused = false;
            return;
        }
        let back = !self.focused || self.off || self.comp.scene.front() != OPEN;
        if !back {
            return;
        }
        self.focused = true;
        self.off = false;
        self.comp.scene.set_power(true);
        // A built-in app's gesture in progress is cancelled (it is not in front).
        let _ = self.comp.scene.set_front(OPEN, 1, 1);
        self.comp.scene.set_band(BAND_H);
        if self.question_closing() {
            self.comp.scene.set_cover(true);
        }
        // Everything of ours again: the client's rows from the surface, the
        // band and the overlay (drawn in `settle`).
        self.comp.scene.damage.add(Rect::new(0, 0, W, H));
        self.drawn_band = None;
        self.dirty = true;
    }

    fn show<B: Board>(&mut self, hw: &mut B, m: &Message) -> Message {
        // data[0]: the surface the frame is in (runtime/open/flip.rs).
        let buf = m.data[0] as usize;
        // whether this surface is all in DRAM is said with every SHOW: recorded before a denied
        // SHOW makes it the front, or a later GPU copy would trust that surface's earlier word
        if buf <= 1 {
            hw.set_open_gpu_dma(buf, m.data[1] != 0);
        }
        if !self.focused {
            if buf <= 1 && self.comp.layer.is_none() {
                self.comp.front = Some(buf);
            }
            return Message::error(DENIED);
        }
        let r = Rect::new(m.value & 0xffff, m.value >> 16, m.arg & 0xffff, m.arg >> 16);
        let saved = self.comp.budget;
        let shown = self.comp.present_open_with(hw, OPEN, r, buf, B::scan_line);
        // the agent's page handed over: its own ground, the colour its screen pours out in
        let agent = &self.band.title[..self.band.len] == b"AGENT";
        if (agent || self.agent_asked) && !matches!(shown, Err(Refusal::NotFront) | Err(Refusal::Invalid)) {
            self.page_handed = true;
            // (not while it is held from the bottom edge or runs back: the runtime puts the app
            // under it in the surface then, its title still the agent's)
            if agent && self.droplet.lip_p().is_none() {
                self.see_page(hw, buf, shown.is_ok());
            }
        }
        match shown {
            Ok(_) => {
                // a closing held for this frame: the app under it is in surface now, the liquid
                // runs back from this instant (and is printed in this call, `settle`, with what
                // the composition left under it: never the app's frame bare)
                if self.droplet.waiting() {
                    self.droplet.go();
                    self.droplet_ns = hw.now_ns();
                    self.drop_dirty = true;
                }
                // going back to 1 over the app under it: the agent's page is in the surface now
                self.droplet.page_in();
                if self.droplet.lip_p().is_some() && self.comp.pending.is_some() && hw.open_layer_alpha() && !hw.scanout_pair_ready() {
                    self.comp.pair_overlay = true;
                    self.drop_force = true;
                }
                let did_compose = self.comp.budget.frames != saved.frames;
                let mut a = Message::result(0);
                if did_compose {
                    a.arg = super::scene::ticks_us(self.comp.budget.last, self.comp.budget.ticks_per_ms);
                }
                a
            }
            // Only band rows: nothing of it is the client's to show.
            Err(Refusal::SystemRows) => Message::result(0),
            Err(Refusal::Covered) | Err(Refusal::Off) => Message::error(BUSY),
            Err(Refusal::NotFront) => Message::error(DENIED),
            Err(Refusal::Invalid) => Message::error(INVALID),
        }
    }

    fn put_report(out: &mut Message, idx: usize, b: [u8; 6]) {
        let at = idx * 6;
        for (k, v) in b.iter().enumerate() {
            let i = at + k;
            if i < 32 {
                out.data[i] = *v;
            } else if i < 40 {
                out.tail[i - 32] = *v;
            }
        }
    }

    fn clear_client_mt(&mut self) {
        self.client_slots = [TouchSlot::default(); TOUCH_SLOTS];
        self.client_slot_count = 0;
        self.client_primary_id = 0;
        self.client_any_down = false;
        self.mt_latched = false;
        self.mt_dirty = false;
    }

    fn route_mt_slots(&mut self, ms: &TouchSample, now: u64) {
        if ms.any_down {
            self.touched_ns = now;
        }
        let mut present_mask = 0u16;
        let mut routed = [TouchSlot::default(); TOUCH_SLOTS];
        let mut rcount = 0usize;
        let mut active_down = 0usize;
        for slot in &ms.slots[..ms.count.min(TOUCH_SLOTS)] {
            if slot.id < 16 {
                present_mask |= 1u16 << slot.id;
            }
            if let Route::Client(c) = self.comp.scene.route_slot(slot.id, slot.x, slot.y, slot.down) {
                if c == OPEN && self.focused && self.ui.mode() == Mode::App && rcount < TOUCH_SLOTS {
                    routed[rcount] = *slot;
                    rcount += 1;
                    if slot.down {
                        active_down += 1;
                    }
                }
            }
        }
        self.comp.scene.clear_stale_slots(present_mask);
        let allow_client = self.focused && self.ui.mode() == Mode::App && self.comp.scene.is_on() && !self.comp.scene.covered();
        if !allow_client {
            self.clear_client_mt();
            return;
        }
        self.client_any_down = active_down > 0;
        let was_latched = self.mt_latched;
        if active_down >= 2 {
            self.mt_latched = true;
        } else if active_down == 0 {
            self.mt_latched = false;
        }
        let changed = rcount != self.client_slot_count
            || routed[..rcount] != self.client_slots[..self.client_slot_count]
            || ms.primary_id != self.client_primary_id;
        self.client_slots = routed;
        self.client_slot_count = rcount;
        self.client_primary_id = ms.primary_id;
        if (self.mt_latched || was_latched) && changed {
            self.mt_dirty = true;
        }
    }

    fn touch_slots(&mut self) -> Message {
        let mut out = Message::result(0);
        if !self.focused || self.ui.mode() != Mode::App || !self.comp.scene.is_on() || self.comp.scene.covered() {
            self.clear_client_mt();
            return out;
        }
        self.mt_dirty = false;
        let n = self.client_slot_count.min(TOUCH_SLOTS);
        out.arg = (n as u32) | ((self.client_primary_id as u32) << 8);
        for k in 0..n {
            let s = self.client_slots[k];
            let mut b = [0u8; 6];
            b[..2].copy_from_slice(&(s.x.clamp(0, 0xffff) as u16).to_le_bytes());
            b[2..4].copy_from_slice(&(s.y.clamp(0, 0xffff) as u16).to_le_bytes());
            b[4] = s.id;
            b[5] = (s.down as u8) | ((s.ev & 7) << 1) | (s.p & 0xf0);
            Self::put_report(&mut out, k, b);
        }
        out
    }

    fn touches(&mut self, hw: &mut impl Board, m: &Message, now: u64) -> Message {
        if self.ui.snapshot_prompt {
            self.system_touches(hw, now);
            return Message::result(0);
        }
        let mut out = Message::result(0);
        let mut n = 0usize;
        let mut hw_times_us = [0u64; TOUCH_REPORTS];
        // b[5]: REPORT_CANCELLED, the contact was cancelled under it (a lift Display owes it,
        // not the finger's); 0x80 | slot, the primary contact's multi-touch slot
        let mut push = |x: i32, y: i32, down: bool, meta: u8, t_ns: u64, n: &mut usize| {
            let mut b = [0u8; 6];
            b[..2].copy_from_slice(&(x.clamp(0, 0xffff) as u16).to_le_bytes());
            b[2..4].copy_from_slice(&(y.clamp(0, 0xffff) as u16).to_le_bytes());
            b[4] = down as u8;
            b[5] = meta;
            Self::put_report(&mut out, *n, b);
            hw_times_us[*n] = if t_ns != 0 { (t_ns / 1000).max(1) } else { 0 };
            *n += 1;
        };
        // the contact Display cancelled under it ends before anything else is said (swipe
        // recognition 9: else the runtime holds a finger that lifted long ago, and the next
        // press reads as its move, so a swipe from the bottom edge is not seen)
        if let Some((x, y)) = self.lift_owed.take() {
            push(x, y, false, REPORT_CANCELLED, 0, &mut n);
        }
        // (a press on the band may be handed over: room for it and the move that hands it)
        let room = |n: usize, band: bool| n + (band as usize) < TOUCH_REPORTS;
        let mut ring_primary_seen = false;
        while room(n, self.band_press.is_some()) {
            let Some((x, y, down, slot_meta, t_ns)) = hw.ring_next_meta_ns() else { break };
            ring_primary_seen = true;
            self.sampled = Some((x, y, down));
            if let Some((x, y, down)) = self.panel(x, y, down, now) {
                if let Some((bx, by)) = self.band_down.take() {
                    push(bx, by, true, slot_meta, t_ns, &mut n);
                }
                push(x, y, down, slot_meta, t_ns, &mut n);
            }
        }
        let mut ring_mt_seen = false;
        while let Some(ms) = hw.ring_mt_next() {
            ring_mt_seen = true;
            self.route_mt_slots(&ms, now);
        }
        if m.value & TOUCH_SAMPLE != 0 && room(n, self.band_press.is_some())
            && !hw.touch_ring_authoritative() && !(hw.ring_live() && (ring_primary_seen || ring_mt_seen)) {
            if let Some(ms) = hw.sample_multi() {
                let meta = (ms.primary_id & 0x0f) | 0x80;
                if let Some(s) = self.primary_changed((ms.x, ms.y, ms.down)) {
                    // a lift sampled with a position of its own (the cable's injection says where
                    // it let go; a controller's lift says nothing, 0, 0): where it went since the
                    // last sample is a move first, else the lift is judged where the finger was
                    // last seen (agent-11: a 494-pt swipe read as its first step and 0 p/s)
                    let on_screen = (0..W as i32).contains(&s.0) && (0..H as i32).contains(&s.1);
                    if !s.2 && self.down && on_screen && (s.0, s.1) != (0, 0) && (s.0, s.1) != self.last_xy && room(n + 1, self.band_press.is_some()) {
                        if let Some((x, y, down)) = self.panel(s.0, s.1, true, now) {
                            if let Some((bx, by)) = self.band_down.take() {
                                push(bx, by, true, meta, 0, &mut n);
                            }
                            push(x, y, down, meta, 0, &mut n);
                        }
                    }
                    if let Some((x, y, down)) = self.panel(s.0, s.1, s.2, now) {
                        if let Some((bx, by)) = self.band_down.take() {
                            push(bx, by, true, meta, 0, &mut n);
                        }
                        push(x, y, down, meta, 0, &mut n);
                    }
                }
                self.route_mt_slots(&ms, now);
            }
        }
        pack_touch_times(n, &hw_times_us, &mut out.key, &mut out.arg, &mut out.tail[4..8]);
        out
    }

    /// A report from the panel. Some: the Open Runtime's to pass on.
    pub fn panel(&mut self, x: i32, y: i32, down: bool, now: u64) -> Option<(i32, i32, bool)> {
        let (x, y) = if down || x != 0 || y != 0 { self.last_xy = (x, y); (x, y) } else { self.last_xy };
        if down && !self.down {
            self.touched_ns = now;
        }
        self.down = down;
        // a press on the band handed to the app: the app's until it lifts (and then the band's
        // hold on the gesture ends too: its press was the system's when it came down, and a
        // grab left behind swallowed the next tap)
        if self.band_handed {
            if self.comp.scene.covered() || self.ui.mode() != Mode::App || !self.focused {
                self.band_handed = false;
                self.band_down = None;
                self.comp.scene.route(x, y, false, false, false);
                return None;
            }
            self.band_handed = down;
            if !down {
                self.comp.scene.route(x, y, false, false, false);
            }
            return self.focused.then_some((x, y, down));
        }
        if let Some(p) = self.band_press.filter(|_| down && cfg!(band_over_app) && self.focused && self.ui.mode() == Mode::App) {
            let (dx, dy) = (x - p.sx, y - p.sy);
            // (decided by the first way it goes: one that went sideways first stays the band's)
            if !p.moved && dy >= BAND_HANDOFF && dy > dx.abs() {
                self.band_press = None;
                self.band_handed = true;
                self.band_down = Some((p.sx, p.sy));
                return Some((x, y, down));
            }
        }
        match self.comp.scene.route(x, y, down, false, false) {
            Route::Client(c) if c == OPEN && self.focused => Some((x, y, down)),
            Route::System => {
                self.system_touch(x, y, down, now);
                None
            }
            _ => None,
        }
    }

    /// A touch that is the system's: an overlay's key or button, or a press
    /// on the band (held a second, it goes Home; short tap on left/right ear
    /// controls the voice session).
    fn system_touch(&mut self, x: i32, y: i32, down: bool, now: u64) {
        if self.question_closing() || (self.ui.mode() == Mode::Prompt && !self.prompt_armed) {
            return;
        }
        if self.ui.snapshot_prompt {
            if self.snapshot.state == SnapshotState::Waiting && self.snapshot.armed && now < self.snapshot.until {
                if let Some(button) = self.ui.taps.touch(trusted::snapshot_hit(x, y, self.ui.studio), down, now) {
                    if button == trusted::ALLOW {
                        self.snapshot.state = SnapshotState::Approved;
                        self.snapshot.until = now + SNAPSHOT_READ_NS;
                    } else {
                        if !self.snapshot.grant_prompt {
                            snapshot_rgb(|rgb| rgb.fill(0));
                        }
                        self.snapshot.state = SnapshotState::Declined;
                    }
                }
            }
            return;
        }
        if self.ui.mode() == Mode::App && self.droplet_touch(x, y, down, now) {
            return;
        }
        if self.ui.mode() != Mode::App {
            self.band_press = None;
            let acts = self.ui.touch(x, y, down, now);
            if acts != 0 && self.ui.pass.note == "WAIT" {
                self.events |= EV_WAITED;
            }
            self.apply(acts);
            return;
        }
        if down {
            match &mut self.band_press {
                None if (y as u32) < BAND_H => {
                    self.band_press = Some(BandPress { down_ns: now, sx: x, sy: y, moved: false });
                }
                Some(p) => {
                    let dx = x - p.sx;
                    let dy = y - p.sy;
                    if dx * dx + dy * dy > VOICE_TAP_SLOP_SQ {
                        p.moved = true;
                    }
                }
                _ => {}
            }
        } else if let Some(p) = self.band_press.take() {
            let dt = now.saturating_sub(p.down_ns);
            if dt >= HOLD_NS {
                self.events |= EV_HOME;
            } else if dt <= VOICE_TAP_MAX_NS && !p.moved && (p.sy as u32) < BAND_H {
                let dx = x - p.sx;
                let dy = y - p.sy;
                if self.screen_share.is_some() && dx * dx + dy * dy <= VOICE_TAP_SLOP_SQ && ui::screen_share_hit(p.sx, p.sy) {
                    self.revoke_screen_share(true);
                    return;
                }
                let debounced = self.last_voice_tap_ns == 0 || now.saturating_sub(self.last_voice_tap_ns) >= VOICE_TAP_DEBOUNCE_NS;
                if dx * dx + dy * dy <= VOICE_TAP_SLOP_SQ && debounced {
                    match ui::voice_ear_target(p.sx) {
                        1 => {
                            self.last_voice_tap_ns = now;
                            self.voice.trigger_flash(1);
                            self.events |= EV_VOICE_LEFT;
                        }
                        2 => {
                            self.last_voice_tap_ns = now;
                            self.voice.trigger_flash(2);
                            self.events |= EV_VOICE_RIGHT;
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    fn passcode(&mut self, hw: &mut impl Board, m: &Message) -> Message {
        let text = m.text();
        self.kek.copy_from_slice(&text[16..32]);
        let mut r = Message::result(0);
        let ok = if m.value == 1 {
            let salt: [u8; 16] = text[..16].try_into().unwrap_or([0; 16]);
            if salt.iter().all(|&b| b == salt[0]) {
                return Message::error(INVALID);
            }
            if self.ui.pass.locked || self.ui.pass.step.is_some() {
                return Message::error(DENIED);
            }
            let n = hw.kdf_iterations();
            self.ui.pass.new_iterations = n;
            r.arg = n;
            self.ui.pass.begin(Some(salt))
        } else {
            self.ui.pass.begin(None)
        };
        if ok { r } else { Message::error(DENIED) }
    }

    /// A slice of a running passcode check (the key block decides at its end).
    fn work(&mut self, hw: &mut impl Board, now: u64) {
        if !self.ui.pass.busy() {
            return;
        }
        let start = hw.now_ns();
        let kek = self.kek;
        let mut vault = KeyBlock { hw, kek, opened_credential:false };
        let mut acts = 0;
        while self.ui.pass.busy() && vault.hw.now_ns().saturating_sub(start) < SLICE_NS {
            acts |= self.ui.pass.work(500, now, &mut vault);
        }
        if vault.opened_credential && !self.ui.pass.locked {
            self.vault_ready=true;
            self.vault_lock_confirmed=false;
            self.vault_recovery_pending=false;
        }
        if acts != 0 && self.ui.pass.note == "WRONG PASSCODE" {
            self.events |= EV_WRONG;
        }
        self.apply(acts);
    }

    /// True while lock-screen biometric unlock is actively armed for polling.
    fn fp_armed(&self, now: u64) -> bool {
        self.ui.pass.locked
            && self.ui.pass.opened
            && self.ui.pass.step == Some(trusted::Step::Unlock)
            && !self.off
            && self.fp_unlock
            && self.fp_available
            && self.fp_failures < FP_MAX_FAILURES
            && self.ui.pass.not_before <= now
            && !self.ui.pass.busy()
    }

    /// Observe Fingerprint service's read-only status page and unlock on a fresh match
    /// once the volume is already open from a prior passcode entry since boot.
    fn check_fp(&mut self, hw: &mut impl Board, now: u64) {
        let locked = self.ui.pass.locked && self.ui.pass.step == Some(trusted::Step::Unlock);
        if locked != self.fp_was_locked {
            self.fp_was_locked = locked;
            self.fp_failures = 0;
            self.fp_note = "";
            if let Some(fp) = hw.fp_state() {
                self.fp_seen_seq = fp.event_seq;
            }
        }
        let Some(fp) = hw.fp_state() else {
            self.fp_available = false;
            return;
        };
        if fp.magic != FP_MAGIC {
            self.fp_available = false;
            return;
        }
        self.fp_available = fp.enrolled_cnt > 0;
        if !locked || self.off || !self.fp_unlock || !self.ui.pass.opened || !self.fp_available || self.ui.pass.busy() || self.ui.pass.not_before > now || self.fp_failures >= FP_MAX_FAILURES {
            self.fp_seen_seq = fp.event_seq;
            let want = if locked && !self.ui.pass.opened && self.fp_unlock && self.fp_available {
                "PASSCODE REQUIRED"
            } else if locked && self.fp_failures >= FP_MAX_FAILURES {
                "USE PASSCODE"
            } else {
                ""
            };
            if self.fp_note != want && (want.is_empty() || self.fp_note.is_empty() || self.fp_note == "TOUCH SENSOR TO UNLOCK" || self.fp_note == "TRY AGAIN" || self.fp_note == "TOUCH SENSOR FIRMLY") {
                self.fp_note = want;
                self.dirty |= locked;
            }
            return;
        }
        if self.fp_note.is_empty() && self.ui.mode() == Mode::Lock {
            self.fp_note = "TOUCH SENSOR TO UNLOCK";
            self.dirty = true;
        }
        if fp.event_seq == self.fp_seen_seq {
            return;
        }
        self.fp_seen_seq = fp.event_seq;
        if fp.op_kind != FP_CMD_IDENTIFY {
            return;
        }
        match fp.op_status {
            FP_OS_MATCH if fp.last_id != 0 => {
                if self.ui.pass.biometric_unlock() {
                    self.fp_failures = 0;
                    self.fp_was_locked = false;
                    self.fp_note = "";
                    self.dirty = true;
                }
            }
            FP_OS_NOMATCH => {
                self.fp_failures = self.fp_failures.saturating_add(1);
                self.fp_note = if self.fp_failures >= FP_MAX_FAILURES { "USE PASSCODE" } else { "TRY AGAIN" };
                self.dirty = true;
            }
            FP_OS_BAD_QUALITY => {
                self.fp_note = "TOUCH SENSOR FIRMLY";
                self.dirty = true;
            }
            _ => {}
        }
    }

    fn apply(&mut self, acts: u8) {
        if acts & trusted::CHANGED != 0 {
            self.events |= EV_CHANGED;
        }
        if acts & trusted::OPENED != 0 {
            self.events |= EV_OPENED;
        }
        if acts & trusted::REDRAW != 0 {
            self.dirty = true;
        }
        if acts & trusted::APPROVED != 0 {
            if let Some(s) = self.system.as_mut() {
                s.stage = SystemStage::Confirmed;
            }
        }
    }

    /// The prompt to install or try the owner's system that waits in Storage, to keep the one that
    /// is being tried, or to go back to the one before. The Open Runtime has no say in what it
    /// says: the Mac's name and the key's code are read from the manifest in Storage, and the yes
    /// is for that manifest alone. DENIED: not now
    /// (locked, asleep, another prompt or the pad is up); INVALID: Storage holds nothing to ask about.
    fn ask_system(&mut self, hw: &mut impl Board, pid: u32, cap: u32) -> Result<(), u32> {
        if pid == 0 || !self.focused || self.off || self.system.is_some()
            || self.ui.mode() != Mode::App || self.question_closing() || self.prompt_response_pending()
        {
            return Err(DENIED);
        }
        let (ask, manifest) = if cap == trusted::CAP_USB {
            if !self.disk {
                return Err(INVALID); // nowhere to keep the answer, now or later
            }
            // (known to be off: /data is open)
            if !self.ui.pass.opened || self.ui.pass.usb {
                return Err(DENIED);
            }
            (Ask::new(pid, cap, b"", false), [0; 32])
        } else if trusted::is_owner_cap(cap) {
            let mut bytes = [0u8; ota::OWNER_BLOCK];
            // (40 bytes a message: the last starts early enough to end with the manifest)
            for k in 0..bytes.len().div_ceil(40) {
                let at = (k * 40).min(bytes.len() - 40);
                let r = hw.owner_os(Message::new(STORAGE_OWNER_OS, 0, at as u32));
                if r.op != OK {
                    return Err(INVALID);
                }
                bytes[at..at + 40].copy_from_slice(&r.text());
            }
            let sha256 = |b: &[u8]| trusted::sha256(&[b]);
            let owner = ota::owner_block(&bytes).ok_or(INVALID)?;
            (Ask::owner_os(pid, cap, owner.name().as_bytes(), owner.code(sha256)), sha256(&bytes))
        } else {
            let possible = if cap == trusted::CAP_OS_KEEP { 4 } else { 2 };
            let r = hw.owner_os(Message::new(STORAGE_OWNER_OS + possible, 0, 0));
            if r.op != OK || r.value != 1 {
                return Err(INVALID);
            }
            (Ask::new(pid, cap, b"", false), [0; 32])
        };
        if !self.ui.ask(ask) {
            return Err(DENIED);
        }
        self.system = Some(SystemAsk { pid, cap, manifest, stage: SystemStage::Asked });
        Ok(())
    }

    /// The Open Runtime takes `pid`'s prompt down (0: whoever's), and the pad that followed it.
    fn withdraw(&mut self, pid: u32) {
        self.ui.withdraw(pid);
        if self.system.is_some_and(|s| s.pid == pid || pid == 0) {
            self.system = None;
            self.ui.pass.approve_off();
        }
    }

    /// The prompt about a whole system, from its answer on: the passcode, then Storage is told,
    /// and only when Storage took it does the Open Runtime hear yes. Storage takes it only for the
    /// manifest the prompt was worded from. The phone locking, the screen going off, a built-in
    /// app in front or the pad's CANCEL is a no. Keeping the system being tried asks for no
    /// passcode: that very image was allowed with it, nothing is installed or erased, and Settings
    /// still goes back. Storage marks the slot then and there, so that yes means it is kept.
    fn settle_system(&mut self, hw: &mut impl Board) {
        let Some(s) = self.system.as_mut() else { return };
        let here = !self.ui.pass.locked && self.focused && !self.off;
        let step = self.ui.pass.step;
        if here && s.stage == SystemStage::Asked && step.is_none() && self.ui.prompt.is_some_and(|p| trusted::is_system_cap(p.cap)) {
            return;
        }
        let keep = s.cap == trusted::CAP_OS_KEEP;
        if here && s.stage == SystemStage::Allowed && !keep && self.ui.pass.approve() {
            s.stage = SystemStage::Passcode;
            return;
        }
        if here && s.stage == SystemStage::Passcode && step == Some(trusted::Step::Approve) {
            return;
        }
        let yes = match s.stage {
            SystemStage::Allowed => keep || !self.ui.pass.is_set(),
            SystemStage::Confirmed => true,
            _ => false,
        };
        let s = *s;
        self.withdraw(s.pid);
        let allow = here && yes && if s.cap == trusted::CAP_USB {
            let on = |hw: &mut _, on: u8| key_call(hw, vfsproto::USB_ACCESS, &[on]).is_some_and(|i| i.state == State::Open && i.usb);
            self.ui.pass.usb = on(hw, 1);
            if !self.ui.pass.usb {
                // (not kept for certain: not left for a restart to find, either)
                on(hw, 0);
            }
            self.ui.pass.usb
        } else {
            let (request, value) = match s.cap {
                trusted::CAP_OWNER_OS => (1, 0),
                trusted::CAP_OWNER_TRY => (1, 1),
                trusted::CAP_OS_KEEP => (5, 0),
                _ => (3, 0),
            };
            let mut m = Message::new(STORAGE_OWNER_OS + request, 0, value);
            m.data = s.manifest;
            hw.owner_os(m).op == OK
        };
        self.events = self.events & !(EV_ALLOW | EV_CREDENTIAL_MIGRATION) | EV_ANSWER | if allow { EV_ALLOW } else { 0 };
        self.answered = s.pid;
    }

    /// USB access off: the cable is told first, then Storage.
    fn usb_off(&mut self, hw: &mut impl Board, now: u64) -> Message {
        self.ui.pass.usb = false;
        self.tell_usb(hw, now);
        if let Some(s) = self.system.filter(|s| s.cap == trusted::CAP_USB) {
            self.withdraw(s.pid);
        }
        match key_call(hw, vfsproto::USB_ACCESS, &[0]) {
            None => Message::result(0),
            Some(i) if i.state == State::Open && !i.usb => Message::result(0),
            _ => Message::error(INVALID),
        }
    }

    /// The band's lamps that are Display's alone: the screen share and USB access.
    fn own_lamps(&self) -> u32 {
        (self.screen_share.is_some() as u32) << 2 | (self.ui.pass.usb as u32) << 3
    }

    /// The lock screen, the pad or a question is on the glass, or may be.
    fn usb_private_now(&self) -> bool {
        // (a question of Studio's is there until it has gone down under the foot; what was there
        // when a built-in app took the front stays until we draw again)
        self.ui.mode() != Mode::App || self.question_closing() || (self.usb_private && !self.focused && !self.off)
    }

    /// Say what the cable may do now (protocol.rs USB_*). Called before anything is drawn, so a
    /// pad or a question is never on the glass while the cable may look or tap.
    fn tell_usb(&mut self, hw: &mut impl Board, now: u64) {
        let private = self.usb_private_now();
        let p = &self.ui.pass;
        if !private && self.usb_private {
            self.usb_hold = now + USB_HOLD_NS;
        }
        self.usb_private = private;
        let open = self.started && p.opened;
        let word = USB_TAG
            | (open && p.usb) as u32 * USB_ON
            | (open && !p.locked) as u32 * USB_UNLOCKED
            | (!private && now >= self.usb_hold) as u32 * USB_CLEAR
            | (open && self.disk && !p.is_set()) as u32 * USB_SETUP;
        if self.usb_word != Some(word) {
            self.usb_word = Some(word);
            hw.usb_access(word);
        }
    }

    /// After every request: overlays coming and going (covering the client
    /// or giving its rows back), an answered prompt, and the drawing.
    /// Lock acknowledgement travels on Display's independent Storage key window.
    fn close_credential_vault(&mut self, hw: &mut impl Board) {
        self.vault_ready = false;
        if !self.disk { return; }
        self.vault_recovery_pending = true;
        if !self.vault_lock_confirmed {
            self.vault_lock_confirmed = credential_lock(hw);
        }
    }

    fn can_recover_credential_vault(&self) -> bool {
        self.vault_recovery_pending && self.focused && !self.off
            && self.ui.pass.opened && !self.ui.pass.locked && !self.ui.pass.is_set()
    }

    fn sync_credential_vault(&mut self, hw: &mut impl Board) {
        if self.ui.pass.locked || self.off {
            self.close_credential_vault(hw);
        } else if self.can_recover_credential_vault() {
            // In a no-passcode setup Display independently reauthenticates
            // Storage on wake. Retry a failed lock first and retain pending
            // recovery until Storage acknowledges the unlock. PIN unlocks
            // still require the actual authenticated key-block operation.
            if !self.vault_lock_confirmed {
                self.vault_lock_confirmed = credential_lock(hw);
            }
            if self.vault_lock_confirmed && key_call(hw, vfsproto::UNLOCK, &[0; vfsproto::ENTROPY])
                .is_some_and(|i| i.state == State::Open && !i.pin_set) {
                self.vault_ready = true;
                self.vault_lock_confirmed = false;
                self.vault_recovery_pending = false;
            }
        }
    }

    fn settle<B: Board>(&mut self, hw: &mut B, now: u64) {
        self.sync_credential_vault(hw);
        self.check_fp(hw, now);
        if self.snapshot.state != SnapshotState::Idle && !self.snapshot_valid(now) {
            self.clear_snapshot();
        }
        if self.ui.snapshot_prompt && self.snapshot.state != SnapshotState::Waiting {
            self.ui.snapshot_prompt = false;
            self.reset_question_paint(now, self.ui.underlying_mode() == Mode::Prompt);
        }
        if let Some((pid, allow)) = self.ui.answer.take() {
            let cap = self.ui.answer_cap;
            if self.ui.answer_by == BLUETOOTH {
                // The Bluetooth service's: its next SYNC hears it, the Open Runtime never.
                self.bt_state = if allow { PROMPT_ALLOWED } else { PROMPT_REFUSED };
            } else if trusted::is_system_cap(cap) {
                if let Some(s) = self.system.as_mut() {
                    s.stage = if allow { SystemStage::Allowed } else { SystemStage::Refused };
                }
            } else {
                if trusted::is_screen_share_cap(cap) {
                    if allow && self.screen_share_prompt_allowed(pid) {
                        self.screen_share = Some(ScreenShare { pid, one_shot: cap == trusted::CAP_SCREEN_ONCE });
                        self.band_dirty = true;
                        self.dirty = true;
                    } else {
                        self.revoke_screen_share(false);
                    }
                }
                let migration = cap == trusted::CAP_CREDENTIAL_MIGRATION;
                let allow = allow && (!migration
                    || (self.screen_share_prompt_allowed(pid) && self.vault_ready && self.ui.pass.opened));
                self.events = self.events & !(EV_ALLOW | EV_CREDENTIAL_MIGRATION) | EV_ANSWER
                    | if allow { EV_ALLOW } else { 0 }
                    | if migration { EV_CREDENTIAL_MIGRATION } else { 0 };
                self.answered = pid;
            }
        }
        self.settle_system(hw);
        if let Some(p) = self.ui.prompt.filter(|p| p.by == 0 && !trusted::is_system_cap(p.cap)) {
            if !self.focused || self.off || self.ui.pass.locked || self.ui.pass.step.is_some()
                || ((trusted::is_screen_share_cap(p.cap) || p.cap == trusted::CAP_CREDENTIAL_MIGRATION)
                    && !self.screen_share_prompt_allowed(p.pid))
                || (p.cap == trusted::CAP_CREDENTIAL_MIGRATION && (!self.vault_ready || !self.ui.pass.opened))
            {
                self.ui.withdraw(p.pid);
                self.cancelled_prompt = p.pid;
                self.events |= EV_PROMPT_GONE;
            }
        }
        if !self.focused || self.off {
            if self.question_closing() {
                // A temporary focus loss can race with the final hardware
                // flip. Keep the closing gate for the next foreground app.
                // A power-off blank may also be pending. When there is no
                // passcode screen to take over, require a fresh replacement
                // on wake before exposing app input again.
                if self.off {
                    self.ask_out_ns = if self.ui.mode() == Mode::App { now.max(1) } else { 0 };
                    self.ask_retire = AskRetire::Idle;
                }
                self.comp.scene.set_cover(self.ui.mode() != Mode::App || self.droplet_cover);
            }
            self.ask_last = None;
        }
        // The Bluetooth service's prompt goes when its app leaves the front,
        // the phone locks, the pad comes up or the screen goes off.
        if self.ui.prompt.is_some_and(|p| p.by == BLUETOOTH) && !self.pairing_allowed() {
            self.ui.withdraw_by(BLUETOOTH);
            self.bt_state = PROMPT_GONE;
        }
        // Screen share never survives lock, passcode entry, screen off, or focus loss.
        if self.ui.pass.locked || self.ui.pass.step.is_some() || self.off || !self.focused {
            self.revoke_screen_share(true);
        } else if self.screen_share.is_some_and(|s| s.one_shot && s.pid != self.front_pid) {
            self.revoke_screen_share(true);
        }
        self.band.indicators = (self.band.indicators & 3) | self.own_lamps();
        let mode = self.ui.mode();
        if mode != self.shown {
            let from = self.shown;
            self.shown = mode;
            // Covered, the client's gesture in progress reaches no one; the
            // client's rows come back from its surface when the cover goes.
            self.comp.scene.set_cover(mode != Mode::App);
            if mode != Mode::App && self.band_handed {
                self.lift_owed = Some(self.last_xy);
            }
            self.band_handed = false;
            self.band_down = None;
            self.prompt_painted = false;
            self.prompt_armed = false;
            // A question arms only after its full paint and swap; other trusted UI retains its timing.
            self.ui.arm(now, self.down || self.ui.taps.held);
            self.dirty = true;
            self.clear = mode == Mode::Prompt && from != Mode::App && !self.ui.snapshot_prompt;
            self.scrim = mode == Mode::Prompt && from == Mode::App;
            // Studio's question over the app comes in on one movement (`ask_frame`); over the
            // lock screen or the pad it stands at once, as before
            self.ask_ns = if self.scrim && self.ui.studio && cfg!(band_over_app) { now.max(1) } else { 0 };
            self.ask_drawn = 0;
            // answered over the app: the question goes on its own way out (`ask_frame`), from where it stood
            // Even an unanimated question needs the replacement frame to
            // retire before granting the client another gesture.
            self.ask_retire = AskRetire::Idle;
            self.ask_out_ns = if from == Mode::Prompt && mode == Mode::App { now.max(1) } else { 0 };
            if self.focused && self.question_closing() {
                self.comp.scene.set_cover(true);
            }
            self.band_press = None;
        }
        let wait = self.ui.pass.not_before.saturating_sub(now).div_ceil(1_000_000_000);
        if wait != self.wait {
            self.wait = wait;
            self.dirty |= mode != Mode::App;
        }
        // The band over the app (the owner, 3 December: "it should flow beyond that, at the whole
        // screen"): on a board whose app rows are copied, or with alpha-blended `DMA0`, the app has
        // every row, and the band is the time, charge, and lamps over its pixels. System UI keeps its own band.
        // When focus is lost the alpha app layer may be copied into
        // scanout before the next classic client presents. Its pixels must
        // stop below the trusted band on that transition as well.
        self.over_app = cfg!(band_over_app) && self.focused && !self.off
            && mode == Mode::App && (!hw.has_open_layer() || hw.open_layer_alpha());
        self.comp.scene.set_band(BAND_H);
        self.comp.scene.set_under(self.over_app);
        self.comp.top_rows = if self.over_app && self.voice.active && self.voice.style == ui::VoiceStyle::Edge {
            ui::CORNER_ROWS
        } else {
            0
        };
        if mode == Mode::App && self.focused && !self.off {
            self.voice.step(now);
        }
        // the panel's frame now: over the app, what moves on its own (the edge, the liquid) moves
        // once a frame, and is printed once a frame (agent-9)
        let shown = self.over_app && self.focused && !self.off;
        // (the clock read with the line: `now` is when the call began, and a present may have
        // taken milliseconds since)
        let line = if shown { hw.scan_line() } else { None };
        let at = if line.is_some() { hw.now_ns() } else { now };
        let line = self.pace.read(line, at);
        self.frame_now = self.pace.frame(at, line, self.printed_frame);
        let fresh = shown && self.pace.after(self.frame_now, self.stepped_frame);
        if fresh {
            self.stepped_frame = self.frame_now;
        }
        if self.over_app && self.voice.dirty {
            // (the bars over the app are its histories: a new one is a new print of the band)
            self.voice.dirty = false;
            self.band_dirty = true;
        }
        // the edge: the agent is there with it as its form, on a board whose band is printed over
        // the app (the band's time and charge give way to it)
        // (9 Dec, night, the owner: "get rid of the agent scooping around the phone; I just want the agent
        // sitting there like we had it, just a liquid thing on the side"; faceplate edgeSpan 'drop') the
        // droplet alone: nothing is poured round the screen
        let edge_on = POUR_ROUND && self.over_app && self.island.edged && self.focused && !self.off;
        self.band_dirty |= edge_on != self.edge_on;
        self.edge_on = edge_on;
        self.settle_droplet(mode, now, fresh);
        self.settle_edge(mode, now, fresh);
        self.tell_usb(hw, now);
        // The hardware layer (planes.rs) off before system UI is drawn under
        // it, and while the Open Runtime is not in front or the screen is
        // off; on again once the client's rows are its own.
        self.comp.sync_layer(hw, if self.focused && !self.off && !self.question_closing() { OPEN } else { 0 });
        if !self.over_app || !hw.open_layer_alpha() || self.comp.layer.is_none() || self.question_closing() {
            self.alpha_band_live = false;
        }
        self.draw(hw, mode, now);
    }

    /// The liquid round the screen: it pours out of the droplet while the agent is there with the
    /// edge as its form and the droplet stands at rest (not in the agent's own screen: the owner,
    /// "the keyboard scooping around the edge should no longer be the case"), drains back into it
    /// when the agent goes, and is gone at once when the agent's screen pours over it.
    #[inline(never)]
    fn settle_edge(&mut self, mode: Mode, now: u64, fresh: bool) {
        let shown = self.over_app && self.focused && !self.off && mode == Mode::App;
        if self.edge_on && shown && self.voice.active && matches!(self.droplet.phase, ui::droplet::SHOWN | ui::droplet::HELD) && &self.band.title[..self.band.len] != b"AGENT" {
            if !self.edge.visible() {
                self.edge_ns = now;
            }
            self.edge.start();
        } else if self.droplet.covers() {
            // (the pour covers it: nothing of it is given back)
            self.edge.cut(false);
        } else if !shown || &self.band.title[..self.band.len] == b"AGENT" {
            self.edge.cut(true);
        } else {
            self.edge.stop();
        }
        self.droplet.calm = self.edge.visible();
        if fresh && self.edge.printing() {
            let dt = (now.saturating_sub(self.edge_ns) as f32 * 1e-9).clamp(0.0, 0.05);
            self.edge_ns = now;
            self.edge.phase = match self.island.phase {
                ui::PHASE_THINKING => ui::edge::THINKING,
                ui::PHASE_SPEAKING => ui::edge::SPEAKING,
                _ => ui::edge::LISTENING,
            };
            // the agent's voice while it speaks, yours while it listens (os/agent.js `push`)
            self.edge.push(if self.island.phase == ui::PHASE_SPEAKING { self.voice.out_env } else { self.voice.in_env });
            self.edge.step(dt, &self.droplet.outline(), self.droplet.top());
            self.drop_dirty = true;
        }
        self.comp.ring = self.edge.frame();
    }

    /// The droplet beside the power key: out of the edge while the agent is there and its page
    /// is not in front; while it fills the screen on its way to that page, the app's frames are
    /// held back. `fresh`: a new panel frame, in which it moves on (once a frame).
    // (never inlined: its springs' locals stay off the frame `settle` keeps while it prints)
    #[inline(never)]
    fn settle_droplet(&mut self, mode: Mode, now: u64, fresh: bool) {
        let agent_front = &self.band.title[..self.band.len] == b"AGENT";
        // (the agent gone, it waits for the liquid round the screen to drain back into it: one
        // movement into the edge)
        // (9 Dec: not on Home while the agent's key stands at its foot, Faceplate os/agentkey.js:
        // the key says what the agent does there, and a tap on it opens the agent)
        let want = self.over_app && self.focused && !self.off && mode == Mode::App && (self.voice.active || self.edge.draining()) && !agent_front && !self.key_home;
        let before = (self.droplet.phase, self.droplet.visible(), self.droplet.waiting());
        self.droplet.set_top(self.drop_top);
        // the agent's page has left (its key, or the power key pressed twice): it runs back into
        // the liquid in one movement, and the liquid with it into the edge if the agent has gone
        // too (rounds 33 and 34)
        // Left from the bottom edge, its closing began at the finger's release (SCREEN_LIP) and
        // goes on as it is; left otherwise while a finger held it, it closes from where it stood
        let lip_closing = self.droplet.phase == ui::droplet::CLOSING;
        if self.agent_was_front && !agent_front && !lip_closing && self.over_app && self.focused && !self.off && mode == Mode::App {
            match self.droplet.tracked() {
                Some((p, v)) => self.droplet.close_from(!self.voice.active, p, v),
                None => self.droplet.close(!self.voice.active),
            }
            // held until the app now in front has handed over a frame (what is given back around
            // the liquid comes from its surface, which until then holds the agent's last frame),
            // two panel frames at most; then it runs from its first instant (`go`). While it waits
            // nothing of it is printed: the agent's last frame stays on the screen as it was, not
            // a flat tone a moment before anything moves (diag-agent MISSED)
            self.droplet.hold();
            self.close_wait = now + CLOSE_WAIT_NS;
            self.droplet_ns = now;
        }
        if self.droplet.phase == ui::droplet::TRACK && !(self.over_app && self.focused && !self.off && mode == Mode::App) {
            // held from the bottom edge when system UI came over it or the screen went off: no
            // finger holds it now, it goes back to 1
            self.droplet.track_back(0.0, true);
        }
        if self.droplet.waiting() && now >= self.close_wait {
            self.droplet.go();
            self.droplet_ns = now;
        }
        self.agent_was_front = agent_front;
        self.droplet.set_answered(self.island.answered);
        if !self.voice.active {
            self.droplet.go_too();
        }
        // (the liquid edge its form: calm from its first frame out, os/agent.js `show`; Studio's
        // dots white)
        self.droplet.calm = self.edge_on || self.edge.visible();
        self.droplet.dots_ink = if self.band.studio { 0xffff_ffff } else { ui::DOTS_ACCENT };
        if want {
            self.droplet.show();
        } else if !self.droplet.covers() {
            self.droplet.hide();
        }
        if agent_front || !self.droplet.covers() {
            self.agent_asked = false;
        }
        if !agent_front && !self.agent_asked {
            self.page_handed = false;
        }
        // the agent's page fades in only once it is in the surface (the runtime may say the agent
        // is in front a pass before it hands its page over: the fade would show the app under it)
        if !agent_front {
            self.front_since = 0;
        } else if self.front_since == 0 {
            self.front_since = now.max(1);
        }
        if agent_front && (self.page_handed || now.saturating_sub(self.front_since) >= PAGE_WAIT_NS) {
            self.droplet.fade();
        }
        // the black gives way to the agent's screen as it pours: its page's own ground as Display
        // saw it; never changed while it pours, closes or is held. Not seen yet (the first time
        // after a start, or since the agent's look changed), it stays the liquid's own black and
        // the page fades in over it: the tone the agent tells is its island's, a light grey on the
        // light look over a dark page, and a pour in it flooded the screen light before the page
        // came (diag-agent MISSED, the flash "as if broken")
        if matches!(self.droplet.phase, ui::droplet::HIDDEN | ui::droplet::SHOWN | ui::droplet::HELD) {
            self.droplet.tone = match self.page_tone {
                Some((seen, told)) if told == self.island.tone => seen,
                _ => 0xff00_0000,
            };
        }
        // it moves on once a panel frame, by the time since it last did (or since what it does
        // now began: a release, a lip, a closing let go)
        if fresh && self.droplet.visible() {
            let dt = (now.saturating_sub(self.droplet_ns) as f32 * 1e-9).clamp(0.0, 0.05);
            self.droplet_ns = now;
            if self.droplet.step(dt) {
                self.drop_dirty = true;
            }
        } else if !self.droplet.animates() {
            self.droplet_ns = now;
        }
        if before != (self.droplet.phase, self.droplet.visible(), self.droplet.waiting()) {
            self.drop_dirty = true;
        }
        let cover = self.droplet.covers();
        if cover != self.droplet_cover {
            self.droplet_cover = cover;
            if cover && self.comp.layer.is_some() {
                // sync_layer copies the bare app into scanout, replacing the entire
                // alpha overlay. Rebuild the tab and header with that copy (even
                // if deferred until a flip retires). Neither the swept spans nor
                // edge blending may assume any of the held tab survived.
                *printed() = ui::Droplet::new();
                self.drop_force = true;
            }
            // covered, the app's contact under it reaches no one: it is owed a lift
            let cancelled = self.comp.scene.set_cover(cover || mode != Mode::App || (self.focused && self.question_closing()));
            if cancelled == Some(OPEN) || (cover && self.band_handed) {
                self.lift_owed = Some(self.last_xy);
            }
            if cover {
                self.band_handed = false;
                self.band_down = None;
            }
            self.drop_dirty = true;
        }
        let claim = self.droplet.hit().map_or(Rect::new(0, 0, 0, 0), |(x0, y0, x1, y1)| Rect::new(x0, y0, x1, y1));
        self.comp.scene.set_claim(claim);
        // the liquid as it stands and as it was printed: the composition never copies the app's
        // pixels bare there (agent-4); it leaves them to the overlay's print
        let (x0, y0, x1, y1) = self.droplet.bounds();
        let now_rect = if self.droplet.visible() { Rect::new(x0, y0, x1, y1) } else { Rect::new(0, 0, 0, 0) };
        self.comp.overlay = if cover { Rect::new(0, 0, 0, 0) } else { now_rect.bound(&self.printed_rect()) };
    }

    /// What of the droplet the last print put on the screen (empty: nothing of it).
    fn printed_rect(&self) -> Rect {
        let d = &*printed();
        if d.visible() && d.alpha() > 0.0 {
            let (x0, y0, x1, y1) = d.bounds();
            Rect::new(x0, y0, x1, y1)
        } else {
            Rect::new(0, 0, 0, 0)
        }
    }

    /// The agent's page was handed over in surface `buf` (`shown`: and composed): its own ground,
    /// the colour its screen pours out in and runs back in (os.css `.os-agentwin`; the tone the
    /// agent tells is its island's, a light grey over a dark page: the pour flooded the screen
    /// light and crossfaded, diag-agent MISSED). Read where the page is ground in every layout,
    /// 3 logical px in from each side at mid height, three points agreeing at least two.
    fn see_page<B: Board>(&mut self, hw: &mut B, buf: usize, shown: bool) {
        const AT: [(u32, u32); 3] = [(6, 600), (6, 1000), (W - 7, 800)];
        let mut px = [0u32; 3];
        if hw.open_surface_rows(buf, 0, 0).is_some() {
            for (k, &(x, y)) in AT.iter().enumerate() {
                let Some(s) = hw.open_surface_rows(buf, y, y + 1) else { return };
                px[k] = s.get((y * W + x) as usize).copied().unwrap_or(0);
            }
        } else if shown && AT.iter().all(|&(x, y)| printed().cover(x, y) <= 0.0 && self.droplet.cover(x, y) <= 0.0) {
            // (no surface to read: scanout, where the page is shown bare)
            let s = hw.scanout();
            for (k, &(x, y)) in AT.iter().enumerate() {
                px[k] = s.get((y * W + x) as usize).copied().unwrap_or(0);
            }
        } else {
            return;
        }
        let seen = if px[0] == px[1] || px[0] == px[2] { px[0] } else if px[1] == px[2] { px[1] } else { return };
        self.page_tone = Some((0xff00_0000 | seen, self.island.tone));
    }

    /// The agent's screen held from the bottom edge (SCREEN_LIP; os/agent.js `lip`): the Open
    /// Runtime follows the finger and keeps the agent in front while it drags; the screen is the
    /// liquid's outline at the finger's p, drawn here over what its surface holds (the agent's
    /// page from SEEN_FROM up, the app under it below). Let go, it goes back to 1 on the sheet
    /// spring or closes from where it stands at the hand's speed, and only then does the
    /// runtime hand over to the app under it.
    fn lip(&mut self, m: &Message, now: u64) -> Message {
        let agent_front = &self.band.title[..self.band.len] == b"AGENT";
        let able = self.over_app && self.focused && !self.off && self.ui.mode() == Mode::App
            && !self.question_closing();
        let x = f32::from_bits(m.arg);
        if !x.is_finite() {
            return Message::error(INVALID);
        }
        let held = self.droplet.tracked().is_some();
        // printed at once when the runtime asks (the first hold, a change of what the surface
        // holds, a release), in the order of the beam and never reading scanout (agent-8, 11);
        // a finger's every move is printed once a panel frame
        let mut now_print = m.data[1] != 0 || m.value != LIP_HOLD;
        match m.value {
            LIP_HOLD if able && (agent_front || held) => {
                now_print |= self.droplet.phase != ui::droplet::TRACK;
                let _ = self.droplet.track(x.clamp(-2.0, 2.0), !self.voice.active);
            }
            LIP_BACK if held => self.droplet.track_back(x, m.data[0] != 0),
            LIP_CLOSE if held => {
                self.droplet.track_close(x);
                if m.data[0] == 0 {
                    // the surface still holds the agent's page: held whole until the app under it
                    // hands over a frame (two panel frames at most), as any closing is
                    self.droplet.hold();
                    self.close_wait = now + CLOSE_WAIT_NS;
                }
            }
            LIP_HOLD | LIP_BACK | LIP_CLOSE => return Message::error(DENIED),
            _ => return Message::error(INVALID),
        }
        // what it does next begins now
        self.droplet_ns = now;
        self.drop_dirty = true;
        self.drop_force |= now_print;
        let mut r = Message::result(0);
        r.arg = self.droplet.tracked().map_or(0.0f32, |(p, _)| p).to_bits();
        r
    }

    /// A finger on the droplet: taken, pulled in, let go (true if it was the droplet's).
    fn droplet_touch(&mut self, x: i32, y: i32, down: bool, now: u64) -> bool {
        if self.band_press.is_some() {
            return false;
        }
        let (lx, ly) = (x as f32 / 2.0, y as f32 / 2.0);
        if self.droplet.phase == ui::droplet::HELD {
            // seconds since the press, exact whatever the uptime
            let t = now.saturating_sub(self.droplet_t0) as f32 * 1e-9;
            if down {
                // the finger's latest place, printed with the panel's next frame (the controller
                // reports about 250 a second: agent-9)
                self.droplet.drag(lx, ly, t);
            } else {
                match self.droplet.release(t) {
                    ui::droplet::OPEN => self.events |= EV_AGENT_OPEN,
                    // pushed back into the edge (round 32): the agent goes away
                    ui::droplet::AWAY => self.events |= EV_AGENT_AWAY,
                    _ => {}
                }
                // what it does now (pour, leave, return) begins at the lift, not at the last pass
                self.droplet_ns = now;
            }
            self.drop_dirty = true;
            return true;
        }
        if down && self.droplet.press(lx, ly, 0.0) {
            self.droplet_t0 = now;
            self.drop_dirty = true;
            return true;
        }
        false
    }

    /// The band and the liquid over the app (a board without a hardware layer), in one pass:
    /// what the composition left to them (the app's rows under the band, its pixels under the
    /// liquid) at once, and what moved once a panel frame. Each row is composed once, in
    /// Display's own memory from the app's surface where the board lets Display read it, and
    /// written to scanout in one go: no frame shows the app's pixels where the liquid stands, a
    /// row half printed, or the band's rows a state ahead of the rest, and scanout is never read
    /// (agent-4, 5, 6, 8, 10). Rows go in the beam's order; a print that can wait (nothing the
    /// composition left) waits until the beam is clear of its rows (agent-9).
    // (never inlined into `settle`: its frame would be on every path through it, the app's
    // frames' copy and its wait for the beam included, and Display's stack is two pages)
    #[inline(never)]
    fn print_overlays<B: Board>(&mut self, hw: &mut B, mode: Mode, now: u64) {
        // (the buffer to write is still waiting for its flip: next time, with all that is dirty)
        if !hw.scanout_ready() || (self.comp.pair_overlay && !hw.scanout_pair_ready()) {
            return;
        }
        // the liquid over the client's rows: no layer over scanout while it shows unless hardware
        // alpha-blends DMA0 over VIG0 (otherwise the layer's rows are given back first: sync_layer)
        if !self.comp.overlay.is_empty() && self.comp.layer.is_some() && !hw.open_layer_alpha() {
            self.comp.sync_layer(hw, OPEN);
        }
        let alpha_layer = hw.open_layer_alpha() && self.comp.layer.is_some();
        let entering_alpha = alpha_layer && !self.alpha_band_live;
        if entering_alpha {
            self.band_dirty = true;
            self.drawn_band = None;
            if self.droplet.visible() {
                self.drop_dirty = true;
                self.drop_force = true;
            }
        }
        let Some(buf) = self.comp.shown_buf() else {
            self.comp.overlay_left = Rect::new(0, 0, 0, 0);
            self.comp.overlay_wanted = false;
            self.comp.ring_left = false;
            return;
        };
        let band = (mode, self.band);
        if self.drawn_band != Some(band) {
            self.band_dirty = true;
        }
        // A layer copy loses the whole header. Otherwise only the advancing
        // shape needs painting on copied scanout.
        let launching = self.droplet.phase == ui::droplet::LAUNCH;
        let keep_header = self.drop_force || (alpha_layer && (self.voice.active || self.band.indicators & 7 != 0));
        let left = self.comp.overlay_left;
        let top = self.comp.top_wanted;
        let ring_left = self.comp.ring_left;
        // (pouring, the band's rows wait for the fade: they do not make a print that cannot wait)
        let app = !left.is_empty() || (top && (!launching || keep_header)) || ring_left;
        let force = self.drop_force || entering_alpha;
        let due = (self.band_dirty || self.drop_dirty) && (self.pace.after(self.frame_now, self.printed_frame) || (self.print_at != 0 && now >= self.print_at));
        // On Fogona the old mask is in uncached scanout. Reading it back
        // across the full row envelope costs more than writing a fresh one.
        // This includes voice-only updates between touch reports. Otherwise
        // even a tiny change to the header first reads the entire old mask.
        let replace = alpha_layer && hw.scanout_double_buffered() && self.droplet.lip_p().is_some() && !self.droplet.waiting();
        if !app && !force && !due {
            if !replace {
                hw.scanout_sync_back();
            }
            return;
        }
        let drawn_now = self.droplet.visible() && !self.droplet.waiting();
        let was = printed().visible() && printed().alpha() > 0.0;
        let top_drop = (drawn_now && self.droplet.top()) || (was && printed().top());
        let (band_want, drop_want) = (self.band_dirty || top, self.drop_dirty || force || ring_left);
        let job = job_buf();
        // (pouring, the band's rows are not given back: the surface holds the agent's page by
        // now, and the pour covers them as it comes, agent-7; they are when it fades)
        job.band = if launching { keep_header } else { band_want };
        // Restore the old extra rows once on end/style change, even on a still app.
        let rows_rendered = BAND_H.max(self.comp.top_rows);
        job.band_rows = rows_rendered.max(self.printed_rows);
        job.palette = self.palette;
        job.voice = self.voice.render();
        job.left = left;
        // (a closing that waits keeps the screen as it is: nothing of it moves until it goes)
        job.drop = drop_want && !self.droplet.waiting();
        // the liquid round the screen with it
        job.ring = job.drop && self.edge.printing();
        job.whole = ring_left;
        job.swept = !top_drop && drawn_now && was && self.droplet.colour() == printed().colour() && self.droplet.alpha() >= 1.0 && printed().alpha() >= 1.0;
        job.launching = launching;
        job.now = drawn_now;
        job.was = was;
        job.hold = self.droplet.waiting();
        job.top = top_drop;
        job.on = self.droplet.outline();
        job.ow = printed().outline();
        job.dn = if drawn_now { ui::dots_box(&self.droplet) } else { None };
        job.dw = if was { ui::dots_box(printed()) } else { None };
        job.buf = buf;
        job.alpha_overlay = alpha_layer;
        job.cached = hw.open_surface_rows(buf, 0, 0).is_some();
        if replace {
            job.band = true;
            job.drop = true;
        }
        let (jb, jd) = (job.band, job.drop);
        // its rows: the band's, and the liquid's as it stands and as it was printed
        let band_span = if jb { (0, job.band_rows) } else { (H, 0) };
        let mut drop_span = (H, 0);
        if !left.is_empty() {
            drop_span = hull(drop_span, (left.y0, left.y1));
        }
        if job.ring || self.comp.ring != [0; 4] {
            drop_span = (0, H);
        }
        if jd || alpha_layer {
            if drawn_now {
                let (_, a, _, b) = self.droplet.bounds();
                drop_span = hull(drop_span, (a, b));
            }
            if was {
                let (_, a, _, b) = printed().bounds();
                drop_span = hull(drop_span, (a, b));
            }
        }
        let height = rows_rendered.max(drop_span.1).min(H);
        if alpha_layer {
            hw.set_overlay_height(height);
        }
        if !replace {
            hw.scanout_sync_back();
        }
        if job.top {
            let c = cols();
            if drawn_now { ui::reach_columns(&self.droplet, &mut c[0]) } else { c[0].fill(0.0) }
            if was { ui::reach_columns(printed(), &mut c[1]) } else { c[1].fill(0.0) }
        }
        // the band's print, worked out once a print from what will lie under it (agent-5)
        if jb || (launching && jd) {
            job.palette = self.header_colors(hw, job);
            self.palette = job.palette;
        }
        let t0 = hw.ticks();
        let mut pixels = 0u64;
        let (mut band_done, mut drop_done) = (false, false);
        let mut rows = (H, 0);
        if replace {
            let c = cols();
            let cn = if job.top { Some(&c[0][..]) } else { None };
            for y in 0..height {
                pixels += self.compose_row(hw, y, 0, W, job, cn, y < job.band_rows) as u64;
            }
            rows = (0, height);
            (band_done, drop_done) = (true, true);
        } else if app || force {
            // what the composition left is given back now (the rest of the frame is on the
            // screen already): in the beam's order, never waiting long (no wait on double-buffered `SCANOUT[back]`)
            let (y0, y1) = hull(band_span, drop_span);
            if hw.scanout_double_buffered() {
                for y in y0..y1 {
                    pixels += self.print_row(hw, y, job) as u64;
                }
            } else {
                beam_write(hw, B::scan_line, y0, y1.max(y0), |hw, a, b| {
                    for y in a..b {
                        pixels += self.print_row(hw, y, job) as u64;
                    }
                });
            }
            rows = (y0, y1);
            (band_done, drop_done) = (jb, jd);
        } else {
            // once a panel frame: each group of rows when the beam is clear of them (the band's
            // and the liquid's on their own when they lie far apart)
            let apart = jb && jd && drop_span.0 > band_span.1 + 64;
            let groups = if apart {
                [(band_span, true, false), (drop_span, false, true)]
            } else {
                [(hull(band_span, drop_span), jb, jd), ((H, 0), false, false)]
            };
            self.print_at = 0;
            job.left = Rect::new(0, 0, 0, 0);
            for ((y0, y1), b, d) in groups {
                if !(b || d) {
                    continue;
                }
                (job.band, job.drop) = (b && jb, d && jd);
                if y0 < y1 && !self.beam_ready(hw, y0, y1, job) {
                    continue;
                }
                let tg = hw.ticks();
                let (mut gp, mut wrows) = (0u64, 0u64);
                for y in y0..y1 {
                    let n = self.print_row(hw, y, job) as u64;
                    gp += n;
                    wrows += (n > 0) as u64;
                }
                let spent = hw.ticks().wrapping_sub(tg);
                self.learn(hw, spent, gp, wrows);
                pixels += gp;
                rows = hull(rows, (y0, y1));
                band_done |= job.band;
                drop_done |= job.drop;
            }
            (job.band, job.drop) = (jb, jd);
        }
        // (with page-flipped scanout, the rows written go to the buffer shown next: the flip
        // copies them into the other one before it is written again)
        if replace {
            hw.scanout_replaced_overlay(height);
        } else if rows.0 < rows.1 {
            hw.scanout_wrote(Rect::new(0, rows.0, W, rows.1));
        }
        if band_done {
            self.printed_rows = rows_rendered;
            self.band_dirty = false;
            self.drawn_band = Some(band);
            self.comp.top_wanted = false;
            if alpha_layer {
                self.alpha_band_live = true;
            }
        } else if !band_want {
            self.drawn_band = Some(band);
        }
        if drop_done {
            self.drop_dirty = false;
            self.drop_force = false;
            *printed() = self.droplet;
            if job.ring {
                self.edge.printed();
                self.comp.ring = self.edge.frame();
            }
        } else if !drop_want {
            self.drop_force = false;
        }
        if app || force {
            self.comp.overlay_left = Rect::new(0, 0, 0, 0);
            self.comp.overlay_wanted = false;
            self.comp.ring_left = false;
            self.drop_force = false;
        }
        if (band_done || !jb) && (drop_done || !jd) {
            self.printed_frame = self.frame_now;
            self.print_at = 0;
        }
        if pixels == 0 && rows.0 >= rows.1 {
            // (nothing to write after all: a waiting closing, a group the beam put off)
            return;
        }
        let ticks = hw.ticks().wrapping_sub(t0);
        let per = hw.ticks_per_ms();
        self.print_us = super::scene::ticks_us(ticks, per);
        self.print_most_us = self.print_most_us.max(self.print_us);
        self.prints = self.prints.wrapping_add(1);
        self.comp.noted(hw, t0, pixels, rows.0, rows.1);
    }

    /// Rows y0..y1 of print `j` may be printed now, every row of it reaching the panel in the
    /// same frame (`display::beam_fit`): no beam to keep to; the beam far enough above them, or
    /// gone round past them, that the print, top down, stays ahead of it at the pace its rows
    /// take at the most (measured, `learn`); or, while the beam is on them, once it has left
    /// them (never with the beam on its rows: a print quicker than thought would catch it up, a
    /// seam between two states). Waited for here when that is within SPIN_NS; else false, and
    /// Display comes back when it will be (`print_at`).
    fn beam_ready<B: Board>(&mut self, hw: &mut B, y0: u32, y1: u32, j: &Job) -> bool {
        if hw.scanout_double_buffered() {
            return true;
        }
        let line = hw.scan_line();
        let t = hw.now_ns();
        let Some((line, lines)) = self.pace.read(line, t) else { return true };
        let line_ns = self.pace.line_ns();
        // what each row will take at the most: its pixels at what a pixel was measured to cost
        // and a row's own cost, a fourth more
        let (px_ps, row_ns) = (self.px_ps as u64, self.row_ns as u64);
        let need = display::beam_need(
            line_ns,
            |k| {
                let n: u32 = self.row_spans(y0 + k, j).iter().map(|&(a, b)| b.saturating_sub(a)).sum();
                if n == 0 { 0 } else { (row_ns + n as u64 * px_ps / 1000) * 5 / 4 }
            },
            y1 - y0,
        );
        self.beam_fits(hw, (line, lines), t, y0, y1, need)
    }

    /// Rows y0..y1, whose print needs `need` ns of lead on the beam (`display::beam_need`), may
    /// be printed now (`beam_ready`'s rule; `line` as read at `t`).
    fn beam_fits<B: Board>(&mut self, hw: &mut B, (line, lines): (u32, u32), t: u64, y0: u32, y1: u32, need: u64) -> bool {
        let line_ns = self.pace.line_ns();
        let Some(wait) = display::beam_fit(line, lines, line_ns, y0, y1, need) else { return true };
        if wait > SPIN_NS {
            self.print_at = t + wait - SPIN_NS / 2;
            return false;
        }
        loop {
            let Some((l, _)) = hw.scan_line() else { return true };
            if display::beam_fit(l, lines, line_ns, y0, y1, need).is_none() {
                return true;
            }
            if hw.now_ns().saturating_sub(t) >= 2 * SPIN_NS {
                display::BEAM_FORCED.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
                return true;
            }
        }
    }

    /// What a paced print's rows took (`spent` ticks for `px` pixels over `rows` rows written):
    /// what a pixel costs this board (from prints of whole rows) and what a row costs besides
    /// (from prints of narrow spans), for the beam's rule.
    fn learn<B: Board>(&mut self, hw: &mut B, spent: u32, px: u64, rows: u64) {
        if rows == 0 {
            return;
        }
        let ns = spent as u64 * 1_000_000 / hw.ticks_per_ms().max(1) as u64;
        let wide = px / rows;
        if wide >= 360 && px >= 20_000 {
            let ps = (ns.saturating_sub(rows * self.row_ns as u64) * 1000 / px).clamp(200, 50_000) as u32;
            self.px_ps = (self.px_ps * 3 + ps) / 4;
        } else if wide <= 64 && rows >= 32 {
            let r = (ns.saturating_sub(px * self.px_ps as u64 / 1000) / rows).clamp(50, 20_000) as u32;
            self.row_ns = (self.row_ns * 3 + r) / 4;
        }
    }

    /// Use the submitted surface, including a pending hardware flip, never a
    /// previously painted header. Account for the Agent reveal in the same pass.
    fn header_colors<B: Board>(&self, hw: &mut B, j: &Job) -> ui::HeaderColors {
        let d = &self.droplet;
        let near = j.now && d.alpha() > 0.0 && d.bounds().1 < 48;
        let resolve = |s: &[u32]| ui::header_colors(|x, y| {
            let bg = s.get((y * W + x) as usize).copied().unwrap_or(0);
            if near { mix_px(bg, d.colour(), d.cover(x, y)) } else { bg }
        }, self.palette, self.band.studio, self.band.ground);
        if j.cached {
            if let Some(s) = hw.open_surface_rows(j.buf, 16, 48) {
                return resolve(s);
            }
        }
        // The center sample excludes the protected top eight rows, even in
        // the legacy copy path. A mixed header falls back to the system ground.
        resolve(hw.scanout())
    }

    /// One row of an overlay print: the columns that change on it (the band's whole row, what
    /// the composition left, the liquid's span now and as printed, or beside the key only the
    /// span between their two edges), composed and written once. The pixels written.
    fn print_row<B: Board>(&mut self, hw: &mut B, y: u32, j: &Job) -> u32 {
        let c = cols();
        let cn = if j.top { Some(&c[0][..]) } else { None };
        let band_row = y < j.band_rows;
        let mut n = 0;
        for (a, b) in self.row_spans(y, j) {
            if a < b {
                n += self.compose_row(hw, y, a, b, j, cn, band_row);
            }
        }
        n
    }

    /// The columns of row `y` an overlay print writes: the one span of `row_span` and, with the
    /// liquid round the screen, its two at the sides (or the whole row), joined where they meet.
    fn row_spans(&self, y: u32, j: &Job) -> [(u32, u32); 3] {
        let (a, b) = self.row_span(y, j);
        if !(j.ring && j.drop) {
            return [(a, b), (0, 0), (0, 0)];
        }
        let (mut l, mut r) = self.edge.spans(y, j.whole);
        let mut mid = (a, b);
        if a < b && a <= l {
            (l, mid) = (l.max(b), (0, 0));
        } else if a < b && b >= r {
            (r, mid) = (r.min(a), (0, 0));
        }
        if l >= r {
            return [(0, W), (0, 0), (0, 0)];
        }
        [(0, l), mid, (r, W)]
    }

    /// The columns of row `y` an overlay print writes (a >= b: none).
    fn row_span(&self, y: u32, j: &Job) -> (u32, u32) {
        let c = cols();
        let (cn, cw) = if j.top { (Some(&c[0][..]), Some(&c[1][..])) } else { (None, None) };
        let band_row = y < j.band_rows;
        let (mut a, mut b) = (W, 0u32);
        let mut take = |s: Option<(u32, u32)>| {
            if let Some((x0, x1)) = s {
                if x0 < x1.min(W) {
                    a = a.min(x0);
                    b = b.max(x1.min(W));
                }
            }
        };
        if j.band && band_row {
            take(Some((0, W)));
        }
        if y >= j.left.y0 && y < j.left.y1 {
            take(Some((j.left.x0, j.left.x1)));
        }
        if j.drop {
            let now = if j.now { ui::droplet_row(&self.droplet, &j.on, y, cn) } else { None };
            let was = if j.was { ui::droplet_row(printed(), &j.ow, y, cw) } else { None };
            let on_row = |b: Option<(u32, u32, u32, u32)>| b.filter(|b| y >= b.1 && y < b.3).map(|b| (b.0, b.2));
            let dots = (on_row(j.dn), on_row(j.dw));
            match (now, was) {
                // beside the key, whole and one colour: only between the two edges (each edge's
                // mixed pixel with it) did anything change; nothing where the edge stood still or
                // both cover the row whole (a pour that has filled the screen writes nothing)
                (Some(_), Some(_)) if j.swept && dots == (None, None) => {
                    let at = (y as f32 + 0.5) / 2.0;
                    let (en, ew) = (W as f32 - j.on.at(at) * 2.0, W as f32 - j.ow.at(at) * 2.0);
                    if en != ew && (en > 0.0 || ew > 0.0) {
                        let lo = en.min(ew).max(0.0) as u32;
                        take(Some((lo, (en.max(ew) + 2.0).max(0.0) as u32)));
                    }
                }
                (n, w) => {
                    take(n);
                    take(w);
                    take(dots.0);
                    take(dots.1);
                }
            }
        }
        (a, b)
    }

    /// Row `y`'s columns a..b composed (over the app's surface, or while it pours over what scanout
    /// shows) and written once. The pixels written.
    fn compose_row<B: Board>(&mut self, hw: &mut B, y: u32, a: u32, b: u32, j: &Job, cn: Option<&[f32]>, _band_row: bool) -> u32 {
        let c = cols();
        let cw = if j.top { Some(&c[1][..]) } else { None };
        let row = row_buf();
        let clip = Rect::new(a, y, b, y + 1);
        // Restore a lost header from the cached app surface while it is
        // still ours. A page submitted during a pending flip can already be
        // Agent's, so use the copied background in that case.
        let rebuild_header = j.band && y < j.band_rows && (j.alpha_overlay || !self.page_handed);
        if j.launching && !rebuild_header {
            // over what scanout shows: the pour covers more of it each frame, each pixel it now
            // covers whole in its colour, its edge's pixel worked out of what lay under it
            let (colour, was_colour) = (self.droplet.colour() & 0x00ff_ffff, printed().colour() & 0x00ff_ffff);
            let walpha = if j.was { printed().alpha() } else { 0.0 };
            let side = |o: &ui::droplet::Outline, on: bool| if on && !j.top { o.at((y as f32 + 0.5) / 2.0) * 2.0 } else { 0.0 };
            let (sn, sw) = (side(&j.on, j.now), side(&j.ow, j.was));
            let cover = |x: u32, reach: f32, col: Option<&[f32]>| match col {
                Some(c) => (c.get(x as usize).copied().unwrap_or(0.0) - y as f32).clamp(0.0, 1.0),
                None => (x as f32 + 1.0 - (W as f32 - reach)).clamp(0.0, 1.0),
            };
            for x in a..b {
                let now = if j.now { cover(x, sn, cn) } else { 0.0 };
                row[x as usize] = if now >= 1.0 {
                    0xff00_0000 | colour
                } else {
                    let cur = hw.scanout().get((y * W + x) as usize).copied().unwrap_or(0);
                    if now <= 0.0 { cur } else { ui::regrow(cur, was_colour, if j.was { cover(x, sw, cw) * walpha } else { 0.0 }, colour, now) }
                };
            }
            // On copied scanout the old page is already visible, including its
            // corners after the first print. Restore the full header on the
            // layer switch, then only where the advancing reveal replaced it.
            // Never expose the next app ahead of it.
            if y < j.band_rows && (j.band || j.voice.active || self.band.indicators & 7 != 0) {
                let mut pen = Pen { hw: &mut *hw, clip, row: Some((y, &mut row[..])) };
                ui::paint_header(&mut pen, self.band.status, self.band.indicators, &j.voice, j.palette, self.band.studio, self.band.ground);
            }
            if (trusted::TRUST_RING_TOP..trusted::TRUST_RING_BOTTOM).contains(&y) {
                let mut pen = Pen { hw: &mut *hw, clip, row: Some((y, &mut row[..])) };
                ui::trust_ring(&mut pen, false);
            }
            hw.put_row(y, a, &row[a as usize..b as usize]);
        } else if j.alpha_overlay && self.droplet.lip_p().is_some() && !j.top && y >= j.band_rows && j.now && !self.edge.visible() && j.dn.is_none() {
            // No other ink on this row. Fill each side of the single
            // antialiased boundary in bulk, including translucent fades.
            ui::side_mask(&mut row[a as usize..b as usize], a, y, &self.droplet, &j.on);
            hw.put_row(y, a, &row[a as usize..b as usize]);
        } else if j.alpha_overlay {
            row[a as usize..b as usize].fill(0x0000_0000);
            {
                let mut pen = Pen { hw: &mut *hw, clip, row: Some((y, &mut row[..])) };
                self.lay(&mut pen, y, j, cn);
            }
            hw.put_row(y, a, &row[a as usize..b as usize]);
        } else if j.cached {
            let at = (y * W) as usize;
            match hw.open_surface_rows(j.buf, y, y + 1).and_then(|s| s.get(at + a as usize..at + b as usize)) {
                Some(s) => row[a as usize..b as usize].copy_from_slice(s),
                None => row[a as usize..b as usize].fill(0xff00_0000),
            }
            {
                let mut pen = Pen { hw: &mut *hw, clip, row: Some((y, &mut row[..])) };
                self.lay(&mut pen, y, j, cn);
            }
            hw.put_row(y, a, &row[a as usize..b as usize]);
        } else {
            // (a board that does not let Display read the surface: the row copied into scanout and
            // painted over there, as before)
            self.recopy_row_outside_cue(hw, clip);
            let mut pen = Pen::new(&mut *hw, clip);
            self.lay(&mut pen, y, j, cn);
        }
        hw.clean(y, y + 1);
        b - a
    }

    /// Over the app's pixels of row `y`: the band's time, Wi-Fi and battery (under the liquid,
    /// as the reference hides "9:…" under the pour; not while the agent's edge is there), the
    /// liquid round the screen, then the droplet and its dots over it (one black: one liquid).
    fn lay<H: super::display::Hardware>(&self, pen: &mut Pen<H>, y: u32, j: &Job, cols: Option<&[f32]>) {
        // (9 Dec) only the phone's Display lays the band over an app (`over_app` is cfg!(band_over_app) && …): said
        // where the compiler sees it, so elsewhere the liquid's and the droplet's drawing is not built at all (the
        // 32-bit QEMU image's catalog has one 1 MiB window)
        if !cfg!(band_over_app) {
            return;
        }
        let band_row = y < j.band_rows;
        if band_row && y < BAND_H && !j.launching {
            if let Some(rgb) = j.palette.fade {
                ui::head_fade_in(pen, y, rgb);
            }
        }
        ui::paint_edge(pen, &self.edge);
        if j.hold {
            if j.was {
                let c = self::cols();
                let dots = j.dw.is_some_and(|b| y >= b.1 && y < b.3);
                ui::paint_droplet(pen, printed(), &j.ow, if j.top { Some(&c[1][..]) } else { None }, dots, true);
            }
        } else if j.now {
            let dots = j.dn.is_some_and(|b| y >= b.1 && y < b.3);
            ui::paint_droplet(pen, &self.droplet, &j.on, cols, dots, !self.edge.visible());
        }
        if band_row {
            ui::paint_header(pen, self.band.status, self.band.indicators, &j.voice, j.palette, self.band.studio, self.band.ground);
        }
        if (trusted::TRUST_RING_TOP..trusted::TRUST_RING_BOTTOM).contains(&y) {
            ui::trust_ring(pen, false);
        }
    }

    /// A frame of Studio's question coming in over the app (Faceplate interactions.systemAsk, os/
    /// system.js `allow`): ONE movement, the OS's glide (a critically damped spring of 0.344 s),
    /// on which the card rises from under the screen's foot to its place and the scrim deepens to
    /// its 18 % of black; as iOS brings an alert in, its dimming and its scale on one critically
    /// damped spring (iOS 27, measured frame by frame: Faceplate tools/ios-alert). Every row is
    /// composed once a panel frame from the app's own surface (never from what scanout shows: the
    /// scrim is never laid twice), the scrim, the band's ink, then the card, sixteen rows at a
    /// time, written top down from the moment the beam leaves the screen's last row, so the panel
    /// never shows a row half done. (Before: the scrim laid over scanout's rows in one pass that
    /// took several of the panel's frames, its rows reaching the panel as the cache let them go,
    /// and then the card at once: the "wiping" the owner saw.) False: the app's surface cannot be
    /// read here; the question stands at once.
    #[cfg(band_over_app)]
    #[inline(never)]
    fn ask_frame<B: Board>(&mut self, hw: &mut B, now: u64) -> bool {
        if !self.focused || self.off {
            return false;
        }
        let Some(buf) = self.comp.shown_buf() else { return false };
        if hw.open_surface_rows(buf, 0, 0).is_none() {
            return false;
        }
        if !hw.scanout_ready() {
            return true;
        }
        // once a panel frame: the next one, or when the beam lets the whole screen be written
        if self.ask_drawn != 0 && now < self.ask_drawn + self.pace.period / 2 && !(self.print_at != 0 && now >= self.print_at) {
            return true;
        }
        if !hw.scanout_double_buffered() {
            if let Some(line) = hw.scan_line() {
                let t = hw.now_ns();
                if let Some(line) = self.pace.read(Some(line), t) {
                    // every row: copied, its scrim, a strip's share of the card (half again a plain
                    // print's cost a pixel)
                    let row = (self.row_ns as u64 + W as u64 * self.px_ps as u64 / 1000) * 3 / 2;
                    let need = display::beam_need(self.pace.line_ns(), |_| row, H);
                    if !self.beam_fits(hw, line, t, 0, H, need) {
                        return true;
                    }
                }
            }
        }
        self.print_at = 0;
        let t = hw.now_ns().max(now);
        let leaving = self.ask_out_ns != 0;
        let (from, omega) = if leaving { (self.ask_out_ns, ASK_OUT_OMEGA) } else { (self.ask_ns, ASK_OMEGA) };
        let wt = omega * (t.saturating_sub(from) as f32 * 1e-9);
        let still = wt >= ASK_REST;
        let q = if still { 1.0 } else { 1.0 - (1.0 + wt) * ui::expf(-wt) };
        // coming in, the share of the way to its place; going, of the way left (`ask_last`)
        let p = if leaving { 1.0 - q } else { q };
        let (ask, snap, ongoing) = match (leaving, self.ask_last) {
            (true, Some(last)) => last,
            (true, None) => return false,
            _ => (if self.ui.snapshot_prompt { None } else { self.ui.prompt }, self.ui.snapshot_prompt, self.snapshot.grant_prompt),
        };
        if ask.is_none() && !snap {
            return false;
        }
        if !leaving {
            self.ask_last = Some((ask, snap, ongoing));
        }
        // where the card stands at its place, and so how far under it it stands now: at 0 wholly
        // under the screen's foot
        let top = ui::studio_ask(&mut Pen::new(&mut *hw, Rect::new(0, 0, 0, 0)), ask.as_ref(), ongoing, 0);
        let lift = ((1.0 - p) * H.saturating_sub(top) as f32 + 0.5) as u32;
        // the scrim: black at 18 % of the way there, as an integer weight of 256
        let dim = (p * ASK_SCRIM * 256.0 + 0.5) as u32;
        let (status, indicators) = (self.band.status, self.band.indicators);
        // The frame that finishes leaving shows the regular over-app
        // header, so releasing the hardware plane later does not flash an
        // opaque system band in between.
        let closing_palette = if leaving && still && self.over_app {
            hw.open_surface_rows(buf, 16, 48).map(|surface| {
                ui::header_colors(|x, y| surface.get((y * W + x) as usize).copied().unwrap_or(0),
                    self.palette, self.band.studio, self.band.ground)
            })
        } else { None };
        let closing_voice = self.voice.render();
        let t0 = hw.ticks();
        let mut y = 0;
        while y < H {
            let y1 = (y + ASK_STRIP).min(H);
            for r in y..y1 {
                let row = row_buf();
                let at = (r * W) as usize;
                match hw.open_surface_rows(buf, r, r + 1).and_then(|s| s.get(at..at + W as usize)) {
                    Some(s) => row.copy_from_slice(s),
                    None => row.fill(0xff00_0000),
                }
                if dim > 0 {
                    for px in row.iter_mut() {
                        *px = ui::scrim_pixel(*px, dim);
                    }
                }
                if r < BAND_H {
                    // the band as it stands while the system asks, in its own ink over the scrim
                    let mut pen = Pen { hw: &mut *hw, clip: Rect::new(0, r, W, r + 1), row: Some((r, &mut row[..])) };
                    if let Some(palette) = closing_palette {
                        if let Some(rgb) = palette.fade {
                            ui::head_fade_in(&mut pen, r, rgb);
                        }
                        ui::paint_header(&mut pen, status, indicators, &closing_voice,
                            palette, self.band.studio, self.band.ground);
                        ui::trust_ring(&mut pen, false);
                    } else {
                        ui::band_system_on(&mut pen, Mode::Prompt, indicators, status, true, self.band.ground);
                        if leaving || !still {
                            ui::trust_ring(&mut pen, false);
                        }
                    }
                }
                hw.put_row(r, 0, &row[..]);
            }
            ui::studio_ask(&mut Pen::new(&mut *hw, Rect::new(0, y, W, y1)), ask.as_ref(), ongoing, lift);
            hw.clean(y, y1);
            y = y1;
        }
        hw.scanout_wrote(Rect::new(0, 0, W, H));
        self.comp.noted(hw, t0, (W * H) as u64, 0, H);
        self.ask_drawn = now;
        self.dirty = false;
        self.drawn_band = Some((Mode::Prompt, self.band));
        if still {
            if leaving {
                // The new frame is drawn, but the previous question may
                // still be on the glass until its flip retires.
                self.ask_out_ns = 0;
                self.ask_last = None;
                self.ask_retire = AskRetire::Painted;
            } else {
                self.ask_ns = 0;
                self.prompt_painted = true;
            }
        }
        true
    }

    /// (only the phone's Display draws Studio's prompts: elsewhere they are never coming in)
    #[cfg(not(band_over_app))]
    fn ask_frame<B: Board>(&mut self, _hw: &mut B, _now: u64) -> bool {
        false
    }

    /// Restore one app row while leaving the opaque cue and its margin owned by Display.
    fn recopy_row_outside_cue<B: Board>(&mut self, hw: &mut B, row: Rect) {
        if let Some((left, right)) = trusted::trust_ring_span(row.y0) {
            for part in row.outside(Rect::new(left, row.y0, right, row.y1)) {
                if !part.is_empty() {
                    self.comp.recopy(hw, part);
                }
            }
        } else {
            self.comp.recopy(hw, row);
        }
    }

    /// Restore a normal frame when the animated compositor cannot read the
    /// app's surface, or when the question uses the classic unanimated UI.
    /// Keep the opaque system band while restoring the app below it, which
    /// avoids ever copying untrusted pixels over the reserved cue.
    fn paint_closing_fallback<B: Board>(&mut self, hw: &mut B) {
        let t0 = hw.ticks();
        let rows = Rect::new(0, BAND_H, W, H);
        let restored = self.comp.recopy(hw, rows);
        if !restored {
            Pen::new(hw, rows).rect(0, BAND_H, W, H - BAND_H,
                ui::band_ground(self.band.studio, self.band.ground));
        }
        if self.over_app && restored {
            // Restore the app around, never through, the reserved camera disk.
            for y in 0..BAND_H {
                self.recopy_row_outside_cue(hw, Rect::new(0, y, W, y + 1));
            }
            let surface = hw.scanout();
            let palette = ui::header_colors(|x, y| surface.get((y * W + x) as usize).copied().unwrap_or(0),
                self.palette, self.band.studio, self.band.ground);
            let mut pen = Pen::new(hw, Rect::new(0, 0, W, BAND_H));
            if let Some(rgb) = palette.fade {
                for y in 0..BAND_H {
                    ui::head_fade_in(&mut pen, y, rgb);
                }
            }
            ui::paint_header(&mut pen, self.band.status, self.band.indicators,
                &self.voice.render(), palette, self.band.studio, self.band.ground);
            ui::trust_ring(&mut pen, false);
        } else {
            let mut pen = Pen::new(hw, Rect::new(0, 0, W, BAND_H));
            ui::band_app_on(&mut pen, self.band.status, self.band.indicators,
                &self.voice.render(), self.band.studio, self.band.ground);
        }
        hw.scanout_wrote(Rect::new(0, 0, W, H));
        self.comp.finish(hw, t0, (W * H) as u64, 0, H);
        self.ask_out_ns = 0;
        self.ask_last = None;
        self.ask_retire = AskRetire::Painted;
    }

    fn draw<B: Board>(&mut self, hw: &mut B, mode: Mode, now: u64) {
        if !self.focused || self.off || self.ask_retire != AskRetire::Idle {
            return;
        }
        // In dual-pipe zero-copy mode, `VIG0` (`OPEN_SURFACE`) must never wait on `DMA0` (`fb_pending`).
        if self.over_app && self.comp.layer.is_some() && !self.comp.scene.damage.is_empty() {
            self.comp.compose_open_with(hw, B::scan_line);
        }
        if !hw.scanout_ready() {
            return;
        }
        // On Fogona, a free DMA0 buffer alone cannot submit a trusted
        // single-plane frame while VIG0 is still flipping. Only mark a sheet
        // painted when its subsequent commit can actually reach the panel.
        if (mode == Mode::Prompt || self.question_closing()) && !hw.scanout_pair_ready() {
            return;
        }
        self.comp.flush_uncover_copy(hw);
        let clip = self.comp.scene.system_region();
        if mode == Mode::App && self.ask_out_ns != 0 {
            if self.ui.studio && self.ask_last.is_some() && self.ask_frame(hw, now) {
                return;
            }
            self.paint_closing_fallback(hw);
            return;
        }
        if mode == Mode::Prompt && self.ask_ns != 0 {
            if self.ask_frame(hw, now) {
                return;
            }
            // (no surface to read the app's rows from: it stands at once, as before)
            self.ask_ns = 0;
        }
        // (9 Dec, the owner's phone: the time printed over the last minute's while a question stood)
        // The band changed under Studio's question (the minute, the charge): its rows lie over the
        // scrim, so the question is composed again, at rest, from the app's own rows
        #[cfg(band_over_app)]
        if mode == Mode::Prompt && self.ui.studio && self.ask_ns == 0 && self.drawn_band.is_some() && self.drawn_band != Some((mode, self.band)) {
            self.ask_ns = 1;
            if self.ask_frame(hw, now) {
                return;
            }
            self.ask_ns = 0;
        }
        if mode != Mode::App && self.dirty {
            self.dirty = false;
            let t0 = hw.ticks();
            // Studio's prompt lies over all of the app's rows (its scrim reads them): the buffer
            // as it will be shown, all of it written again
            let studio = mode == Mode::Prompt && self.ui.studio;
            if studio {
                hw.scanout_sync_back();
            }
            let was_clear = self.clear || studio;
            let (y0, y1) = {
                let mut pen = Pen::new(&mut *hw, clip);
                if mode == Mode::Prompt {
                    let clear = core::mem::take(&mut self.clear);
                    let scrim = core::mem::take(&mut self.scrim);
                    if self.ui.snapshot_prompt {
                        ui::snapshot_prompt(&mut pen, self.snapshot.grant_prompt, studio.then_some(scrim));
                    } else if let Some(ask) = self.ui.prompt.as_ref() {
                        ui::prompt(&mut pen, ask, clear, studio.then_some(scrim));
                    }
                    // (Studio's scrim lies over the band's rows too: ui.rs `lay_scrim`)
                    if studio { (0, H) } else if was_clear { (BAND_H, H) } else { (trusted::PROMPT_Y, trusted::PROMPT_Y + trusted::PROMPT_H) }
                } else {
                    ui::overlay(&mut pen, &self.ui, mode, self.wait, self.counts.0, self.counts.1, self.fp_note);
                    (BAND_H, H)
                }
            };
            let painted = if mode == Mode::Prompt && !was_clear {
                Rect::new(40, trusted::PROMPT_Y, 680, trusted::PROMPT_Y + trusted::PROMPT_H)
            } else {
                Rect::new(0, y0, W, y1)
            };
            hw.scanout_wrote(painted);
            let pixels = (W * (y1 - y0)) as u64;
            self.comp.finish(hw, t0, pixels, y0, y1);
            if mode == Mode::Prompt {
                self.prompt_painted = true;
            }
        }
        if self.over_app {
            // the app's rows (never its pixels under the liquid), then the band and the liquid
            // over what the composition left them and what moved
            if !self.comp.scene.damage.is_empty() {
                self.comp.compose_open_with(hw, B::scan_line);
            }
            self.print_overlays(hw, mode, now);
            return;
        }
        let band = (mode, self.band);
        if self.drawn_band != Some(band) || (mode == Mode::App && self.voice.dirty) {
            self.drawn_band = Some(band);
            self.voice.dirty = false;
            let t0 = hw.ticks();
            {
                let mut pen = Pen::new(&mut *hw, clip);
                if mode != Mode::App {
                    ui::band_system_on(&mut pen, mode, self.band.indicators, self.band.status, self.ui.studio, self.band.ground);
                } else {
                    ui::band_app_on(&mut pen, self.band.status, self.band.indicators, &self.voice.render(), self.band.studio, self.band.ground);
                }
            }
            hw.scanout_wrote(Rect::new(0, 0, W, BAND_H));
            self.comp.finish(hw, t0, (W * BAND_H) as u64, 0, BAND_H);
        }
        // The client's rows that show someone else's pixels (it came back
        // to the front, or an overlay went): from its surface, now.
        if mode == Mode::App
            && (!self.comp.scene.damage.is_empty()
                || (hw.open_layer_shadow_latched() && self.comp.pending.is_some()))
        {
            self.comp.compose_open_with(hw, B::scan_line);
        }
    }
}

/// The smallest row range holding both (an empty one, a >= b, adds nothing).
fn hull(a: (u32, u32), b: (u32, u32)) -> (u32, u32) {
    if a.0 >= a.1 {
        return b;
    }
    if b.0 >= b.1 {
        return a;
    }
    (a.0.min(b.0), a.1.max(b.1))
}

/// `a` with `b` over it by `t` (0 to 1).
fn mix_px(a: u32, b: u32, t: f32) -> u32 {
    if t <= 0.0 {
        return a;
    }
    let w = (t.min(1.0) * 256.0) as u32;
    let ch = |s: u32| ((((a >> s) & 255) * (256 - w) + ((b >> s) & 255) * w) >> 8) << s;
    0xff00_0000 | ch(16) | ch(8) | ch(0)
}

/// Storage's key block through Display's window (trusted.rs `Vault`).
struct KeyBlock<'a, B: Board> {
    hw: &'a mut B,
    kek: [u8; 16],
    opened_credential: bool,
}
impl<B: Board> Vault for KeyBlock<'_, B> {
    fn unlock(&mut self, secret: &[u8; 32]) -> Info {
        let mut data = [0u8; vfsproto::ENTROPY + 32];
        data[vfsproto::ENTROPY..].copy_from_slice(secret);
        let r = key_call(self.hw, vfsproto::UNLOCK, &data);
        trusted::wipe(&mut data);
        self.opened_credential = r.as_ref().is_some_and(|i| i.state==State::Open);
        r.unwrap_or(closed())
    }
    fn set(&mut self, old: Option<&[u8; 32]>, new: Option<&trusted::NewSecret>) -> Info {
        use vfsproto::{ENTROPY, KEY_ALNUM, KEY_NEW, KEY_OLD};
        let mut data = [0u8; vfsproto::SETPIN_LEN];
        // The wrapping salt (mount.rs `set_pin`: the request's random bytes 80..96).
        data[80..96].copy_from_slice(&self.kek);
        let mut flags = 0;
        if let Some(o) = old {
            flags |= KEY_OLD;
            data[ENTROPY + 24..ENTROPY + 56].copy_from_slice(o);
        }
        if let Some(n) = new {
            flags |= KEY_NEW | if n.alnum { KEY_ALNUM } else { 0 };
            data[ENTROPY + 4..ENTROPY + 8].copy_from_slice(&n.iterations.to_le_bytes());
            data[ENTROPY + 8..ENTROPY + 24].copy_from_slice(&n.salt);
            data[ENTROPY + 56..ENTROPY + 88].copy_from_slice(&n.secret);
        }
        data[ENTROPY..ENTROPY + 4].copy_from_slice(&flags.to_le_bytes());
        let r = key_call(self.hw, vfsproto::SETPIN, &data);
        trusted::wipe(&mut data);
        r.unwrap_or(closed())
    }
}

fn closed() -> Info {
    Info { state: State::Closed, ..Info::default() }
}

/// One request to the key block (vfsproto.rs UNLOCK or SETPIN). None:
/// Storage has no disk at all, so nothing was ever kept.
fn credential_lock(hw:&mut impl Board)->bool {
    let r=vfsproto::Req{op:0x42,..vfsproto::Req::default()};
    let Some(n)=vfsproto::encode(hw.key_window(),&r,b"",b"",b"",b"") else{return false};
    let code=hw.key_send(n);
    let win=hw.key_window();
    let a=vfsproto::answer(win);
    let valid=code==OK && a.status==0 && a.len==0 && !a.more;
    trusted::wipe(&mut win[..n.max(vfsproto::REPLY)]);
    valid
}

pub fn key_call(hw: &mut impl Board, op: u32, data: &[u8]) -> Option<Info> {
    let r = vfsproto::Req { op, ..vfsproto::Req::default() };
    let Some(n) = vfsproto::encode(hw.key_window(), &r, b"", b"", b"", data) else { return Some(closed()) };
    let code = hw.key_send(n);
    let win = hw.key_window();
    let answer = vfsproto::answer(win);
    let k = vfsproto::KeyInfo::decode(answer.value, win.get(vfsproto::REPLY..vfsproto::REPLY + answer.len.min(vfsproto::KEYINFO)).unwrap_or(&[]));
    // Nothing of the request (a secret) stays in the window.
    win[..vfsproto::REPLY].fill(0);
    if let Some(rest) = win.get_mut(vfsproto::HEAD..n) {
        rest.fill(0);
    }
    match code {
        OK if answer.status == 0 => {}
        OFFLINE => return None,
        _ => return Some(closed()),
    }
    let state = match k.state {
        vfsproto::OPEN => State::Open,
        vfsproto::LOCKED => State::Locked,
        vfsproto::WRONG => State::Wrong,
        vfsproto::WAIT => State::Wait,
        vfsproto::UNSURE => State::Unsure,
        _ => State::Closed,
    };
    Some(Info { state, pin_set: k.pin_set, alnum: k.alnum, failures: k.failures, iterations: k.iterations, wait: k.wait as u64, salt: k.salt, usb: k.usb })
}
