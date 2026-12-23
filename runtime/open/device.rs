//! Open files and the /dev/violet devices: the screen (a 720x1600 BGRA8888
//! double buffer an app maps and presents), touch and lifecycle events, and
//! a line-oriented system control file. Also the app list ("shell") the Open
//! Runtime draws when no app is in front.
use super::abi::*;
use super::policy::Cap;
use super::sys::{self, PAGE};
use super::vma::Va;
use super::{request, Runtime, Wait, MAX_APPS};
use crate::protocol::*;
use alloc::collections::VecDeque;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;

pub const WIDTH: usize = 720;
pub const HEIGHT: usize = 1600;
pub const STRIDE: usize = WIDTH * 4;
/// A screen buffer, rounded up to 64 KiB (apps map the second one at this offset).
pub const BUFFER_BYTES: usize = (STRIDE * HEIGHT + 0xffff) & !0xffff;
/// The most one read or write of a file moves (1 MiB): a longer one comes
/// back short, as POSIX allows, so a huge copy is many calls, each served in
/// turn with the other apps' calls, and its buffer cannot exhaust the heap.
pub const RW_SLICE: u32 = 1 << 20;

pub enum Kind {
    File { path: String },
    Dir { path: String, entries: Vec<(String, bool)>, pos: usize },
    Screen,
    /// 48 kHz s16 PCM to the Audio service; `pending` holds a partial frame,
    /// `at` the stream's place in the ring, where its next frame is mixed in
    /// (pcmmix.rs; None until it first writes).
    Audio { channels: u32, pending: Vec<u8>, at: Option<u32> },
    /// Frames from the Camera service; `seen` is the last frame returned.
    Camera { seen: u32 },
    /// The microphone stream (16 kHz s16 mono); `seen` counts samples read.
    /// `revoked`: mic capability was revoked while open (capture already stopped).
    Mic { seen: u32, revoked: bool },
    /// The Bluetooth controller's HCI (hci.rs): one H4 packet per read or
    /// write; `client` is this app's place in the multiplexer (hcimux.rs).
    Hci { client: u8 },
    /// The system's Bluetooth host (btlink.rs): command lines in, event lines out.
    Bluetooth { client: u8 },
    /// One framed packet descriptor owned by the image WireGuard service.
    Vpn { owner: u32, claim: u32 },
    UsbSerial(super::usb_serial::Port),
    Events,
    Sys { pending: Vec<u8> },
    /// Biometrics control & status (/dev/violet/bio; Sentinel `biometrics` cap).
    Bio { pending: Vec<u8> },
    Log,
    Null,
    Random,
    /// Interest: (fd, events, data). `reported` holds, for edge-triggered
    /// entries (EPOLLET), the readiness last reported, so only changes wake.
    Epoll { interest: Vec<(i32, u32, u64)>, reported: Vec<(i32, u32)> },
    EventFd { count: u64 },
    /// Anonymous memory-backed file (`memfd_create`) with Linux seal flags:
    /// a shared memory object of the process manager's (memory.rs `Shm`),
    /// which MAP_SHARED maps into every process that holds it.
    MemFd { shm: Rc<super::memory::Shm>, seals: Rc<RefCell<u32>> },
    /// Linux `drm/msm` GPU render node (`/dev/dri/renderD128`, `/dev/violet/gpu`).
    Gpu(Rc<RefCell<super::gpu::GpuClient>>),
    Pipe { buffer: Rc<RefCell<VecDeque<u8>>>, write: bool, peer_open: Rc<RefCell<u32>> },
    /// A TCP socket: its slot once connect (or a network listen) was called,
    /// the peer, the address it is bound to, whether it is AF_INET6, and, for
    /// a listener or a loopback connection, its loopback.rs side (sockets.rs).
    Tcp { slot: Option<usize>, peer: (u32, u16), local: (u32, u16), v6: bool, lo: Option<super::loopback::Lo> },
    /// A UDP socket: DNS questions to the runtime's resolver are answered here;
    /// anything else goes through a Radio slot, opened on first use. `replies`
    /// holds datagrams (source, payload) ready to read; `allowed` the
    /// destinations the Shield has passed; `local` the address it is bound to
    /// (loopback datagrams to that port come here).
    Udp { peer: Option<(u32, u16)>, replies: VecDeque<((u32, u16), Vec<u8>)>, slot: Option<usize>, allowed: Vec<(u32, u16)>, local: (u32, u16), v6: bool },
}

/// Ancillary FD queue for AF_UNIX `SCM_RIGHTS` passing (`tx`, `rx`).
pub type FdQueue = Rc<RefCell<VecDeque<Vec<Rc<RefCell<OpenFile>>>>>>;

impl Kind {
    /// The path of a file descriptor's file, for the log.
    pub fn clone_path(&self) -> Option<alloc::string::String> {
        match self {
            Kind::File { path } => Some(path.clone()),
            _ => None,
        }
    }
}

pub struct OpenFile {
    pub kind: Kind,
    pub offset: u64,
    pub flags: u32,
    /// SO_RCVTIMEO in nanoseconds; 0 waits forever.
    pub recv_timeout: u64,
    /// `(tx, rx)` ancillary FD queues for AF_UNIX stream socketpairs.
    pub unix_fds: Option<(FdQueue, FdQueue)>,
}
impl OpenFile {
    pub fn new(kind: Kind, flags: u32) -> Self {
        Self { kind, offset: 0, flags, recv_timeout: 0, unix_fds: None }
    }
}
impl Drop for OpenFile {
    fn drop(&mut self) {
        if let Kind::Pipe { write: true, peer_open, .. } = &self.kind {
            *peer_open.borrow_mut() = 0;
        }
        if let Kind::Camera { .. } = self.kind {
            camera::want(false);
        }
        if let Kind::Mic { revoked: false, .. } = self.kind {
            mic::close();
        }
        if let Kind::Hci { client } = self.kind {
            super::hci::close(client);
        }
        if let Kind::Bluetooth { client } = self.kind {
            super::btlink::close(client);
        }
        if let Kind::Vpn { owner, claim } = self.kind {
            super::net::vpn_close(owner, claim);
        }
        if let Kind::Tcp { slot: Some(slot), .. } | Kind::Udp { slot: Some(slot), .. } = self.kind {
            super::net::close(slot);
        }
        // A network connection a listener was taking from Radio.
        if let Kind::Tcp { lo: Some(super::loopback::Lo::Listen(super::loopback::Listener { accepting: Some(slot), .. })), .. } = self.kind {
            super::net::close(slot);
        }
    }
}

pub struct Surface {
    /// Pool pages: buffer 0 then buffer 1.
    pub pages: Vec<u32>,
    pub shown: u32,
    pub has_frame: bool,
    /// How many frames it has presented (wrapping): which of them a copy was made from
    /// (`Half`), the buffer index alone does not say.
    pub presents: u32,
    /// Rows and columns presented but not yet shown, because the panel was
    /// reading them or the back surface was not free yet (scanout.rs): x0,
    /// y0, x1, y1, when it was first asked, and how long the copies took.
    pub pending: Option<([u32; 4], u64, u64)>,
    /// Of those, the ones not yet copied into the back surface.
    pub copy: Option<[u32; 4]>,
}
impl Surface {
    fn byte(&self, offset: usize) -> *mut u8 {
        let page = self.pages[offset / PAGE];
        (super::pool::page_va(page) + offset % PAGE) as *mut u8
    }
    fn copy_span(&self, mut offset: usize, mut dest: usize, mut bytes: usize) {
        while bytes != 0 {
            let chunk = (PAGE - offset % PAGE).min(bytes);
            let src = self.byte(offset);
            #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
            unsafe {
                let blocks = chunk / 64;
                let mut d = dest as *mut u8;
                let mut s = src as *const u8;
                if blocks != 0 {
                    core::arch::asm!(
                        "2:",
                        "prfm pldl1keep, [{s}, #256]",
                        "ld1 {{v0.4s, v1.4s, v2.4s, v3.4s}}, [{s}], #64",
                        "st1 {{v0.4s, v1.4s, v2.4s, v3.4s}}, [{d}], #64",
                        "subs {n}, {n}, #1",
                        "b.ne 2b",
                        d = inout(reg) d,
                        s = inout(reg) s,
                        n = inout(reg) blocks => _,
                        out("v0") _, out("v1") _, out("v2") _, out("v3") _,
                        options(nostack),
                    );
                }
                let rem = chunk & 63;
                if rem != 0 {
                    sys::copy_words(d, s, rem);
                }
            }
            #[cfg(not(all(target_arch = "aarch64", target_feature = "neon")))]
            sys::copy_words(dest as *mut u8, src, chunk);
            offset += chunk;
            dest += chunk;
            bytes -= chunk;
        }
    }
    fn dim_span(&self, mut offset: usize, out: &mut [u32], keep: u32) {
        let mut pos = 0usize;
        while pos < out.len() {
            let chunk_bytes = (PAGE - offset % PAGE).min((out.len() - pos) * 4);
            let n = chunk_bytes / 4;
            let src = unsafe { core::slice::from_raw_parts(self.byte(offset) as *const u32, n) };
            super::motion_draw::dim_copy(&mut out[pos..pos + n], src, keep);
            offset += n * 4;
            pos += n;
        }
    }
}

/// A surface's frame on show, as motion_draw reads frames.
struct Shown<'a>(&'a Surface);
impl super::motion_draw::Frame for Shown<'_> {
    fn read(&self, y: usize, x0: usize, out: &mut [u32]) {
        let s = self.0;
        s.copy_span(s.shown as usize * BUFFER_BYTES + y * STRIDE + x0 * 4, out.as_mut_ptr() as usize, out.len() * 4);
    }
    fn read_dim(&self, y: usize, x0: usize, out: &mut [u32], keep: u32) {
        let s = self.0;
        let off = s.shown as usize * BUFFER_BYTES + y * STRIDE + x0 * 4;
        if keep < 32 {
            s.dim_span(off, out, keep);
        } else {
            s.copy_span(off, out.as_mut_ptr() as usize, out.len() * 4);
        }
    }
}

/// The app's frame made half size (motion_draw `halve`), for a window drawn small: sampled from
/// it, a small window's text and lines do not crawl from frame to frame. Made a part a frame
/// while the window is on its way to small (app_motion SMALL_SOON); kept, and drawn from in the
/// next swipe at once if the app drew nothing since (motion_draw `HalfState`).
struct Half {
    px: Vec<u32>,
    state: super::motion_draw::HalfState,
}

/// Half rows made a frame (spread over 4 frames so no single close frame spikes).
const HALF_ROWS: usize = super::motion_draw::HH / 4;

/// The next part of `app`'s frame made half size (`Half`), and the whole of it once it may be
/// drawn from. None also when there is no room for it: the window is then sampled as it was,
/// nearest.
fn half_step<'h>(half: &'h mut Option<Half>, owner: u32, app: &Surface) -> Option<&'h [u32]> {
    use super::motion_draw::{HalfState, HH, HW};
    if half.is_none() {
        // (once, kept: 1.1 MiB of the 48 MiB heap, never a failed allocation that takes the
        // runtime down)
        let mut px = Vec::new();
        if px.try_reserve_exact(HW * HH).is_err() {
            return None;
        }
        px.resize(HW * HH, 0);
        *half = Some(Half { px, state: HalfState::default() });
    }
    let h = half.as_mut()?;
    h.state.step(&mut h.px, owner, app.presents, &Shown(app), HALF_ROWS).then_some(&h.px[..])
}

// Never inlined: its scratch rows are kept out of the event loop's own frame (Runtime::run),
// which with `run`'s 36 KiB once left 7 KiB of the then 64 KiB stack (supervisor.c
// OPEN_STACK_PAGES, now 128 KiB) for every system call: on the 64-bit handset "open /apps/NAME"
// from Home ran off its end. `home` is what is drawn round the movement (Home, or the app that
// opened this one) and where its face comes from; `over`: the rows round it are drawn already (an
// app still closing under this one), and only the cut is drawn. `small`: the app's frame made
// half size, when it is made.
#[inline(never)]
fn render_motion(dst: usize, app: Option<&Surface>, small: Option<&[u32]>, home: &Surface, motion: &super::app_motion::Motion, band: u32, corner: i32, over: bool, clip: Option<super::motion_draw::Rect>) {
    use super::motion_draw::{draw_clipped, Plan, Rect};
    let look = motion.look(corner);
    let rect = |t: super::app_motion::Tile| Rect { x: t.x, y: t.y, w: t.w, h: t.h };
    // With no tile of its own on the glass (the middle: an app opened from search, the agent or
    // another app, or one whose tile is scrolled away) there is no face to enlarge: what is round
    // it shows through in place instead (os/shell.js draws the app's own face there, which this
    // cannot), so the app fades from and into exactly what is under it, never into an enlarged
    // crop of other tiles. The cut has the face's corner (Faceplate round 18), grown with it
    // while it is the tile's shape, the glass's own made small while it is a screen
    // (app_motion `look`). Before the app's first frame only the tile's face is drawn.
    let plan = Plan {
        rect: rect(look.rect),
        tile: rect(motion.tile),
        corner: look.corner,
        cover: look.cover,
        plain: look.plain,
        keep: look.keep,
        hole: look.hole.zip(motion.ground).map(|(t, g)| (rect(t), g)),
        in_place: !motion.at_home,
        over,
        band: band as usize,
        small: look.small,
        zoom: look.zoom,
        ground: motion.ground.unwrap_or(0xff00_0000),
    };
    // the writable back buffer, all of it (scanout `target`)
    let dst = unsafe { core::slice::from_raw_parts_mut(dst as *mut u32, WIDTH * HEIGHT) };
    let face = |y: i32| motion.tile.face_row(look.rect, y);
    draw_clipped(dst, &plan, clip, app.map(Shown).as_ref(), &Shown(home), small, face);
}

#[allow(clippy::too_many_arguments)]
fn render_motion_cpu(
    dst: usize,
    half: &mut Option<Half>,
    motion: &super::app_motion::Motion,
    app: Option<&Surface>,
    home: &Surface,
    under: Option<(&super::app_motion::Motion, &Surface)>,
    home_surface: Option<&Surface>,
    small_soon: bool,
    band: u32,
    corner: i32,
    clip: Option<super::motion_draw::Rect>,
) {
    let small = match (app, small_soon) {
        (Some(a), true) => half_step(half, motion.owner, a),
        _ => {
            if let Some(h) = half.as_mut() {
                h.state.rest();
            }
            None
        }
    };
    match (under, home_surface) {
        (Some((c, c_app)), Some(h)) => {
            render_motion(dst, Some(c_app), None, h, c, band, corner, false, None);
            render_motion(dst, app, small, home, motion, band, corner, true, None);
        }
        _ => render_motion(dst, app, small, home, motion, band, corner, false, clip),
    }
}

fn motion_gpu_layer(
    motion: &super::app_motion::Motion,
    corner: i32,
    home: &Surface,
    has_app: bool,
    over: bool,
    app_slot: u8,
    home_slot: u8,
) -> super::gpu::proto::MotionGpuLayer {
    let look = motion.look(corner);
    let tile = motion.tile;
    let plain = look.plain.min(256);
    let cover = if has_app { look.cover.min(256 - plain) } else { 256 - plain };
    let clean = cover > 0 && motion.at_home && look.hole.is_some();
    let tone = if plain > 0 || clean {
        super::motion_draw::box_tone(
            &Shown(home),
            super::motion_draw::Rect { x: tile.x, y: tile.y, w: tile.w, h: tile.h },
        )
    } else {
        0
    };
    super::gpu::proto::MotionGpuLayer {
        rect_x: look.rect.x,
        rect_y: look.rect.y,
        rect_w: look.rect.w,
        rect_h: look.rect.h,
        tile_x: tile.x,
        tile_y: tile.y,
        tile_w: tile.w,
        tile_h: tile.h,
        corner: look.corner,
        cover,
        plain,
        face_keep: if !motion.at_home && !over { look.keep.min(32) } else { 32 },
        tone,
        ground: if clean { motion.ground.unwrap_or(0xff00_0000) } else { 0 },
        fy0: tile.face_row(look.rect, look.rect.y),
        fy_end: tile.face_row(look.rect, look.rect.y + look.rect.h),
        has_app: u8::from(has_app),
        in_place: u8::from(!motion.at_home),
        over: u8::from(over),
        clean_ground: u8::from(clean),
        app_slot,
        home_slot,
        _pad: [0, 0],
    }
}

fn bounce_to_back(surf: &Surface, dst_idx: usize) {
    surf.copy_span(
        surf.shown as usize * BUFFER_BYTES,
        super::scanout::surface(dst_idx),
        STRIDE * HEIGHT,
    );
    super::scanout::clean_invalidate_back(dst_idx);
}

enum GpuMotionOutcome {
    Done { tx0: u32, ty0: u32, tx1: u32, ty1: u32, dt_ns: u64 },
    Busy,
    FallbackPreTarget,
    FallbackPostTarget { dst: usize, tx0: u32, ty0: u32, tx1: u32, ty1: u32, widened: bool },
}

#[allow(clippy::too_many_arguments)]
fn try_gpu_motion(
    motion: &super::app_motion::Motion,
    app: Option<&Surface>,
    home_id: u32,
    home: &Surface,
    home_pid: u32,
    under: Option<(&super::app_motion::Motion, &Surface)>,
    home_surface: Option<&Surface>,
    band: u32,
    corner: i32,
    dirty_clip: Option<super::motion_draw::Rect>,
) -> GpuMotionOutcome {
    use super::gpu::proto::{STAGE_APP, STAGE_CLOSING, STAGE_HOME, MotionGpuCmd};
    if !super::gpu::present() {
        return GpuMotionOutcome::FallbackPreTarget;
    }
    let two_layers = matches!((under, home_surface), (Some(_), Some(_)));
    if two_layers && home_id != home_pid {
        return GpuMotionOutcome::FallbackPreTarget;
    }

    let bg_surf = match (under, home_surface) {
        (Some(_), Some(h)) => h,
        _ => home,
    };
    let reqs: [Option<(u32, u32, &Surface)>; 3] = [
        Some((STAGE_HOME, home_id, bg_surf)),
        app.map(|a| (STAGE_APP, motion.owner, a)),
        match (under, home_surface) {
            (Some((c, c_app)), Some(_)) => Some((STAGE_CLOSING, c.owner, c_app)),
            _ => None,
        },
    ];

    let mut needs_bounce = false;
    for entry in reqs.iter().flatten() {
        let &(slot, pid, surf) = entry;
        if super::gpu::is_staged(slot, pid, surf.presents, surf.shown) {
            continue;
        }
        if let Some(clean_buf) = super::scanout::find_clean_surface(pid, surf.presents, surf.shown) {
            super::scanout::clean_for_gpu_read(clean_buf);
            if !super::gpu::stage_surface(slot, clean_buf as u32, 0, HEIGHT as u32) {
                return GpuMotionOutcome::FallbackPreTarget;
            }
            super::gpu::note_staged(slot, pid, surf.presents, surf.shown);
        } else {
            needs_bounce = true;
        }
    }

    let (tx0, ty0, tx1, ty1) = if needs_bounce {
        (0u32, 0u32, WIDTH as u32, HEIGHT as u32)
    } else {
        match dirty_clip {
            Some(c) => (c.x as u32, c.y as u32, (c.x + c.w) as u32, (c.y + c.h) as u32),
            None => (0, band, WIDTH as u32, HEIGHT as u32),
        }
    };

    let Some(dst_idx) = super::scanout::target_gpu_rect(tx0, ty0, tx1, ty1) else {
        return GpuMotionOutcome::Busy;
    };

    let t0 = sys::now_ns();
    if needs_bounce {
        for entry in reqs.iter().flatten() {
            let &(slot, pid, surf) = entry;
            if super::gpu::is_staged(slot, pid, surf.presents, surf.shown) {
                continue;
            }
            bounce_to_back(surf, dst_idx);
            if !super::gpu::stage_surface(slot, dst_idx as u32, 0, HEIGHT as u32) {
                let dst = super::scanout::fallback_cpu_target(dst_idx);
                return GpuMotionOutcome::FallbackPostTarget { dst, tx0, ty0, tx1, ty1, widened: true };
            }
            super::gpu::note_staged(slot, pid, surf.presents, surf.shown);
        }
    }

    let behind_m = match (under, home_surface) {
        (Some((c, _)), Some(_)) => c,
        _ => motion,
    };
    let b_look = behind_m.look(corner);
    let (has_hole, hole_x, hole_y, hole_w, hole_h, hole_ground) =
        match b_look.hole.zip(behind_m.ground) {
            Some((h, g)) => (1, h.x, h.y, h.w, h.h, g),
            None => (0, 0, 0, 0, 0, 0),
        };
    let (layer_count, layers) = match (under, home_surface) {
        (Some((c, _)), Some(h)) => (
            2,
            [
                motion_gpu_layer(c, corner, h, true, false, STAGE_CLOSING as u8, STAGE_HOME as u8),
                motion_gpu_layer(motion, corner, home, app.is_some(), true, STAGE_APP as u8, STAGE_HOME as u8),
            ],
        ),
        _ => (
            1,
            [
                motion_gpu_layer(motion, corner, home, app.is_some(), false, STAGE_APP as u8, STAGE_HOME as u8),
                Default::default(),
            ],
        ),
    };
    let cmd = MotionGpuCmd {
        dst_surf: dst_idx as u32,
        clip_x0: tx0 as i32,
        clip_y0: ty0 as i32,
        clip_x1: tx1 as i32,
        clip_y1: ty1 as i32,
        home_slot: STAGE_HOME,
        zoom: b_look.zoom,
        keep: b_look.keep,
        ground: behind_m.ground.unwrap_or(0xff00_0000),
        has_hole,
        hole_x,
        hole_y,
        hole_w,
        hole_h,
        hole_ground,
        layer_count,
        layers,
    };
    if !super::gpu::motion_composite(&cmd) {
        let dst = super::scanout::fallback_cpu_target(dst_idx);
        return GpuMotionOutcome::FallbackPostTarget {
            dst,
            tx0,
            ty0,
            tx1,
            ty1,
            widened: needs_bounce,
        };
    }
    GpuMotionOutcome::Done { tx0, ty0, tx1, ty1, dt_ns: sys::now_ns().saturating_sub(t0) }
}


impl Shell {
    /// Arm for taps now unless a finger is already down (it must lift first).
    pub fn arm_with(&mut self, finger_down: bool) {
        self.armed = !finger_down;
        self.held = finger_down;
        // (a finger still down is waited out by `armed` from here)
        self.swallow = false;
    }
    /// The trusted UI covered the screen: forget the press in progress
    /// (trusted_ui.rs). Whether a finger was down.
    pub fn forget_finger(&mut self) -> bool {
        let held = self.held;
        self.held = false;
        self.down_at = None;
        self.swallow = false;
        held
    }
}

/// How the last open or close went, for the log (`tools/moto.py meter`): when it began, how
/// many frames, the time drawing them, the gaps between them, the wait for a cold app.
#[derive(Default, Clone, Copy)]
struct MotionMeter {
    began: u64,
    frames: u32,
    draw_ns: u64,
    draw_max: u64,
    last: u64,
    gap_max: u64,
    over: u32,
    waited: u64,
    /// While the movement waits for a cold app's first frame: since when.
    wait_from: u64,
    first: u64,
    /// Where the longest gap ended (a frame's number) and where the finger let go of a
    /// closing (0: it did not): a stall before the release is the finger's (the cable's
    /// moves), at or after it the hand-over to Home's.
    gap_at: u32,
    released: u32,
    /// gaps over 20 ms after the finger let go, and the longest of them (the hand's own frames before)
    over_free: u32,
    gap_free: u64,
    /// The longest time the display held the buffer, a frame retried meanwhile.
    busy_from: u64,
    busy_max: u64,
    /// The time the hand-over to Home took (its focus and the closing app's loss of it).
    handed: u64,
    /// When the finger let go of a closing, and the time before it when nothing was due to be
    /// drawn (the finger held still, the movement at rest under it): that wait is the finger's,
    /// not a slow frame, so the gap across the release is counted from the release.
    release_at: u64,
    still: u64,
    /// A closing: how far its tile gave way as it landed (0: it went to the middle, no tile).
    nudge: f32,
}

impl MotionMeter {
    /// Whether the app in front has drawn yet (the movement goes on while it has not).
    fn app_drawn(&mut self, drawn: bool, now: u64) {
        if !drawn && self.wait_from == 0 {
            self.wait_from = now;
        } else if drawn && self.wait_from != 0 {
            self.waited += now.saturating_sub(self.wait_from);
            self.wait_from = 0;
        }
    }
    fn frame(&mut self, at: u64, drew: u64) {
        if self.busy_from != 0 {
            self.busy_max = self.busy_max.max(at.saturating_sub(self.busy_from));
            self.busy_from = 0;
        }
        if self.frames == 0 {
            self.first = at.saturating_sub(self.began);
        } else {
            let from = if self.release_at > self.last {
                self.still += self.release_at - self.last;
                self.release_at
            } else {
                self.last
            };
            let gap = at.saturating_sub(from);
            if gap > self.gap_max {
                self.gap_at = self.frames;
            }
            self.gap_max = self.gap_max.max(gap);
            if gap > 20_000_000 {
                self.over += 1;
            }
            if self.released != 0 && self.frames > self.released {
                self.gap_free = self.gap_free.max(gap);
                self.over_free += (gap > 20_000_000) as u32;
            }
        }
        self.last = at;
        self.frames += 1;
        self.draw_ns += drew;
        self.draw_max = self.draw_max.max(drew);
    }
    fn report(&self, what: &str) {
        if self.frames == 0 {
            return;
        }
        let span = self.last.saturating_sub(self.began);
        let gaps = self.frames.saturating_sub(1).max(1) as u64;
        crate::log!(
            "{what}: movement {} frames in {} ms, first after {} ms (waited for the app {} ms), gap avg {} max {} ms, over 20 ms {}, draw avg {} max {} ms",
            self.frames,
            span / 1_000_000,
            self.first / 1_000_000,
            self.waited / 1_000_000,
            Tenths::ms((self.last.saturating_sub(self.began).saturating_sub(self.first).saturating_sub(self.still)) / gaps),
            Tenths::ms(self.gap_max),
            self.over,
            Tenths::ms(self.draw_ns / self.frames.max(1) as u64),
            Tenths::ms(self.draw_max),
        );
        crate::log!(
            "{what}: longest gap at frame {} of {}, let go at {} after {} ms still (after it: over 20 ms {}, longest {} ms), display held {} ms, hand-over {} ms{}",
            self.gap_at,
            self.frames,
            self.released,
            (self.still + 500_000) / 1_000_000,
            self.over_free,
            Tenths::ms(self.gap_free),
            Tenths::ms(self.busy_max),
            Tenths::ms(self.handed),
            match (what, self.nudge) {
                ("close", n) if n > 0.0 => {
                    let tenths = (n * 1000.0 + 0.5) as u64;
                    let mut s = String::from(", landed in its tile, which gave ");
                    super::appstore::push_u64(&mut s, tenths / 10);
                    s.push('.');
                    super::appstore::push_u64(&mut s, tenths % 10);
                    s.push_str(" %");
                    s
                }
                ("close", _) => String::from(", landed in the middle (no tile)"),
                _ => String::new(),
            },
        );
    }
}

/// A count of tenths written as "16.7", with integers alone: printing a float links core's
/// float formatting (12 KiB) into the Open Runtime, whose catalog has a fixed window on the
/// handset (image/packages/package_format.py HANDSET_LIMIT). The movement lines read as before
/// (tools/moto.py meter and smooth parse them).
struct Tenths(u64);

impl Tenths {
    /// Nanoseconds as milliseconds, rounded to a tenth.
    fn ms(ns: u64) -> Tenths {
        Tenths((ns + 50_000) / 100_000)
    }
}

impl core::fmt::Display for Tenths {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        write!(f, "{}.{}", self.0 / 10, self.0 % 10)
    }
}

/// Home's tiles, where each stands now (apps/open/home: written whenever something comes in
/// front of Home; app_motion.rs `Tile::from_home` reads a line).
const HOME_TILES: &str = "/tmp/.home-tiles";
/// Sent to Home alone (a lifecycle event) the frame an application lands in its tile: x and y
/// the tile's middle, `code` how far it gives way in ten-thousandths of its size
/// (app_motion.rs `nudge`). Home answers it by drawing that tile giving way and coming back.
const LIFECYCLE_LANDED: i32 = 6;

/// The agent's screen held from the bottom edge (os/agent.js `lip`): the agent stays in front
/// while the finger drags, and Display draws the screen as the liquid's outline at its p.
#[derive(Clone, Copy)]
struct LipHold {
    owner: u32,
    lip: super::app_motion::Lip,
    /// p less the finger's way: where its way counts from (1, or where Display caught a screen
    /// still going back to 1).
    base: f32,
    /// The surface holds Home's frame (the outline covers the agent's page), not the agent's.
    home_shown: bool,
}

/// Below this p the app under the agent's screen is soon seen round the outline: the surface
/// holds Home's frame from here down. From LIP_PAGE_FROM (Display's SEEN_FROM, 0.88) up the
/// agent's page is seen through the outline: the surface holds the page from there. Between
/// them the outline covers all of the screen (beside the key, from 0.853 up) and the surface
/// keeps what it held, so a finger resting at the line does not copy a frame at each move.
const LIP_HOME_BELOW: f32 = 0.865;
const LIP_PAGE_FROM: f32 = 0.88;
/// The outline over all of the screen in the tone, the page not seen through it: where it
/// stands while what the surface holds changes.
const LIP_COVER: f32 = 0.872;

/// Last drawn motion rectangle and background parameters (`keep`, `zoom`, `hole`), enabling
/// pixel-exact dirty-rect updates whenever Home behind the window is unchanged between frames.
#[derive(Clone, Copy)]
struct MotionDirty {
    rect: super::motion_draw::Rect,
    home_pid: u32,
    home_presents: u32,
    band: u32,
    keep: u32,
    zoom: u32,
    hole: Option<(super::motion_draw::Rect, u32)>,
}

/// Cached parsed contents of `/tmp/.home-tiles`, refreshed only when the raw bytes change.
#[derive(Default)]
struct HomeTilesCache {
    raw: Vec<u8>,
    valid: bool,
    ground: Option<u32>,
    corner: Option<i32>,
    tiles: Vec<(String, super::app_motion::Tile)>,
}

impl HomeTilesCache {
    fn sync(&mut self, data: Option<&[u8]>) {
        match data {
            None => {
                if self.valid {
                    self.raw.clear();
                    self.tiles.clear();
                    self.ground = None;
                    self.corner = None;
                    self.valid = false;
                }
            }
            Some(bytes) => {
                if self.valid && self.raw.as_slice() == bytes {
                    return;
                }
                self.raw.clear();
                self.raw.extend_from_slice(bytes);
                self.tiles.clear();
                let text = core::str::from_utf8(bytes).unwrap_or("");
                self.ground = super::app_motion::ground_of(text);
                self.corner = super::app_motion::corner_of(text);
                for line in text.lines() {
                    let mut words = line.split_whitespace();
                    let Some(path) = words.next() else { continue };
                    if path == "ground" || path == "corner" {
                        continue;
                    }
                    if let Some(t) = super::app_motion::Tile::read(&mut words).filter(|t| t.on_glass()) {
                        self.tiles.push((String::from(path), t));
                    }
                }
                self.valid = true;
            }
        }
    }
}

/// A cold `open` whose `Motion::opening()` frame 0 has already started while `launch()`
/// is deferred until frame 0 is presented.
struct PendingOpen {
    caller: usize,
    path: String,
    pid: u32,
}

#[derive(Default)]
pub struct Shell {
    motion: Option<super::app_motion::Motion>,
    /// Dirty-rect state for the previous motion frame when Home behind it is static.
    motion_dirty: Option<MotionDirty>,
    /// Cached parsed `/tmp/.home-tiles`.
    home_tiles: HomeTilesCache,
    /// Cold app open deferred until frame 0 of `Motion::opening()` has been shown.
    pending_open: Option<PendingOpen>,
    /// A finger holding the agent's screen from the bottom edge.
    lip: Option<LipHold>,
    /// Let go short, the agent's screen goes back to 1 over Home's frame: whose, and when its
    /// outline covers the screen again (the agent's page goes into the surface then).
    lip_back: Option<(u32, u64)>,
    /// An app still closing into its tile when another was opened (os/shell.js: the old one's
    /// glide goes on while the new one opens): drawn under `motion` until it lands.
    closing: Option<super::app_motion::Motion>,
    /// Home has been told when the app of this pid lands in its tile (`tell_landing`).
    told: Option<u32>,
    meter: MotionMeter,
    origin: Option<(u32,super::app_motion::Tile)>,
    pub dirty: bool,
    /// A touch counts only after the finger has been lifted since coming to the front.
    pub armed: bool,
    /// The system ended the contact while the finger was still down (the agent's lip refused or
    /// let go by Display, a hold taken by another app in front): the rest of it is no one's
    /// until the lift (app_motion `swallowed`), never a fresh press mid-screen.
    swallow: bool,
    /// The app's frame made half size, for a small window (render_motion).
    half: Option<Half>,
    /// The press began on the band (trusted_ui.rs): the app never sees it.
    in_band: bool,
    held: bool,
    down_at: Option<(i32, i32, u64)>,
    /// Where the finger was last reported, so a contact that has not moved
    /// does not wake the app again.
    last_xy: (i32, i32),
    /// Per-slot active multi-touch coordinates delivered to an opted-in front app.
    mt_slots: [Option<(i32, i32)>; 16],
    pub message: String,
}

mod font {
    include!(env!("VIOLET_GLYPHS_RS"));
    pub fn tables() -> (&'static [u8], &'static [[u8; 5]]) {
        (ALPHABET, GLYPHS)
    }
}
pub fn glyph(c: u8) -> Option<&'static [u8; 5]> {
    let (alphabet, glyphs) = font::tables();
    let c = c.to_ascii_uppercase();
    alphabet.iter().position(|&a| a == c).map(|i| &glyphs[i])
}
pub const BG: u32 = 0xff191620;
pub const PANEL: u32 = 0xff302a39;
pub const INK: u32 = 0xffeeeaf8;
pub const ACCENT: u32 = 0xffd1b0fe;
pub const ALERT: u32 = 0xffff5a5f;
pub const OK_GREEN: u32 = 0xff6ee7a8;

/// What the finger holding the agent's screen did, to Display (protocol.rs SCREEN_LIP): the p
/// it draws the screen's outline at (None: refused, it draws no liquid here).
fn lip_call(value: u32, x: f32, under: bool, now: bool) -> Option<f32> {
    let mut m = Message::new(EXECUTE, SCREEN_LIP, value);
    m.arg = x.to_bits();
    m.data[0] = under as u8;
    m.data[1] = now as u8;
    let r = m.call(sys::SLOT_DISPLAY);
    super::trusted_ui::note_word(r.value);
    (r.op == OK).then(|| f32::from_bits(r.arg))
}

pub(super) const LAUNCH_GROUND: u32 = 0xffffffff;

pub(super) fn fill(x: usize, y: usize, w: usize, h: usize, color: u32) {
    // Into the back surface (scanout.rs), cached ordinary memory: a row is
    // one fill. Display shows the rows drawn once a pass (scanout.rs
    // `show_drawn`), below the band, which is Display's. While system UI is
    // up nothing of ours is shown, so nothing is drawn.
    if super::trusted_ui::covers() {
        return;
    }
    let (x0, x1, y1) = (x.min(WIDTH), (x + w).min(WIDTH), (y + h).min(HEIGHT));
    if x0 >= x1 || y >= y1 {
        return;
    }
    // Display may still show the back surface for the rest of the panel's
    // frame (at most a few milliseconds; `target` stops waiting after 100).
    let fb = loop {
        if let Some(fb) = super::scanout::target(x0 as u32, y as u32, x1 as u32, y1 as u32) {
            break fb;
        }
        sys::pause();
    };
    for row in y..y1 {
        let line = unsafe { core::slice::from_raw_parts_mut((fb as *mut u32).add(row * WIDTH + x0), x1 - x0) };
        line.fill(color);
    }
    super::scanout::mark_dirty(x0 as u32, y as u32, x1 as u32, y1 as u32);
}
fn text(x: usize, y: usize, s: &str, scale: usize, color: u32) {
    for (n, c) in s.bytes().enumerate() {
        let Some(g) = glyph(c) else { continue };
        for (col, &bits) in g.iter().enumerate() {
            for bit in 0..7 {
                if bits & (1 << bit) != 0 {
                    fill(x + (6 * n + col) * scale, y + bit * scale, scale, scale, color);
                }
            }
        }
    }
}

/// The page and frame window shared with Camera (see services/camera/process.rs).
pub mod camera {
    const PAGE: *mut u32 = 0x0912_0000 as *mut u32;
    const WINDOW: usize = 0x0b00_0000;
    fn get(i: usize) -> u32 {
        unsafe { PAGE.add(i).read_volatile() }
    }
    /// Camera writes its magic when it starts; the page exists only with Camera.
    pub fn present(mapped: bool) -> bool {
        mapped && get(8) == 0x314d_4143
    }
    pub fn want(on: bool) {
        unsafe { PAGE.write_volatile(on as u32) }
    }
    pub fn facing() -> u32 {
        get(1)
    }
    pub fn flip() -> u32 {
        let next = if get(1) == 0 { 1 } else { 0 };
        unsafe { PAGE.add(1).write_volatile(next) };
        next
    }
    /// An app has the camera on (the band's CAM).
    pub fn wanted() -> bool {
        get(0) != 0
    }
    pub fn frames() -> u32 {
        get(10)
    }
    /// Power's last answer to Camera about the front sensor's DVDD (PM6125
    /// GPIO1; targets/moto-g-play-2024/camera.rs `pmic_gpio1_set`), logged when
    /// it changes: words 24..34 the pin's report, 34 the reply's op << 8 | state.
    #[cfg(not(small_catalog))]
    fn dvdd() {
        static LAST: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
        let answer = get(34);
        if answer == 0 {
            return;
        }
        let mut report = [0u8; 40];
        let mut sig = answer;
        for i in 0..10 {
            let w = get(24 + i);
            report[4 * i..4 * i + 4].copy_from_slice(&w.to_le_bytes());
            sig = sig.rotate_left(5) ^ w;
        }
        if LAST.swap(sig, core::sync::atomic::Ordering::Relaxed) == sig {
            return;
        }
        let report = super::super::haptic::Report(report);
        if answer >> 8 == 0 && report.known() {
            super::super::Log::line(format_args!("camera: front DVDD {}", report));
        } else {
            super::super::Log::line(format_args!("camera: front DVDD not switched: Power answered op {}", answer >> 8));
        }
    }

    /// The CameraFrame header (runtime/open/abi.rs) for the newest frame, its
    /// offset in the window and its length, or the header alone after a failure.
    pub fn newest() -> ([u32; 8], Option<(usize, usize)>) {
        let (state, error) = (get(9), get(16));
        let frames = get(10);
        let h = [0x3146_4356, frames, get(12), get(13), get(14), get(15), get(17), state | error << 8];
        let frame = (state == 2).then(|| (WINDOW + get(11) as usize, (h[4] * h[3]) as usize));
        static LAST: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(u32::MAX);
        let sig = (state << 24) ^ error;
        if LAST.swap(sig, core::sync::atomic::Ordering::Relaxed) != sig {
            super::super::Log::line(format_args!(
                "camera: state={} err=0x{:x} sensor=0x{:x} frames={} aux=0x{:x}",
                state, error, get(17), frames, get(23)
            ));
            #[cfg(not(small_catalog))]
            dvdd();
        }
        (h, frame)
    }
}

/// Shared state/command pages for the isolated Fingerprint service (ID 30).
pub mod fp {
    use alloc::string::String;
    use core::sync::atomic::{fence, AtomicU32, Ordering};

    const STATE_PAGE: *const u32 = 0x0912_1000 as *const u32;
    const CMD_PAGE: *mut u32 = 0x091c_0000 as *mut u32;
    const MAGIC: u32 = 0x3130_5046; // "FP01"
    static CMD_SEQ: AtomicU32 = AtomicU32::new(0);

    #[inline(always)]
    fn get(i: usize) -> u32 {
        unsafe { STATE_PAGE.add(i).read_volatile() }
    }

    pub fn present(mapped: bool) -> bool {
        mapped && get(0) == MAGIC
    }

    pub fn touch_seq() -> u32 {
        let s = get(5);
        fence(Ordering::Acquire);
        s
    }

    pub fn touch_down() -> bool {
        get(4) != 0
    }

    pub fn gesture() -> (u32, u32) {
        (get(6), get(7))
    }

    pub fn send_cmd(op: u32, arg: u32) {
        unsafe {
            CMD_PAGE.add(1).write_volatile(op);
            CMD_PAGE.add(2).write_volatile(arg);
            fence(Ordering::Release);
            let next = CMD_SEQ.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
            CMD_PAGE.add(0).write_volatile(next);
            fence(Ordering::Release);
        }
    }

    fn state_name(s: u32) -> &'static str {
        match s {
            0 => "off",
            1 => "init",
            2 => "wakeup",
            3 => "touched",
            4 => "enrolling",
            5 => "identifying",
            6 => "sleep",
            7 => "error",
            _ => "unknown",
        }
    }

    fn op_status_name(s: u32) -> &'static str {
        match s {
            0 => "idle",
            1 => "wait_finger",
            2 => "progress",
            3 => "done",
            4 => "match",
            5 => "nomatch",
            6 => "bad_quality",
            7 => "canceled",
            8 => "error",
            _ => "unknown",
        }
    }

    pub fn status_line() -> String {
        fence(Ordering::Acquire);
        let state = state_name(get(1));
        let cnt = (get(8) as usize).min(5);
        let mut s = String::from("ready=1 hwid=");
        super::super::appstore::push_hex(&mut s, get(2));
        s.push_str(" state=");
        s.push_str(state);
        super::push_kv_list(&mut s, &[
            (" gpio83=", get(3) as u64),
            (" touch=", get(4) as u64),
            (" touch_seq=", get(5) as u64),
            (" gesture=", get(6) as u64),
            (" hold_ms=", get(7) as u64),
            (" enrolled=", cnt as u64),
        ]);
        s.push_str(" ids=");
        if cnt == 0 {
            s.push('-');
        } else {
            for i in 0..cnt {
                if i > 0 {
                    s.push(',');
                }
                super::super::appstore::push_u64(&mut s, u64::from(get(9 + i)));
            }
        }
        super::push_kv_u(&mut s, " op=", u64::from(get(15)));
        s.push_str(" op_status=");
        s.push_str(op_status_name(get(16)));
        super::push_kv_list(&mut s, &[
            (" rem=", get(17) as u64),
            (" steps=", get(18) as u64),
            (" last_id=", get(19) as u64),
            (" score=", get(20) as u64),
            (" db_bytes=", get(21) as u64),
            (" saved=", get(22) as u64),
            (" km=", get(25) as u64),
            (" hat=", get(26) as u64),
            (" event_seq=", get(27) as u64),
        ]);
        s.push_str(" err=");
        super::super::appstore::push_hex(&mut s, get(23));
        s.push('\n');
        s
    }

    pub fn command(line: &str) -> String {
        let mut w = line.split_whitespace();
        match (w.next(), w.next()) {
            (Some("status"), None) => status_line(),
            (Some("wakeup"), None) => { send_cmd(1, 0); String::from("ok\n") }
            (Some("enrol"), Some("start")) => { send_cmd(2, 0); String::from("ok\n") }
            (Some("enrol"), Some("cancel")) => { send_cmd(3, 0); String::from("ok\n") }
            (Some("identify"), Some("start")) => { send_cmd(4, 0); String::from("ok\n") }
            (Some("identify"), Some("stop")) => { send_cmd(5, 0); String::from("ok\n") }
            (Some("delete"), Some("all")) => { send_cmd(7, 0); String::from("ok\n") }
            (Some("delete"), Some(id_s)) => match id_s.parse::<u32>() {
                Ok(id) if id != 0 => { send_cmd(6, id); String::from("ok\n") }
                _ => String::from("error invalid id\n"),
            },
            (Some("sleep"), None) => { send_cmd(8, 0); String::from("ok\n") }
            _ => String::from("error unknown bio command\n"),
        }
    }

    static mut LOCK_SENSOR_ARMED: bool = false;
    static mut COVERED_CANCELED: bool = false;

    /// Synchronize sensor operating mode with Display lock-screen / sleep state.
    pub fn sync_lock_sensor(mapped: bool, locked: bool, covered: bool, asleep: bool, fp_armed: bool) {
        if !present(mapped) {
            return;
        }
        unsafe {
            // Stop any app-initiated enrollment when covered by system UI or sleeping.
            if (covered || asleep) && !COVERED_CANCELED && get(1) == 4 {
                send_cmd(3, 0); // CMD_ENROL_CANCEL
            }
            COVERED_CANCELED = covered || asleep;

            let want_identify = !asleep && locked && fp_armed && get(8) > 0;
            if want_identify {
                if !LOCK_SENSOR_ARMED || get(1) != 5 {
                    send_cmd(4, 0); // CMD_IDENTIFY_START
                    LOCK_SENSOR_ARMED = true;
                }
            } else if LOCK_SENSOR_ARMED {
                if asleep {
                    send_cmd(8, 0); // CMD_DEEP_SLEEP
                } else {
                    send_cmd(1, 0); // CMD_WAKEUP_ARM
                }
                LOCK_SENSOR_ARMED = false;
            }
        }
    }
}

/// The microphone stream from Audio, in the pages after the PCM ring
/// (services/audio/process.rs, mod stream). Audio copies samples while
/// CAPTURE_WANTED is 1, which it is while any app has /dev/violet/mic open.
pub mod mic {
    use super::super::{mic_policy, request, request_with};
    use crate::protocol::*;
    use core::sync::atomic::{AtomicU32, Ordering};
    const _: () = assert!(mic_policy::MIC_KEEP_ASLEEP == MIC_KEEP_ASLEEP);
    const HEADER: *mut u32 = 0x0910_0000 as *mut u32;
    const RING: *const i16 = 0x0911_1000 as *const i16;
    pub const SAMPLES: u32 = 8 * 4096 / 2;
    static READERS: AtomicU32 = AtomicU32::new(0);
    pub fn written() -> u32 {
        unsafe { HEADER.add(17).read_volatile() }
    }
    /// Start (or keep) the microphone for one more reader.
    pub fn open(keep_asleep: bool) -> u32 {
        READERS.fetch_add(1, Ordering::Relaxed);
        unsafe { HEADER.add(16).write_volatile(1) };
        // Not under system UI (a prompt, the passcode pad, the lock screen):
        // it resumes when that goes (trusted_ui.rs ui_switch).
        if !super::super::trusted_ui::covers() {
            request_with(EXECUTE, MICROPHONE, MIC_LISTEN, mic_policy::mic_listen_arg(keep_asleep));
        }
        written()
    }
    /// Some app has the microphone open (the band's MIC).
    pub fn active() -> bool {
        READERS.load(Ordering::Relaxed) > 0
    }
    pub fn single_reader() -> bool {
        READERS.load(Ordering::Relaxed) == 1
    }
    /// The microphone again after the app in front changed (it turns off then).
    pub fn resume(keep_asleep: bool) {
        let mode = super::super::trusted_ui::word() & SCREEN_MODE;
        if mic_policy::may_resume_mic(READERS.load(Ordering::Relaxed), mode, keep_asleep) {
            request_with(EXECUTE, MICROPHONE, MIC_LISTEN, mic_policy::mic_listen_arg(keep_asleep));
        }
    }
    /// Re-sync Runtime's `MIC_KEEP_ASLEEP` flag after a reader closes/exits/revokes
    /// while other readers remain, so a non-system app cannot inherit screen-off capture.
    pub fn sync_keep_asleep(keep_asleep: bool, stop_if_unprivileged: bool) {
        if READERS.load(Ordering::Relaxed) == 0 {
            return;
        }
        if !keep_asleep && stop_if_unprivileged {
            request(EXECUTE, MICROPHONE, MIC_OFF);
        } else if !super::super::trusted_ui::covers() {
            request_with(EXECUTE, MICROPHONE, MIC_LISTEN, mic_policy::mic_listen_arg(keep_asleep));
        }
    }
    pub fn close() {
        if READERS.fetch_sub(1, Ordering::Relaxed) == 1 {
            unsafe { HEADER.add(16).write_volatile(0) };
            request(EXECUTE, MICROPHONE, MIC_OFF);
        }
    }
    /// Samples after `seen`, up to `max`; an overrun skips to the newest second.
    pub fn take(seen: &mut u32, max: usize) -> alloc::vec::Vec<u8> {
        let w = written();
        core::sync::atomic::fence(Ordering::Acquire);
        if w.wrapping_sub(*seen) > SAMPLES {
            *seen = w.wrapping_sub(SAMPLES);
        }
        let n = (w.wrapping_sub(*seen) as usize).min(max);
        let mut v = alloc::vec::Vec::with_capacity(n * 2);
        for k in 0..n as u32 {
            let s = unsafe { RING.add((seen.wrapping_add(k) % SAMPLES) as usize).read_volatile() };
            v.extend_from_slice(&s.to_le_bytes());
        }
        *seen = seen.wrapping_add(n as u32);
        v
    }
}

/// The PCM ring shared with Audio (see services/audio/process.rs).
const PCM_HEADER: *mut u32 = 0x0910_0000 as *mut u32;
const PCM_RING: *mut [i16; 2] = 0x0910_1000 as *mut [i16; 2];
const PCM_FRAMES: u32 = 16 * 4096 / 4;
/// Audio writes its magic when it starts; the pages exist only with Audio.
pub fn audio_present(mapped: bool) -> bool {
    mapped && unsafe { PCM_HEADER.read_volatile() } == 0x314d_4350
}
fn pcm_heads() -> (u32, u32) {
    unsafe { (PCM_HEADER.add(2).read_volatile(), PCM_HEADER.add(3).read_volatile()) }
}
/// Frames the stream at `at` may still queue (pcmmix.rs).
fn pcm_room(at: Option<u32>) -> u32 {
    let (written, played) = pcm_heads();
    super::pcmmix::room(at, written, played, PCM_FRAMES)
}
/// Mix whole frames from `data` (after any partial frame left over) into the
/// ring at the stream's position `at` (pcmmix.rs). Returns the bytes taken,
/// which may be fewer than given when the stream's room runs out.
pub fn audio_write(channels: u32, pending: &mut Vec<u8>, at: &mut Option<u32>, data: &[u8]) -> usize {
    let (mut written, played) = pcm_heads();
    core::sync::atomic::fence(core::sync::atomic::Ordering::Acquire);
    // The ring is this runtime's to write; Audio only reads it.
    let ring = unsafe { core::slice::from_raw_parts_mut(PCM_RING, PCM_FRAMES as usize) };
    let take = super::pcmmix::write(ring, &mut written, played, at, channels, pending, data);
    core::sync::atomic::fence(core::sync::atomic::Ordering::Release);
    unsafe { PCM_HEADER.add(2).write_volatile(written) };
    take
}

pub const ROW_Y: usize = 260;
pub const ROW_H: usize = 80;
const ROWS: usize = (HOME_Y - 40 - ROW_Y) / ROW_H;
const BG_ROW: u32 = 0xff231d2e;
pub const HOME_Y: usize = 1380;

/// Row height for a list of `n` programs: 80 px while they fit, then smaller
/// (down to 40) so installed apps never fall off the end. QEMU tests use the same rule.
pub fn row_height(n: usize) -> usize {
    if n <= ROWS { ROW_H } else { ((HOME_Y - 40 - ROW_Y) / n).max(40) }
}

/// Shared settings (see "get" and "set" in /dev/violet/sys).
const SETTINGS: &str = super::manifest::SETTINGS;

fn setting_key(k: &str) -> bool {
    (1..=64).contains(&k.len()) && k.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

/// High-frequency live IPC keys (Home <-> Agent UI state) live strictly in RAM
/// instead of persisting to UFS flash storage on every tick, as do the "ui."
/// hand-offs between apps (Home's "ui.settings wifi" opens Settings at Wi-Fi).
fn is_ephemeral_setting(k: &str) -> bool {
    // "sound.<app>": the level of the sound an application makes or hears, about thirty
    // times a second, so that its tile on Home can move with it (Faceplate round 15).
    // "ui.*": transient UI navigation hints (e.g. "ui.settings wifi" from Home setup).
    k.starts_with("agent.") || k.starts_with("sound.") || k.starts_with("ui.")
}

impl Runtime {
    /// The voice agent has a Mac: "peer" in its state, /data/agent.
    pub fn agent_paired(&self) -> bool {
        self.fs.with("/data/agent", |d| d.split(|&b| b == b'\n').any(|l| l.starts_with(b"peer "))) == Some(true)
    }
    pub(super) fn settings_text(&self) -> String {
        self.fs.with(SETTINGS, |d| String::from_utf8_lossy(d).into_owned()).unwrap_or_default()
    }
    pub(super) fn setting(&self, key: &str) -> Option<String> {
        if is_ephemeral_setting(key) {
            return self.ephemeral_settings.get(key).cloned();
        }
        self.settings_text().lines().find_map(|l| l.split_once('=').filter(|(k, _)| *k == key).map(|(_, v)| String::from(v)))
    }

    /// Titles from /apps/.home ("name<TAB>title" lines), for the apps that have one.
    pub(super) fn titles(&self) -> Vec<(String, String)> {
        let Some(home) = self.fs.contents("/apps/.home") else { return Vec::new() };
        core::str::from_utf8(home)
            .unwrap_or("")
            .lines()
            .filter_map(|l| l.split_once('\t'))
            .map(|(n, t)| (String::from(n), String::from(t)))
            .collect()
    }
    /// Programs under /apps: titled apps first, then the rest, each sorted.
    pub fn app_entries(&self) -> Vec<String> {
        let titled: Vec<String> = self.titles().into_iter().map(|(n, _)| n).collect();
        let mut out: Vec<String> = titled
            .iter()
            .filter(|n| self.fs.stat(&super::appstore::app_path(n)).is_some())
            .map(|n| super::appstore::app_path(n))
            .collect();
        for (n, _) in self.fs.list("/apps") {
            if !n.starts_with('.') && !titled.contains(&n) {
                let p = super::appstore::app_path(&n);
                if p != super::HOME_APP {
                    out.push(p);
                }
            }
        }
        out
    }

    /// Start the Home app, if there is one. It stays running; "home" shows it.
    /// `agent`: also the paired agent behind it (at first focus; not after a
    /// contained fault, mod.rs `recover`, where it may be running still).
    pub fn start_home(&mut self, agent: bool) {
        if self.fs.stat(super::HOME_APP).is_none() {
            return;
        }
        match self.launch(super::HOME_APP, &[], None) {
            Ok(i) => {
                self.home = Some(i);
                self.set_foreground(Some(i));
            }
            Err(e) => crate::log!("could not start Home: {}", e),
        }
        // A paired voice agent starts behind Home, so it hears the user without
        // being opened first (its state is /data/agent; "peer" once paired).
        let paired = agent && self.agent_paired();
        if paired && self.fs.stat(super::appstore::INSTALLER).is_some() {
            match self.launch(super::appstore::INSTALLER, &[], None) {
                Ok(_) => crate::log!("started the agent in the background"),
                Err(e) => crate::log!("could not start the agent: {}", e),
            }
        }
    }
    /// Show the Home app when nothing else is in front (or the list without one).
    pub fn show_home(&mut self) {
        match self.home {
            Some(h) if self.apps[h].is_some() => {
                if self.foreground != Some(h) {
                    self.set_foreground(Some(h));
                    self.refresh(h);
                    self.lifecycle(h, LIFECYCLE_FOCUS_GAINED);
                }
            }
            _ => self.shell.dirty = true,
        }
    }

    pub fn draw_shell(&mut self) {
        self.shell.dirty = false;
        fill(0, 0, WIDTH, HEIGHT, BG);
        text(42, 60, "VIOLET OS", 3, ACCENT);
        text(42, 110, "OPEN APPS", 8, INK);
        let entries = self.app_entries();
        if entries.is_empty() {
            text(42, ROW_Y, "NO APPS IN /APPS", 4, INK);
        }
        let titles = self.titles();
        let h = row_height(entries.len());
        let fits = (HOME_Y - 40 - ROW_Y) / h;
        for (i, path) in entries.iter().take(fits).enumerate() {
            let y = ROW_Y + i * h;
            let name = path.trim_start_matches("/apps/");
            let title = titles.iter().find(|(n, _)| n == name).map(|(_, t)| t.to_ascii_uppercase());
            fill(42, y, WIDTH - 84, h - 12, if title.is_some() { PANEL } else { BG_ROW });
            let shown: String = title.as_deref().unwrap_or(name).chars().take(16).collect();
            let scale = if h == ROW_H { if title.is_some() { 5 } else { 4 } } else if h >= 52 { 4 } else { 3 };
            text(72, y + (h - 12 - 7 * scale) / 2, &shown, scale, INK);
            match (0..MAX_APPS).find(|&n| self.started_from(n, path)).and_then(|n| self.apps[n].as_ref()) {
                Some(a) if a.frozen.is_some() => {
                    fill(42, y, 10, h - 12, ALERT);
                    if h == ROW_H {
                        text(72, y + 52, "FROZEN BY VIOLET SHIELD", 2, ALERT);
                    }
                }
                Some(_) => text(WIDTH - 72 - 7 * 2 * 8, y + (h - 12 - 14) / 2, "RUNNING", 2, ACCENT),
                None => {}
            }
        }
        if !self.shell.message.is_empty() {
            let m: String = self.shell.message.chars().take(36).collect();
            text(42, HOME_Y - 50, &m, 3, ACCENT);
        }
        fill(42, HOME_Y, WIDTH - 84, 150, PANEL);
        text(78, HOME_Y + 54, "HOME", 7, INK);
        self.draw_shield_status();
        super::scanout::show_drawn(&mut self.beam, super::trusted_ui::covers());
    }

    /// One line under the title: the companion link and the live Shields.
    pub fn draw_shield_status(&mut self) {
        fill(42, 190, WIDTH - 84, 40, BG);
        let linked = self.sentinel.online();
        let frozen = self.apps.iter().flatten().filter(|a| a.frozen.is_some()).count();
        let rules = self.shield.active();
        let mut line = String::from("SHIELD ");
        line.push_str(if linked { "LINKED" } else { "OFFLINE" });
        push_kv_u(&mut line, " - ", rules as u64);
        line.push_str(if rules == 1 { " RULE - " } else { " RULES - " });
        super::appstore::push_u64(&mut line, frozen as u64);
        line.push_str(" FROZEN");
        text(42, 196, &line, 3, if frozen > 0 { ALERT } else if linked { OK_GREEN } else { ACCENT });
    }

    fn shell_tap(&mut self, x: i32, y: i32) {
        let y = y as usize;
        if (HOME_Y..HOME_Y + 150).contains(&y) {
            if self.home.is_some() {
                self.show_home();
            } else {
                request(EXECUTE, OPEN, LAUNCHER);
            }
            return;
        }
        if y < ROW_Y || x < 42 || x > (WIDTH - 42) as i32 {
            return;
        }
        let entries = self.app_entries();
        let row = (y - ROW_Y) / row_height(entries.len());
        let Some(path) = entries.into_iter().nth(row) else { return };
        crate::log!("app list: tap at {},{} -> {}", x, y, path);
        if let Some(i) = (0..MAX_APPS).find(|&i| self.started_from(i, &path)) {
            self.set_foreground(Some(i));
            self.refresh(i);
            self.lifecycle(i, LIFECYCLE_FOCUS_GAINED);
            return;
        }
        match self.launch(&path, &[], None) {
            Ok(i) => {
                self.shell.message.clear();
                self.set_foreground(Some(i));
                let bg = self.launch_ground();
                fill(0, 0, WIDTH, HEIGHT, bg);
            }
            Err(e) => {
                crate::log!("could not start {}: {}", path, e);
                self.shell.message = e;
                self.shell.dirty = true;
            }
        }
    }

    // Own the contact until release, including when the user catches an opening or returning app.
    fn home_contact(&mut self, i: usize, x: i32, y: i32, down: bool, now: u64) -> bool {
        use super::app_motion::{Edge, Motion, Tile, EDGE, H, MARGIN};
        if self.home == Some(i) || !self.focused || super::trusted_ui::covers() { return false; }
        let Some(app) = self.apps[i].as_ref() else { return false };
        let owner = app.pid;
        let agent = cfg!(band_over_app) && self.started_from(i, "/apps/agent");
        // the agent's screen held from the bottom edge: the finger draws its outline in until
        // it lets go
        if let Some(hold) = self.shell.lip.filter(|h| h.owner == owner) {
            if !(down && !self.shell.held) {
                self.lip_contact(i, hold, x, y, down, now);
                return true;
            }
            // a finger come down while the hold thought one was still on the glass (its lift
            // never reached the shell): the old hold is over, and this is a contact of its own
            self.lip_cancel();
        }
        // A finger down in the strip (or the margin above it, where only a flick whose first
        // move carries back into the strip becomes the gesture): undecided until it moves, the
        // same for every app, the agent too (app_motion `touch`).
        if down && !self.shell.held && y >= H - EDGE - MARGIN {
            if !self.shell.motion.is_some_and(|m| m.owner == owner) {
                let tile = self.home_tile(i, owner);
                let mut motion = Motion::opened(owner, tile.unwrap_or(Tile::fallback()), now);
                motion.at_home = tile.is_some();
                motion.ground = self.home_ground();
                motion.corner = self.home_corner();
                self.shell.motion = Some(motion);
            }
            self.shell.motion.as_mut().unwrap().grab(x, y, now);
            self.shell.held = true;
            self.shell.last_xy = (x, y);
            return true;
        }
        let Some(m) = self.shell.motion.as_mut().filter(|m| m.owner == owner && m.has_contact()) else { return false };
        let edge = m.touch(x, y, down, now);
        let lip = m.lip();
        let idle = m.shows_app() && !m.has_contact();
        let decided = m.decided;
        match edge {
            Edge::Kept => {}
            // The agent's own screen is left from the bottom edge as any application is, but it
            // runs back into the liquid (Faceplate rounds 34 and 35), and it follows the finger
            // there (os/agent.js `lip`): once the drag is the Home gesture the screen IS the
            // liquid's outline at the finger's p, drawn by Display, while the agent stays in
            // front; let go, it closes from there or goes back (`lip_contact`). One movement:
            // no app shrinks under it. Where Display draws no liquid it goes to Home at once
            // and Display's closing is that movement; the rest of the contact is no one's.
            Edge::Began if agent => {
                self.shell.motion = None;
                self.shell.last_xy = (x, y);
                self.shell.held = true;
                if lip.is_some_and(|lip| self.lip_begin(i, owner, lip)) {
                    return true;
                }
                crate::log!("agent screen: Display draws no liquid here, Home at once");
                self.shell.swallow = true;
                self.hand_to_home();
                return true;
            }
            Edge::Began => {}
            // A contact in the edge strip that did not become the Home gesture is the app's: a
            // tap there (space, 123, the action key in the keyboard's bottom padding) or a drag
            // that went sideways or down. It reaches the app as it happened, from its start.
            Edge::Hand { origin: (ox, oy) } => {
                if idle {
                    self.shell.motion = None;
                }
                // a lift is where the finger last was (the controller's release need not carry a
                // place: QEMU's is 0, 0), as touch_at's own lifts are
                let (x, y) = if down { (x, y) } else { self.shell.last_xy };
                self.shell.held = down;
                self.shell.last_xy = (x, y);
                let t = now / 1000;
                self.event(i, InputEvent { timestamp_us: t, kind: EVENT_TOUCH_DOWN, code: 0, x: ox, y: oy, value: 0 });
                self.event(i, InputEvent { timestamp_us: t, kind: if down { EVENT_TOUCH_MOVE } else { EVENT_TOUCH_UP }, code: 0, x, y, value: 0 });
                return true;
            }
            Edge::Let { home } | Edge::Jumped { home } => {
                if let Some(d) = decided {
                    crate::log!(
                        "swipe let go: {} ({}), rise {} px at {} {} px/s, {} moves, the last {} ms before the lift, ring={}",
                        if home { "home" } else { "back" }, d.why, d.rise as i32, d.vx as i32, d.vy as i32, d.moves, d.quiet_ms,
                        if self.ring.live() { "live" } else { "off" },
                    );
                }
                // (last_xy stays where the finger was last seen: a lift need not carry a place, and
                // another finger's press sets its own below)
                self.shell.held = false;
                self.shell.meter.released = self.shell.meter.frames;
                self.shell.meter.release_at = now;
                if home {
                    // Committed to Home: from now on every touch is Home's, while the closing
                    // movement goes on drawing (os/shell.js close(): `current` is cleared at once).
                    let t0 = sys::now_ns();
                    self.hand_to_home();
                    self.shell.meter.handed = sys::now_ns().saturating_sub(t0);
                }
                if let Edge::Jumped { .. } = edge {
                    // another finger: a contact of its own, routed as a new press
                    crate::log!("swipe: another finger at {},{}", x, y);
                    self.touch_at(x, y, true, now);
                }
                return true;
            }
        }
        self.shell.held = down;
        self.shell.last_xy = (x, y);
        true
    }

    /// The finger was lost without its lift (`why`: Display's word says no finger is down while
    /// the shell thinks one is, and every report waiting was taken; or Display owed a lift for a
    /// contact it took away: mod.rs). A swipe it held goes back to its app, never home; the
    /// agent's screen goes back to 1; an app holding it gets its lift where the finger was last
    /// (there is no cancel event yet).
    pub(super) fn touch_lost(&mut self, why: &str) {
        if !self.shell.armed {
            // (a finger waited out since coming to the front: it is off the glass now)
            self.shell.armed = true;
            self.shell.held = false;
            self.shell.swallow = false;
            return;
        }
        if !self.shell.held && !self.shell.swallow {
            return;
        }
        crate::log!("touch: {}, the finger is let go at {},{}", why, self.shell.last_xy.0, self.shell.last_xy.1);
        self.shell.swallow = false;
        let now = sys::now_ns();
        if let Some(m) = self.shell.motion.as_mut().filter(|m| m.has_contact()) {
            m.cancel(now);
            self.shell.held = false;
            return;
        }
        if self.shell.lip.is_some() {
            self.lip_cancel();
            self.shell.held = false;
            return;
        }
        let (x, y) = self.shell.last_xy;
        self.touch_at(x, y, false, now);
        self.shell.held = false;
    }

    /// Make Home the app in front without ending the movement in progress: the app that is
    /// closing loses focus, Home gains it and takes every touch, and motion_tick keeps
    /// drawing the closing app's last frame over Home's live one until it lands.
    fn hand_to_home(&mut self) {
        let Some(h) = self.home.filter(|&h| self.apps[h].is_some()) else { return };
        if self.foreground == Some(h) {
            return;
        }
        // (it goes into Home: Home is drawn round it from now on, not the app that opened it)
        if let Some(m) = self.shell.motion.as_mut() {
            m.under = None;
        }
        self.front(Some(h), true);
        self.lifecycle(h, LIFECYCLE_FOCUS_GAINED);
    }

    /// The drag up from the bottom edge on the agent's screen is recognised: Display takes the
    /// screen as the liquid's outline at the finger's p (protocol.rs SCREEN_LIP). False: it
    /// draws no liquid here (the caller goes to Home at once).
    fn lip_begin(&mut self, i: usize, owner: u32, lip: super::app_motion::Lip) -> bool {
        // (caught on its way back before the page was in the surface: Home's frame is there)
        let back = self.shell.lip_back.take().filter(|&(o, _)| o == owner);
        let way = lip.way();
        let Some(p) = lip_call(LIP_HOLD, way, false, true) else {
            self.shell.lip_back = back;
            return false;
        };
        let mut hold = LipHold { owner, lip, base: p - way, home_shown: back.is_some() };
        hold.lip.p = p;
        match self.lip_switch(i, &mut hold, p) {
            Some(true) => hold.lip.p = lip_call(LIP_HOLD, way, false, true).unwrap_or(p),
            Some(false) => {}
            None => return false,
        }
        self.shell.lip = Some(hold);
        true
    }

    /// Before the outline at `next` is drawn, the surface holds what is seen with it: the
    /// agent's page from LIP_PAGE_FROM up (seen through the outline), Home's frame below
    /// LIP_HOME_BELOW (seen round it). While it changes, the outline stands over all of the
    /// screen in the tone (LIP_COVER), so neither is ever seen where the other belongs. Some(true):
    /// it changed (the outline at `next` is to be printed at once); None: Display let go of it.
    fn lip_switch(&mut self, i: usize, hold: &mut LipHold, next: f32) -> Option<bool> {
        let to_page = hold.home_shown && next >= LIP_PAGE_FROM;
        let to_home = !hold.home_shown && next < LIP_HOME_BELOW && self.home_surface().is_some();
        if !(to_page || to_home) {
            return Some(false);
        }
        lip_call(LIP_HOLD, LIP_COVER - hold.base, false, true)?;
        if self.lip_show(if to_page { Some(i) } else { self.home }) {
            hold.home_shown = to_home;
        }
        Some(true)
    }

    /// The finger holding the agent's screen (app `i`) moved or let go. While it drags, the
    /// screen follows it (agent.js `p.set(clamp(1 + dy / span(), 0.02, 1.02))`), Display
    /// printing the outline once a panel frame (at once where what is under it changes). Let
    /// go, where the throw would carry it short of 0.72 it closes from where it stands at the
    /// hand's speed and only then does Home come in front; otherwise it goes back to 1 with
    /// the hand's speed and the agent stays.
    fn lip_contact(&mut self, i: usize, mut hold: LipHold, x: i32, y: i32, down: bool, now: u64) {
        if let Some(lift) = hold.lip.jumped(x, y, now).filter(|_| down) {
            // another finger (a palm, the other hand): the swipe lets go where it was last seen,
            // as any app's does (app_motion `Edge::Jumped`), and this report is a press of its own
            crate::log!("agent screen: another finger at {},{}", x, y);
            let (lx, ly) = hold.lip.last();
            self.lip_contact(i, hold, lx, ly, false, lift);
            self.touch_at(x, y, true, now);
            return;
        }
        // (a lift is where the finger last was: its own report need not carry a place)
        self.shell.last_xy = if down { (x, y) } else { hold.lip.last() };
        self.shell.held = down;
        if down {
            if !hold.lip.moved(x, y, now) {
                // (a move along the edge only: its sample is kept, the hand's speed reads it)
                self.shell.lip = Some(hold);
                return;
            }
            let way = hold.lip.way();
            let next = (hold.base + way).clamp(0.02, 1.02);
            let held = match self.lip_switch(i, &mut hold, next) {
                Some(changed) => lip_call(LIP_HOLD, way, false, changed),
                None => None,
            };
            let Some(p) = held else {
                // Display let go of it (the screen covered, turned off): the page whole again,
                // and the rest of this contact is no one's (the agent never had its press)
                self.shell.lip = None;
                self.shell.swallow = true;
                self.lip_show(Some(i));
                return;
            };
            hold.lip.p = p;
            self.shell.lip = Some(hold);
            return;
        }
        self.shell.lip = None;
        // decided as any app's swipe is (app_motion `decide`)
        let d = hold.lip.decision(now);
        let (shuts, v) = hold.lip.release(now);
        let closes = shuts && self.home.is_some_and(|h| h != i) && self.home_surface().is_some();
        let (moves, last_y) = hold.lip.moves();
        crate::log!(
            "agent screen let go at p {} at {} p/s (thousandths): {} ({}, rise {} px at {} {} px/s, {} moves, the last at row {} {} ms before the lift, ring={})",
            (hold.lip.p * 1000.0) as i32, (v * 1000.0) as i32, if closes { "closes" } else { "back" },
            d.why, d.rise as i32, d.vx as i32, d.vy as i32, moves, last_y, d.quiet_ms, if self.ring.live() { "live" } else { "off" },
        );
        if closes {
            // the closing from where it stands; Home's frame under it, if the surface does not
            // hold it yet (Display holds the closing whole until it comes)
            lip_call(LIP_CLOSE, v, hold.home_shown, true);
            if !hold.home_shown {
                self.lip_show(self.home);
            }
            self.hand_to_home();
        } else if hold.home_shown && hold.lip.p < LIP_HOME_BELOW {
            // back over Home, seen round the outline until it covers the screen again: the page
            // goes into the surface then (`lip_tick`), and is seen through the outline from then
            lip_call(LIP_BACK, v, false, true);
            let t = super::app_motion::Lip::back_after(hold.lip.p, v, LIP_HOME_BELOW).unwrap_or(0.0);
            self.shell.lip_back = Some((hold.owner, sys::now_ns() + (t * 1e9) as u64));
        } else {
            // the agent's latest page in the surface before the outline lets it be seen again
            self.lip_show(Some(i));
            lip_call(LIP_BACK, v, true, true);
        }
    }

    /// The agent's screen going back to 1 over Home: once its outline covers the screen, the
    /// agent's page goes into the surface (Display sees it through the outline from then).
    fn lip_tick(&mut self, now: u64) {
        let Some((owner, due)) = self.shell.lip_back else { return };
        let page = (0..MAX_APPS).find(|&n| self.apps[n].as_ref().is_some_and(|a| a.pid == owner));
        if page.is_none() || self.foreground != page || !self.focused || super::trusted_ui::covers() {
            self.shell.lip_back = None;
            return;
        }
        if now >= due {
            self.shell.lip_back = None;
            self.lip_show(page);
        }
    }

    /// The finger holding the agent's screen is forgotten (system UI covers the screen): the
    /// screen goes back to 1 and its page is in the surface again.
    pub(super) fn lip_cancel(&mut self) {
        let back = self.shell.lip_back.take();
        let Some(hold) = self.shell.lip.take() else {
            if let Some((owner, _)) = back {
                let page = (0..MAX_APPS).find(|&n| self.apps[n].as_ref().is_some_and(|a| a.pid == owner));
                self.lip_show(page);
            }
            return;
        };
        let page = (0..MAX_APPS).find(|&n| self.apps[n].as_ref().is_some_and(|a| a.pid == hold.owner));
        if hold.home_shown {
            self.lip_show(page);
        }
        lip_call(LIP_BACK, 0.0, true, true);
    }

    /// The screen went off (focus lost) while a finger held the agent's screen or it went back:
    /// Display, off, lets it go back to 1 itself, and the page is put in the surface again when
    /// the screen comes back (mod.rs: `refresh` of the app in front). Nothing held stays to
    /// keep the agent's frames from the screen, or to take the next finger for this one.
    pub(super) fn lip_forget(&mut self) {
        if self.shell.lip.take().is_some() && self.shell.held {
            // (still on the glass: the rest of its contact is no one's until it lifts, never a
            // move without its press on the agent)
            self.shell.held = false;
            self.shell.swallow = true;
        }
        self.shell.lip_back = None;
    }

    /// App `from`'s last frame, all of it, into the surface Display shows under the agent's
    /// outline (held from the bottom edge), and handed over. False: it has no frame.
    fn lip_show(&self, from: Option<usize>) -> bool {
        let Some(s) = from.and_then(|n| self.apps[n].as_ref()).and_then(|a| a.surface.as_ref()).filter(|s| s.has_frame) else { return false };
        // Display may still show the back surface for the rest of the panel's frame (at most a
        // few milliseconds): this frame decides what the outline is drawn over, so it waits
        let dst = loop {
            if let Some(fb) = super::scanout::target(0, 0, WIDTH as u32, HEIGHT as u32) {
                break fb;
            }
            sys::pause();
        };
        s.copy_span(s.shown as usize * BUFFER_BYTES, dst, STRIDE * HEIGHT);
        super::scanout::wrote(0, 0, WIDTH as u32, HEIGHT as u32);
        if let Some(app) = from.and_then(|n| self.apps[n].as_ref()) {
            super::scanout::mark_clean_current(app.pid, s.presents, s.shown);
        }
        super::scanout::show();
        true
    }

    /// Refresh the cached parsed `/tmp/.home-tiles` if its raw contents changed.
    fn sync_home_tiles(&mut self) {
        let cache = &mut self.shell.home_tiles;
        if self.fs.with(HOME_TILES, |d| cache.sync(Some(d))).is_none() {
            cache.sync(None);
        }
    }

    /// The tile an app goes home into: the one Home shows for it now (its list, written whenever
    /// something came in front of it: after a scroll, a resize in edit mode, for an app opened
    /// from search, the agent or another app); else the tile it was opened from; None: the
    /// middle of the glass.
    fn home_tile(&mut self, i: usize, owner: u32) -> Option<super::app_motion::Tile> {
        self.sync_home_tiles();
        let listed = self.shell.home_tiles.tiles.iter().find_map(|(path, t)| self.started_from(i, path).then_some(*t));
        let opened_from = self.shell.origin.filter(|&(pid, t)| pid == owner && t.on_glass()).map(|(_, t)| t);
        listed.or(opened_from)
    }

    /// Home's ground (0xAARRGGBB), the first line of its list of tiles ("ground 0x..."): the
    /// tile's place is filled with it while the app's window is away from it.
    pub(super) fn home_ground(&mut self) -> Option<u32> {
        self.sync_home_tiles();
        self.shell.home_tiles.ground
    }

    /// Active fill color when clearing before an app's first frame, falling back to `LAUNCH_GROUND`.
    pub(super) fn launch_ground(&mut self) -> u32 {
        self.active_ground().unwrap_or(LAUNCH_GROUND)
    }

    /// The corner of Home's tiles (device px), from its list of tiles ("corner N").
    fn home_corner(&mut self) -> Option<i32> {
        self.sync_home_tiles();
        self.shell.home_tiles.corner
    }

    /// Home's surface, once it has drawn.
    fn home_surface(&self) -> Option<&Surface> {
        self.home.and_then(|i| self.apps[i].as_ref()).and_then(|a| a.surface.as_ref()).filter(|s| s.has_frame)
    }

    /// Send the app in front home on the closing movement, as a swipe's release does (its spring
    /// into its tile, the landing felt, the tile giving way): the band held for a second and
    /// `home` are os/shell.js close() as well. An opening still under way turns back from where
    /// it is, at its speed. False when there is nothing to move (Home in front, no Home, the
    /// agent's screen, which Display takes away): the caller goes home at once.
    #[inline(never)]
    pub(super) fn close_to_home(&mut self) -> bool {
        use super::app_motion::{Motion, Tile};
        let Some(i) = self.foreground else { return false };
        if self.home == Some(i) || !self.focused || super::trusted_ui::covers() || self.home_surface().is_none() {
            return false;
        }
        if self.started_from(i, "/apps/agent") {
            return false;
        }
        let Some(owner) = self.apps[i].as_ref().map(|a| a.pid) else { return false };
        let now = sys::now_ns();
        // (a finger holding the window: the rest of its contact is no one's, not Home's)
        if self.shell.held && self.shell.motion.is_some_and(|m| m.owner == owner && m.has_contact()) {
            self.shell.held = false;
            self.shell.swallow = true;
        }
        match self.shell.motion.as_mut().filter(|m| m.owner == owner) {
            Some(m) => m.retarget(0.0, true, now),
            None => {
                let tile = self.home_tile(i, owner);
                let (ground, corner) = (self.home_ground(), self.home_corner());
                self.shell.motion = Some(Motion::closing(owner, tile.unwrap_or(Tile::fallback()), now));
                if let Some(m) = self.shell.motion.as_mut() {
                    m.at_home = tile.is_some();
                    m.ground = ground;
                    m.corner = corner;
                }
            }
        }
        self.shell.meter = MotionMeter::default();
        self.shell.motion_dirty = None;
        self.hand_to_home();
        true
    }

    pub(super) fn clear_motion_retry(&mut self) {
        if let Some(m) = self.shell.motion.as_mut() {
            m.clear_retry();
        }
    }

    pub(super) fn motion_deadline(&self, now: u64) -> Option<u64> {
        let motion = self.shell.motion.as_ref().and_then(|motion| motion.draw_deadline(now));
        // (the agent's page into the surface as its screen goes back over Home)
        let lip = self.shell.lip_back.map(|(_, due)| due);
        match (motion, lip) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// Render Home under the foreground surface through the existing double-buffered display path.
    /// An opening or closing is under way.
    pub fn shell_moving(&self) -> bool {
        self.shell.motion.is_some()
    }

    /// The app in front is shown as it is: no opening or closing moves it.
    pub fn app_shown(&self) -> bool {
        self.shell.motion.is_none_or(|m| m.shows_app()) && self.shell.lip.is_none() && self.shell.lip_back.is_none()
    }

    /// Whether a deferred cold `open` is ready to launch (frame 0 has been drawn and shown).
    pub(super) fn pending_open_ready(&self) -> bool {
        self.shell.pending_open.is_some()
            && (self.shell.meter.frames >= 1 || self.shell.motion.is_none())
            && super::scanout::drawn_pending().is_none()
    }

    /// Complete a deferred cold `open` once frame 0 of `Motion::opening()` has been presented.
    pub(super) fn pending_open_tick(&mut self) {
        if !self.pending_open_ready() {
            return;
        }
        let Some(p) = self.shell.pending_open.take() else { return };
        if let Some(n) = (0..MAX_APPS).find(|&n| self.started_from(n, &p.path)) {
            if let Some(pid) = self.apps[n].as_ref().map(|a| a.pid) {
                if let Some(m) = self.shell.motion.as_mut().filter(|m| m.owner == p.pid) {
                    m.owner = pid;
                }
            }
            if self.foreground != Some(n) {
                self.front(Some(n), true);
                self.shield_fronted(p.caller, n);
                self.lifecycle(n, LIFECYCLE_FOCUS_GAINED);
            }
            return;
        }
        match self.launch_with_pid(&p.path, &[], Some(p.caller), Some(p.pid)) {
            Ok(n) => {
                self.front(Some(n), true);
                self.shield_fronted(p.caller, n);
                if self.shell.motion.is_none_or(|m| m.owner != p.pid) {
                    let bg = self.launch_ground();
                    fill(0, 0, WIDTH, HEIGHT, bg);
                }
            }
            Err(e) => {
                crate::log!("deferred open {} failed: {}", p.path, e);
                if self.shell.motion.is_some_and(|m| m.owner == p.pid) {
                    self.shell.motion = None;
                    self.shell.closing = None;
                    self.shell.motion_dirty = None;
                    if let Some(h) = self.home {
                        self.refresh(h);
                    }
                }
            }
        }
    }

    // Never inlined: its movements (a KiB each, the finger's samples) stay out of the event
    // loop's own frame (see render_motion).
    #[inline(never)]
    pub fn motion_tick(&mut self, now: u64) {
        use super::app_motion::{W, H};
        self.lip_tick(now);
        let Some(mut motion) = self.shell.motion else {
            self.shell.closing = None;
            self.shell.motion_dirty = None;
            // (no window: the next small one draws from the half frame once it is its own)
            if let Some(h) = self.shell.half.as_mut() {
                h.state.rest();
            }
            return;
        };
        // The app the movement is about: in front while it opens or is dragged, behind Home
        // once its closing is decided (hand_to_home).
        let pending_owner = self.shell.pending_open.as_ref().is_some_and(|p| p.pid == motion.owner);
        let alive = pending_owner || self.apps.iter().flatten().any(|a| a.pid == motion.owner);
        let front_pid = self.foreground.and_then(|i| self.apps[i].as_ref()).map(|a| a.pid);
        let home_pid = self.home.and_then(|i| self.apps[i].as_ref()).map(|a| a.pid);
        let in_place = pending_owner || front_pid == Some(motion.owner) || (motion.goal == 0.0 && front_pid.is_some() && front_pid == home_pid);
        if !self.focused || super::trusted_ui::covers() || !alive || !in_place {
            // (a finger the edge strip held: the rest of its contact is no one's until it lifts)
            if motion.has_contact() && self.shell.held {
                self.shell.held = false;
                self.shell.swallow = true;
            }
            self.shell.motion = None;
            self.shell.closing = None;
            self.shell.motion_dirty = None;
            return;
        }
        // A finger resting undecided in the edge strip has become a press: the app's, from where
        // it came down (app_motion PENDING_MAX; a moment, above the strip).
        if let Some(((ox, oy), (x, y))) = motion.press_due(now) {
            let shows = motion.shows_app();
            self.shell.motion = (!shows).then_some(motion);
            if shows {
                self.shell.motion_dirty = None;
            }
            if let Some(i) = self.foreground.filter(|_| self.shell.held) {
                let t = now / 1000;
                self.event(i, InputEvent { timestamp_us: t, kind: EVENT_TOUCH_DOWN, code: 0, x: ox, y: oy, value: 0 });
                if (x, y) != (ox, oy) {
                    self.event(i, InputEvent { timestamp_us: t, kind: EVENT_TOUCH_MOVE, code: 0, x, y, value: 0 });
                }
                self.shell.last_xy = (x, y);
            }
            if shows {
                return;
            }
        }
        if motion.draw_deadline(now).is_none_or(|due| now < due) { return; }
        let owner = self.apps.iter().flatten().find(|a| a.pid == motion.owner);
        let period = (u64::from(self.beam.period_us()) * 1000).max(1_000_000);
        // Lock motion frames to the panel's VSync on both double-buffered scanout and
        // `fogona_beam` (where `Beam::vsync_at` returns `INTF_1` `Pos::frame_start()`).
        // On `fogona_beam`, active scanout is rows 0..1600 (~9.2 ms) followed by VBlank (~7.5 ms):
        // waking 3/4 of a period ahead (~4.2 ms after VSync) draws into the back buffer during
        // active scanout so `clean_back()` finishes BEFORE VBlank starts and `show_drawn()`
        // commits cleanly at `leave_row` instead of missing VBlank and stalling 33 ms.
        let vsync = if super::scanout::double_buffered() || cfg!(fogona_beam) { self.beam.vsync_at(now) } else { None };
        let budget = if cfg!(fogona_beam) { period * 3 / 4 } else if super::scanout::double_buffered() { period.saturating_sub(400_000) } else { period / 2 };
        let least = if super::scanout::double_buffered() { period / 4 } else { period / 8 };
        let at = motion.frame_at(now, period, least, vsync);
        let drawn = |pid: u32| self.apps.iter().flatten().find(|a| a.pid == pid).and_then(|a| a.surface.as_ref()).filter(|s| s.has_frame);
        let app = owner.and_then(|a| a.surface.as_ref()).filter(|s| s.has_frame);
        let home_surface = self.home.and_then(|i| self.apps[i].as_ref()).and_then(|a| a.surface.as_ref()).filter(|s| s.has_frame);
        // round it: Home, or the app that opened it while that one is still there to draw
        let (home_id, home) = match motion.under.and_then(|pid| drawn(pid).map(|s| (pid, s))) {
            Some(pair) => (pair.0, Some(pair.1)),
            None => (home_pid.unwrap_or(0), home_surface),
        };
        // (counted from when the movement shows: a finger resting in the edge strip, a tap there
        // that goes to the app, is not a movement; it once read as a close begun 35 s early)
        if self.shell.meter.began == 0 && !motion.shows_app() {
            self.shell.meter = MotionMeter { began: now, ..Default::default() };
        }
        // A cold app may take longer than the whole spring to publish its first frame. The
        // movement starts at the tap all the same (os/shell.js open()) and runs as designed: the
        // tile's face grows alone, and the app shows through once it has drawn.
        motion.surface(app.is_some());
        if motion.goal == 1.0 {
            self.shell.meter.app_drawn(app.is_some(), now);
        }
        let done = motion.advance(at) && !pending_owner;
        // An app still closing under this one goes on into its tile, read at the same refresh
        // (in place: read twice at one refresh, as after a retry, it does not move).
        let closing_app = self.shell.closing.as_ref().and_then(|c| drawn(c.owner));
        if closing_app.is_none() {
            self.shell.closing = None;
        }
        let closing_done = self.shell.closing.as_mut().is_some_and(|c| c.advance(at));
        let under = self.shell.closing.as_ref().filter(|_| !closing_done).zip(closing_app);
        // When `done == true`, the landing path below calls `refresh()` / `show_home()` in this
        // same tick, which copies the final full-screen frame; skip `render_motion` here so we
        // never overwrite 4.6 MB twice on the landing frame.
        if !done {
            if let (Some(home), true) = (home, motion.dirty || under.is_some()) {
                // (on the Moto G Play the app's top rows are its own, under the band drawn over them)
                let band = if cfg!(band_over_app) { 0 } else { super::sysui::BAND_H };
                // the tile's own corner, as Home draws its tiles (its list's "corner"); 8 logical
                // from a Home that does not say (os/shell.js uses 8 / s0 whatever the look says)
                let corner = motion.corner.unwrap_or(16);
                let look = motion.look(corner);
                let curr_rect = super::motion_draw::Rect { x: look.rect.x, y: look.rect.y, w: look.rect.w, h: look.rect.h };
                let look_hole = look.hole.zip(motion.ground).map(|(t, g)| (super::motion_draw::Rect { x: t.x, y: t.y, w: t.w, h: t.h }, g));
                let can_dirty = under.is_none();
                let dirty_clip = if can_dirty && !self.shell.dirty {
                    self.shell.motion_dirty
                        .filter(|d| {
                            d.home_pid == home_id
                                && d.home_presents == home.presents
                                && d.band == band
                                && d.keep == look.keep
                                && d.zoom == look.zoom
                                && d.hole == look_hole
                        })
                        .map(|prev| {
                            let x0 = prev.rect.x.min(curr_rect.x).clamp(0, W);
                            let y0 = prev.rect.y.min(curr_rect.y).max(band as i32).clamp(0, H);
                            let x1 = (prev.rect.x + prev.rect.w).max(curr_rect.x + curr_rect.w).clamp(x0, W);
                            let y1 = (prev.rect.y + prev.rect.h).max(curr_rect.y + curr_rect.h).clamp(y0, H);
                            super::motion_draw::Rect { x: x0, y: y0, w: x1 - x0, h: y1 - y0 }
                        })
                        .filter(|c| c.w > 0 && c.h > 0)
                } else {
                    None
                };
                let outcome = try_gpu_motion(
                    &motion,
                    app,
                    home_id,
                    home,
                    home_pid.unwrap_or(0),
                    under,
                    home_surface,
                    band,
                    corner,
                    dirty_clip,
                );
                let (mx0, my0, mx1, my1, frame_ns) = match outcome {
                    GpuMotionOutcome::Busy => {
                        if self.shell.meter.busy_from == 0 {
                            self.shell.meter.busy_from = now;
                        }
                        self.shell.motion.as_mut().unwrap().retry_at(now);
                        return;
                    }
                    GpuMotionOutcome::Done { tx0, ty0, tx1, ty1, dt_ns } => {
                        if let Some(h) = self.shell.half.as_mut() {
                            h.state.rest();
                        }
                        (tx0, ty0, tx1, ty1, dt_ns)
                    }
                    GpuMotionOutcome::FallbackPreTarget => {
                        let (tx0, ty0, tx1, ty1) = match dirty_clip {
                            Some(c) => (c.x as u32, c.y as u32, (c.x + c.w) as u32, (c.y + c.h) as u32),
                            None => (0, band, W as u32, H as u32),
                        };
                        let Some(dst) = super::scanout::target(tx0, ty0, tx1, ty1) else {
                            // Leave the last visible position and spring time intact while Display owns the buffer.
                            if self.shell.meter.busy_from == 0 {
                                self.shell.meter.busy_from = now;
                            }
                            self.shell.motion.as_mut().unwrap().retry_at(now);
                            return;
                        };
                        let t0 = sys::now_ns();
                        render_motion_cpu(
                            dst,
                            &mut self.shell.half,
                            &motion,
                            app,
                            home,
                            under,
                            home_surface,
                            look.small_soon,
                            band,
                            corner,
                            dirty_clip,
                        );
                        (tx0, ty0, tx1, ty1, sys::now_ns().saturating_sub(t0))
                    }
                    GpuMotionOutcome::FallbackPostTarget { dst, tx0, ty0, tx1, ty1, widened } => {
                        let t0 = sys::now_ns();
                        let cpu_clip = if widened { None } else { dirty_clip };
                        render_motion_cpu(
                            dst,
                            &mut self.shell.half,
                            &motion,
                            app,
                            home,
                            under,
                            home_surface,
                            look.small_soon,
                            band,
                            corner,
                            cpu_clip,
                        );
                        (tx0, ty0, tx1, ty1, sys::now_ns().saturating_sub(t0))
                    }
                };
                // Keep dirty strips >= 64 rows full-width so Display uses GPU A2D blit + `clean_back()`
                // on `fogona_beam`; `Flip::begin` already carried any stale side strips into `back`.
                if my1 >= my0 + 64 {
                    super::scanout::mark_dirty(0, my0, W as u32, my1);
                } else {
                    super::scanout::mark_dirty(mx0, my0, mx1, my1);
                }
                self.shell.motion_dirty = can_dirty.then_some(MotionDirty {
                    rect: curr_rect,
                    home_pid: home_id,
                    home_presents: home.presents,
                    band,
                    keep: look.keep,
                    zoom: look.zoom,
                    hole: look_hole,
                });
                self.shell.meter.frame(now, frame_ns);
            }
        }
        let done_ns = sys::now_ns();
        let painted_at = if super::scanout::double_buffered() && done_ns + 400_000 > at {
            at + (done_ns + 400_000 - at).div_ceil(period) * period
        } else {
            at
        };
        motion.dirty = false;
        motion.painted(painted_at, period, budget);
        if let Some(c) = self.shell.closing.as_mut() {
            c.dirty = false;
            c.painted(painted_at, period, budget);
        }
        // (after the frame: Home hears of the landing as this frame goes up)
        self.tell_landing(&motion, at);
        if closing_done {
            let landing = self.shell.closing.as_ref().filter(|c| c.landed()).map(|c| (c.at_home, c.tile, c.landed_code(), c.owner));
            self.shell.closing = None;
            if let Some((at_home, tile, code, owner)) = landing {
                self.landed_in_tile(at_home, tile, code, owner, now);
            }
        }
        if done {
            self.shell.motion = None;
            // (an app closing under it is covered now)
            self.shell.closing = None;
            self.shell.motion_dirty = None;
            super::scanout::clear_drawn();
            if motion.landed() {
                self.shell.meter.nudge = if motion.at_home { motion.nudge() } else { 0.0 };
                self.landed_in_tile(motion.at_home, motion.tile, motion.landed_code(), motion.owner, now);
            }
            self.shell.meter.report(if motion.goal == 0.0 { "close" } else if motion.went_back() { "back" } else { "open" });
            self.shell.meter = MotionMeter::default();
            if motion.goal == 0.0 {
                // Home is in front already when the close was decided by a release: show
                // its own frame over the last drawing of the movement
                match (self.foreground, self.home) {
                    (Some(f), Some(h)) if f == h => self.refresh(h),
                    _ => self.show_home(),
                }
            } else if let Some(i) = self.foreground { self.refresh(i); }
        } else { self.shell.motion = Some(motion); }
    }

    /// The app is in its tile on this frame: Home's tile gives way under it (no motor buzz on
    /// dismiss back to Home).
    fn landed_in_tile(&mut self, at_home: bool, tile: super::app_motion::Tile, code: u16, owner: u32, now: u64) {
        // (told at the release already: its tile gives way on this frame)
        if self.shell.told.take_if(|&mut p| p == owner).is_some() {
            return;
        }
        if let (true, Some(h)) = (at_home, self.home.filter(|&h| self.apps[h].is_some())) {
            let (x, y) = tile.centre();
            self.event(h, InputEvent { timestamp_us: now / 1000, kind: EVENT_LIFECYCLE, code: code.max(1), x, y, value: LIFECYCLE_LANDED });
        }
    }

    /// Home is told of a landing the moment the window is let go toward its tile, with the
    /// time it will arrive (the event's stamp, ahead) and how hard: Home has its tile ready
    /// and gives way from that very frame, at the speed the window comes in with, instead of
    /// a frame or two after the landing (the owner, 4 December). Caught again, or sent back,
    /// the landing is taken back (code 0).
    fn tell_landing(&mut self, m: &super::app_motion::Motion, at: u64) {
        let Some(h) = self.home.filter(|&h| self.apps[h].is_some()) else { return };
        if self.shell.told == Some(m.owner) {
            if m.goal != 0.0 || m.has_contact() {
                self.shell.told = None;
                let (x, y) = m.tile.centre();
                self.event(h, InputEvent { timestamp_us: at / 1000, kind: EVENT_LIFECYCLE, code: 0, x, y, value: LIFECYCLE_LANDED });
            }
            return;
        }
        if !m.at_home || self.foreground != Some(h) {
            return;
        }
        let Some((ahead, rate)) = m.landing_ahead() else { return };
        let (x, y) = m.tile.centre();
        let when = at + (ahead * 1e9) as u64;
        self.shell.told = Some(m.owner);
        let code = m.landing_code_for(rate);
        self.event(h, InputEvent { timestamp_us: when / 1000, kind: EVENT_LIFECYCLE, code, x, y, value: LIFECYCLE_LANDED });
    }

    /// Bring `n` to the front for `i` (`open`) with a movement. An app still closing into Home
    /// that is opened again turns back from where it is, at the speed it has (os/shell.js would
    /// start it again from its tile; the owner's rule: a movement caught in flight keeps its
    /// speed). Any other grows from `tile` (else the middle) while the one still closing goes on
    /// into its tile under it. False: no movement (the caller shows the app at once). (Never
    /// inlined, and the movements changed where they are: the `open` command's frame is the one
    /// that once ran off the stack.)
    #[inline(never)]
    fn bring_moving(&mut self, i: usize, n: usize, tile: Option<super::app_motion::Tile>) -> bool {
        let opener = self.foreground;
        let pid = self.apps[n].as_ref().map(|a| a.pid);
        let closing = self.shell.motion.is_some_and(|m| m.goal == 0.0 && !m.has_contact());
        let again = closing && self.shell.motion.is_some_and(|m| Some(m.owner) == pid);
        self.front(Some(n), true);
        self.shield_fronted(i, n); // Violet Shield: who put it in front
        if again {
            self.shell.closing = None;
            if let Some(m) = self.shell.motion.as_mut() {
                m.retarget(1.0, false, sys::now_ns());
            }
            self.shell.meter = MotionMeter::default();
            return true;
        }
        self.shell.closing = if closing { self.shell.motion.take() } else { None };
        self.shell.motion = None;
        if !self.animate_open(n, tile, opener) {
            self.shell.closing = None;
            return false;
        }
        true
    }

    /// Grow `i` from `tile`, Home's own for it; or, without one (from search, the agent, another
    /// app, a request), from the middle of the glass as os/shell.js rectOf() does, over the app
    /// that opened it (`opener`) if that was not Home. Every open moves on the same spring.
    fn animate_open(&mut self, i: usize, tile: Option<super::app_motion::Tile>, opener: Option<usize>) -> bool {
        use super::app_motion::{Motion, Tile};
        // (Home is drawn round the movement: without it there is nothing to draw it over; the
        // agent's own screen comes in on Display's liquid, its one movement, unless Home gave it a
        // tile to grow out of: search's Ask Violet key (9 Dec, night, the owner: "when I tap on it,
        // it just opens instantly"))
        if self.home_surface().is_none() || (self.started_from(i, "/apps/agent") && tile.is_none()) {
            return false;
        }
        let Some(pid) = self.apps[i].as_ref().map(|a| a.pid) else { return false };
        let under = opener
            .filter(|&o| o != i && Some(o) != self.home)
            .and_then(|o| self.apps[o].as_ref())
            .filter(|a| a.surface.as_ref().is_some_and(|s| s.has_frame))
            .map(|a| a.pid);
        match tile {
            Some(tile) => self.shell.origin = Some((pid, tile)),
            None if self.shell.origin.is_some_and(|(p, _)| p == pid) => self.shell.origin = None,
            None => {}
        }
        let (ground, corner) = (self.home_ground(), self.home_corner());
        self.shell.motion = Some(Motion::opening(pid, tile.unwrap_or(Tile::fallback()), sys::now_ns()));
        if let Some(m) = self.shell.motion.as_mut() {
            // (Home's own tile: caught while it opens and swiped home, it lands back in it)
            m.at_home = tile.is_some();
            m.under = if tile.is_some() { None } else { under };
            m.ground = ground;
            m.corner = corner;
        }
        self.shell.meter = MotionMeter::default();
        self.shell.motion_dirty = None;
        true
    }


    /// Release any held multi-touch slots when leaving the foreground or covered by system UI.
    fn release_mt_slots(&mut self, now: u64) {
        let mt_app = self.foreground.filter(|&i| self.apps[i].as_ref().is_some_and(|a| a.multitouch));
        for id in 0..16usize {
            if let Some((x, y)) = self.shell.mt_slots[id].take() {
                if let Some(i) = mt_app {
                    self.event(i, InputEvent {
                        timestamp_us: now / 1000,
                        kind: EVENT_TOUCH_SLOT_UP,
                        code: id as u16,
                        x,
                        y,
                        value: 0,
                    });
                }
            }
        }
    }

    /// Apply one poll/ring batch of primary reports plus optional multi-touch slot snapshots.
    pub fn apply_touch_batch(&mut self, reports: &[(i32, i32, bool, Option<u8>)], slots: Option<&[super::touch::MultiSlot]>, now: u64) {
        for &(x, y, down, slot_id) in reports {
            self.touch_with_slot(x, y, down, slot_id, slots.is_none(), now);
        }
        if let Some(mt) = slots {
            self.touch_slots(mt, now);
        }
    }

    /// Deliver multi-touch slot changes (`EVENT_TOUCH_SLOT_*`) to an opted-in foreground app.
    pub fn touch_slots(&mut self, slots: &[super::touch::MultiSlot], now: u64) {
        let active_count = slots.iter().filter(|s| s.down).count() as i32;
        if active_count > 0 {
            self.last_touch_ns = now;
        }
        if !self.shell.armed {
            return;
        }
        if !self.focused || super::trusted_ui::covers() {
            self.release_mt_slots(now);
            return;
        }
        let Some(i) = self.foreground else {
            self.shell.mt_slots = [None; 16];
            return;
        };
        // (with the band over the app, a press that reaches here from the band was handed over)
        if self.shell.in_band && !cfg!(band_over_app) {
            return;
        }
        if !self.apps[i].as_ref().is_some_and(|a| a.multitouch) {
            self.shell.mt_slots = [None; 16];
            return;
        }
        let t = now / 1000;
        let mut seen = [false; 16];
        for s in slots {
            let idx = s.id as usize;
            if idx >= 16 {
                continue;
            }
            seen[idx] = true;
            let value = active_count | ((s.p as i32) << 8);
            if s.down {
                match self.shell.mt_slots[idx] {
                    None => {
                        self.shell.mt_slots[idx] = Some((s.x, s.y));
                        self.event(i, InputEvent { timestamp_us: t, kind: EVENT_TOUCH_SLOT_DOWN, code: s.id as u16, x: s.x, y: s.y, value });
                    }
                    Some(prev) if prev != (s.x, s.y) => {
                        self.shell.mt_slots[idx] = Some((s.x, s.y));
                        self.event(i, InputEvent { timestamp_us: t, kind: EVENT_TOUCH_SLOT_MOVE, code: s.id as u16, x: s.x, y: s.y, value });
                    }
                    Some(_) => {}
                }
            } else if let Some((px, py)) = self.shell.mt_slots[idx].take() {
                let (ux, uy) = if s.x == 0 && s.y == 0 { (px, py) } else { (s.x, s.y) };
                self.event(i, InputEvent { timestamp_us: t, kind: EVENT_TOUCH_SLOT_UP, code: s.id as u16, x: ux, y: uy, value });
            }
        }
        for id in 0..16usize {
            if !seen[id] {
                if let Some((px, py)) = self.shell.mt_slots[id].take() {
                    self.event(i, InputEvent { timestamp_us: t, kind: EVENT_TOUCH_SLOT_UP, code: id as u16, x: px, y: py, value: active_count });
                }
            }
        }
    }

    /// A touch change from Runtime or the interrupt ring, in screen pixels.
    pub fn touch(&mut self, x: i32, y: i32, down: bool) {
        self.touch_with_slot(x, y, down, None, false, sys::now_ns());
    }

    /// A touch change, and when it was most likely made (`at`: a batch of reports read together
    /// is spread back at the controller's pace, app_motion `report_time`): the Home gesture
    /// reads the finger's speed from these times.
    pub fn touch_at(&mut self, x: i32, y: i32, down: bool, at: u64) {
        self.touch_with_slot(x, y, down, None, false, at);
    }

    /// The same with the primary contact's multi-touch slot (`slot_id`, where Display names it)
    /// and, with no slot snapshots this batch (`emit_mt`), its slot event for an app that asked
    /// for several fingers (violet::enable_multitouch).
    pub(super) fn touch_with_slot(&mut self, x: i32, y: i32, down: bool, slot_id: Option<u8>, emit_mt: bool, now: u64) {
        // Display keeps every touch of a prompt, the passcode pad, the lock
        // screen and the band (system/compositor/server.rs): this is one of
        // the app's or the app list's.
        // A finger on the glass (the idle samples between touches do not count).
        if down {
            self.last_touch_ns = now;
        }
        if !self.shell.armed {
            self.shell.armed = !down;
            self.shell.held = down;
            return;
        }
        // a contact the system ended while the finger was down: no one's until it lifts
        if super::app_motion::swallowed(&mut self.shell.swallow, down) {
            self.shell.held = false;
            return;
        }
        let Some(i) = self.foreground else {
            if down && !self.shell.held {
                self.shell_tap(x, y);
            }
            self.shell.held = down;
            return;
        };
        if self.home_contact(i, x, y, down, now) { return; }
        // Holding the top edge for a second returns to the app list.
        if down && !self.shell.held {
            self.shell.down_at = Some((x, y, now));
            self.shell.in_band = (y as u32) < super::sysui::BAND_H;
        }
        // Touch is sampled continuously; only changes reach the app: a press,
        // a finger that moved, a release. (Every idle sample used to arrive
        // as another TOUCH_UP, waking the app in front ~250 times a second.)
        let kind = match (down, self.shell.held) {
            (true, false) => EVENT_TOUCH_DOWN,
            (true, true) if (x, y) != self.shell.last_xy => EVENT_TOUCH_MOVE,
            (true, true) => return,
            (false, true) => EVENT_TOUCH_UP,
            (false, false) => return,
        };
        // A lift keeps real lift coordinates when provided; fall back to `last_xy` only for
        // controllers (QEMU/Goodix) that emit (0, 0) on release.
        let (x, y) = if kind == EVENT_TOUCH_UP && x == 0 && y == 0 { self.shell.last_xy } else { (x, y) };
        self.shell.last_xy = (x, y);
        // (with the band over the app, Display keeps a press held on the band and says so with
        // EV_HOME; one that reaches here was handed over as the app's, a pull from the top edge)
        if let (false, Some((_, sy, t)), false) = (down, self.shell.down_at, cfg!(band_over_app)) {
            if sy < 48 && now - t > 1_000_000_000 {
                self.shell.held = false;
                self.shell.down_at = None;
                // On the closing movement into its tile (os/shell.js: the band held, close()).
                if self.close_to_home() {
                    return;
                }
                // Through set_foreground, so the app's grace counts from now (lifecycle.rs).
                self.set_foreground(None);
                self.show_home();
                return;
            }
        }
        self.shell.held = down;
        // A press that began on the band is the system's (holding it goes Home). With the band
        // over the app Display has already decided: one that reaches here is the app's.
        if self.shell.in_band && !cfg!(band_over_app) {
            return;
        }
        self.event(i, InputEvent { timestamp_us: now / 1000, kind, code: 0, x, y, value: 0 });
        if emit_mt && self.apps[i].as_ref().is_some_and(|a| a.multitouch) {
            if let Some(sid) = slot_id.filter(|&id| (id as usize) < 16) {
                let mt_kind = match kind {
                    EVENT_TOUCH_DOWN => EVENT_TOUCH_SLOT_DOWN,
                    EVENT_TOUCH_MOVE => EVENT_TOUCH_SLOT_MOVE,
                    _ => EVENT_TOUCH_SLOT_UP,
                };
                self.shell.mt_slots[sid as usize] = if down { Some((x, y)) } else { None };
                self.event(i, InputEvent { timestamp_us: now / 1000, kind: mt_kind, code: sid as u16, x, y, value: i32::from(down) });
            }
        }
    }

    pub fn event(&mut self, i: usize, e: InputEvent) {
        if self.foreground == Some(i) && matches!(e.kind, EVENT_TOUCH_DOWN | EVENT_TOUCH_UP) {
            let now = sys::now_ns();
            self.frames.input_delivered(now);
            self.shm.note_touch_delivered(now);
        }
        if self.foreground == Some(i) && e.kind == EVENT_LIFECYCLE && e.value == LIFECYCLE_FOCUS_GAINED {
            self.frames.focus_at = Some(sys::now_ns());
        }
        if let Some(app) = self.apps[i].as_mut() {
            if app.events.len() < 256 {
                app.events.push_back(e);
            }
        }
    }
    /// Make `next` the app in front (None: the app list). The app that was in
    /// front hears FOCUS_LOST, so it stops drawing and recording.
    pub(super) fn cancel_location(&mut self) { self.location.cancel(); }

    pub fn set_foreground(&mut self, next: Option<usize>) {
        self.front(next, false);
    }

    /// set_foreground; `keep`: the movements under way go on (they are the caller's to end).
    fn front(&mut self, next: Option<usize>, keep: bool) {
        if self.foreground == next {
            return;
        }
        super::usb_serial::revoke();
        let now = sys::now_ns();
        if let Some(f) = self.foreground {
            if let Some(app) = self.apps[f].as_mut() {
                app.used_ns = now;
                self.lifecycle(f, LIFECYCLE_FOCUS_LOST);
            }
        }
        if let Some(app) = next.and_then(|n| self.apps[n].as_mut()) {
            app.used_ns = now;
            // opened: from now on it is running for Home
            app.warm = false;
        }
        // a finger the system holds in the edge strip (undecided, or holding a window) whose
        // movement ends here: the rest of its contact is no one's until it lifts (never a move
        // without its press on the next app)
        let edge_held = self.shell.held && self.shell.motion.is_some_and(|m| m.has_contact());
        if !keep {
            self.shell.motion = None;
            self.shell.closing = None;
        } else if edge_held {
            if let Some(m) = self.shell.motion.as_mut() {
                m.cancel(now);
            }
        }
        // a finger holding the agent's screen holds it no longer (Display closes it from where
        // it stood when it hears the agent is not in front); still on the glass, the rest of its
        // contact is no one's (never a press mid-screen on the next app) until it lifts
        if (self.shell.lip.take().is_some() || edge_held) && self.shell.held {
            self.shell.held = false;
            self.shell.swallow = true;
        }
        self.shell.lip_back = None;
        self.location.cancel();
        self.shell.mt_slots = [None; 16];
        self.foreground = next;
    }
    /// App memory in KiB: the pool left, and per running app its pages plus its
    /// screen surface, its page tables and lifecycle state (mod.rs). Every
    /// app's only for an app with the system capability (and "@sys memory"
    /// over USB); any other app sees its own.
    pub fn memory_report(&self, i: usize) -> String {
        self.lifecycle_report((!self.holds(i, Cap::System)).then_some(i))
    }
    fn holds_mic(&self, i: usize) -> bool {
        self.apps[i].as_ref().is_some_and(|a| {
            a.fds.iter().flatten().any(|f| matches!(f.borrow().kind, Kind::Mic { revoked: false, .. }))
        })
    }
    /// The app allowed to keep the microphone when it is not in front (the
    /// voice agent), while it holds it.
    pub fn background_listener(&self) -> Option<usize> {
        // The microphone from behind other apps takes the system capability too (policy.rs).
        (0..MAX_APPS).find(|&n| {
            self.apps[n].is_some()
                && super::mic_policy::allow_background_mic(self.holds(n, Cap::System), self.holds(n, Cap::Mic))
                && self.holds_mic(n)
        })
    }
    /// Keep Runtime's `MIC_KEEP_ASLEEP` aligned with whether an authorized
    /// background listener still holds `/dev/violet/mic`.
    pub fn sync_mic_keep_asleep(&self) {
        if !self.audio {
            return;
        }
        let bg = self.background_listener().is_some();
        let stop = self.power.asleep || super::trusted_ui::covers() || !self.focused;
        mic::sync_keep_asleep(bg, stop);
    }
    /// Revoke all open microphone descriptors for `owner`: stops hardware
    /// capture immediately when no authorized reader remains and wakes any
    /// thread blocked reading or polling them.
    pub fn revoke_mic(&mut self, owner: &str) {
        let mut revoked_any = false;
        for app in self.apps.iter().flatten() {
            if app.owner != owner {
                continue;
            }
            for f in app.fds.iter().flatten() {
                if let Ok(mut b) = f.try_borrow_mut() {
                    if let Kind::Mic { revoked, .. } = &mut b.kind {
                        if !*revoked {
                            *revoked = true;
                            mic::close();
                            revoked_any = true;
                        }
                    }
                }
            }
        }
        if revoked_any {
            self.sync_mic_keep_asleep();
            self.waits.full();
        }
    }
    pub(super) fn apps_changed(&mut self) {
        self.fs.mark_twin_dirty();
        self.sync_twin_dirty();
        self.shell.dirty = true;
        for i in 0..self.apps.len() {
            if self.apps[i].is_some() {
                self.lifecycle(i, LIFECYCLE_APPS_CHANGED);
            }
        }
    }

    pub fn lifecycle(&mut self, i: usize, value: i32) {
        let now_ns = sys::now_ns();
        let now = now_ns / 1000;
        if value == LIFECYCLE_FOCUS_LOST && self.foreground == Some(i) {
            self.release_mt_slots(now_ns);
        }
        if value == LIFECYCLE_FOCUS_LOST && self.audio {
            // An app that leaves the front stops recording, as with any app,
            // unless the agent is listening from the background (Home shows it).
            if self.background_listener().is_none() {
                request(EXECUTE, MICROPHONE, MIC_OFF);
            } else if Some(i) == self.background_listener() {
                crate::log!("the agent keeps listening in the background");
            }
        }
        if value == LIFECYCLE_FOCUS_GAINED && self.audio {
            // An app back in front that still holds the microphone hears again.
            if self.holds_mic(i) {
                mic::resume(self.background_listener().is_some());
            }
        }
        if value == LIFECYCLE_FOCUS_LOST && self.camera {
            // And its camera: an app may only watch while it is on screen.
            camera::want(false);
        }
        self.event(i, InputEvent { timestamp_us: now, kind: EVENT_LIFECYCLE, code: 0, x: 0, y: 0, value });
    }

    // (9 Dec, night, the owner: the agent opens with "a hard top edge") what stands on the screen before an
    // app's first frame: Studio's white ground, which every app is drawn on (was the old ivory, which stood
    // as a band over the top wherever the first frame did not reach)
    /// Show the buffer an app presented last, after it comes back to the front.
    pub fn refresh(&mut self, i: usize) {
        let shown = self.apps[i].as_ref().and_then(|a| a.surface.as_ref()).map(|s| s.shown);
        match shown {
            Some(b) => self.present(i, PresentRect { x: 0, y: 0, width: WIDTH as u32, height: HEIGHT as u32, buffer_index: b, flags: 0 }),
            None => {
                let bg = self.launch_ground();
                fill(0, 0, WIDTH, HEIGHT, bg);
            }
        }
    }

    pub fn present(&mut self, i: usize, mut r: PresentRect) {
        if let Some(full) = self.on_hotswap_present(i, r.buffer_index) {
            r = full;
        }
        let on_screen = self.focused && self.foreground == Some(i) && self.app_shown();
        let Some(s) = self.apps[i].as_mut().and_then(|a| a.surface.as_mut()) else { return };
        if r.buffer_index > 1 {
            return;
        }
        s.shown = r.buffer_index;
        s.has_frame = true;
        s.presents = s.presents.wrapping_add(1);
        if !on_screen {
            s.pending = None;
            s.copy = None;
            self.on_hotswap_flushed(i);
            self.on_overlay_flushed(i);
            return;
        }
        let x0 = r.x.min(WIDTH as u32);
        let x1 = r.x.saturating_add(r.width).min(WIDTH as u32);
        let y0 = r.y.min(HEIGHT as u32);
        let y1 = r.y.saturating_add(r.height).min(HEIGHT as u32);
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let union = |p: [u32; 4]| [p[0].min(x0), p[1].min(y0), p[2].max(x1), p[3].max(y1)];
        s.pending = Some(match s.pending {
            Some((p, since, took)) => (union(p), since, took),
            None => ([x0, y0, x1, y1], sys::now_ns(), 0),
        });
        s.copy = Some(s.copy.map_or([x0, y0, x1, y1], union));
        self.shell.motion_dirty = None;
        if self.flush_present(i) {
            self.on_hotswap_flushed(i);
            self.on_overlay_flushed(i);
        }
    }

    /// Copy app i's presented rows into the back surface once Display has
    /// given it back, then hand the frame to Display if the panel is clear
    /// of its rows (or has waited long enough). With Display copying the
    /// surface into scanout, Display's copy is the only one the panel can
    /// see, so the beam is checked just before it, and Display cleans each
    /// band of rows to memory as it copies (the model above). With the
    /// hardware layer Display changes surfaces between the panel's frames and
    /// the beam does not matter. True when nothing is left pending.
    pub fn flush_present(&mut self, i: usize) -> bool {
        let on_screen = self.focused && self.foreground == Some(i) && self.app_shown();
        let Some(app_entry) = self.apps[i].as_mut() else { return true };
        let pid = app_entry.pid;
        let Some(s) = app_entry.surface.as_mut() else { return true };
        if s.pending.is_none() {
            return true;
        }
        if !on_screen {
            s.pending = None;
            s.copy = None;
            return true;
        }
        // Into the back surface, row by row, page by page of the app's
        // buffer. Rows staged from a buffer the app has since left were
        // presented too: they are shown with the rest.
        if let Some([x0, y0, x1, y1]) = s.copy {
            let t = sys::now_ns();
            let Some(fb) = super::scanout::target(x0, y0, x1, y1) else { return false };
            let base = s.shown as usize * BUFFER_BYTES;
            for y in y0 as usize..y1 as usize {
                let mut off = base + y * STRIDE + x0 as usize * 4;
                let end = base + y * STRIDE + x1 as usize * 4;
                let mut dst = fb + y * STRIDE + x0 as usize * 4;
                while off < end {
                    let n = (PAGE - off % PAGE).min(end - off);
                    sys::copy_words(dst as *mut u8, s.byte(off), n);
                    off += n;
                    dst += n;
                }
            }
            super::scanout::wrote(x0, y0, x1, y1);
            if x0 == 0 && y0 == 0 && x1 == WIDTH as u32 && y1 == HEIGHT as u32 {
                super::scanout::mark_clean_current(pid, s.presents, s.shown);
            }
            s.copy = None;
            if let Some(p) = s.pending.as_mut() {
                p.2 += sys::now_ns() - t;
            }
        }
        let Some(([x0, y0, x1, y1], since, copied)) = s.pending else { return true };
        // Every row the frame changed, those carried over from the other
        // surface included; never the band's, and none while system UI is
        // up. Handed over all the same: Display keeps it, the latest frame.
        let [_, wy0, _, wy1] = super::scanout::drawn().unwrap_or([x0, y0, x1, y1]);
        let rows = super::sysui::app_rows(wy0, wy1, super::trusted_ui::covers());
        let start = sys::now_ns();
        if let Some((ry0, ry1)) = rows {
            if !super::scanout::layered() && !super::scanout::double_buffered() && !self.beam.clear_of(ry0, ry1) && start - since < super::scanout::MAX_WAIT_NS {
                return false;
            }
        }
        s.pending = None;
        let shown = super::scanout::show();
        if rows.is_none() {
            return true;
        }
        let end = sys::now_ns();
        if let Some(us) = shown {
            self.frames.compose.add(us as u64 * 1000);
        }
        self.frames.waited.add(start - since);
        // The present's cost: the copies to the surface and Display's composition.
        self.frames.presented(start.saturating_sub(copied), end, ((x1 - x0) * (y1 - y0)) as u64);
        true
    }

    /// Presents waiting for the panel to move on.
    pub fn flush_presents(&mut self) {
        for i in 0..MAX_APPS {
            if self.present_pending(i) && self.flush_present(i) {
                self.on_hotswap_flushed(i);
                self.on_overlay_flushed(i);
            }
        }
    }

    pub fn present_pending(&self, i: usize) -> bool {
        self.apps[i].as_ref().and_then(|a| a.surface.as_ref()).map_or(false, |s| s.pending.is_some())
    }

    /// The app's screen surface, created on first open.
    pub fn surface(&mut self, i: usize) -> Result<(), i32> {
        if self.apps[i].as_ref().unwrap().surface.is_some() {
            return Ok(());
        }
        // Pool pages the process manager shows this process at their pool
        // addresses, and the app may map: the only app pages this process sees.
        let n = 2 * BUFFER_BYTES / PAGE;
        while self.pool.available() < n && self.foreground == Some(i) && self.reclaim(None) {}
        let pages = super::memory::surface(i, n).map_err(|_| super::syscall::ENOMEM)?;
        let pid = self.apps[i].as_ref().unwrap().pid;
        super::gpu::invalidate_pid(pid);
        self.apps[i].as_mut().unwrap().surface = Some(Surface { pages, shown: 0, has_frame: false, presents: 0, pending: None, copy: None });
        Ok(())
    }

    /// Map the surface into the app (mmap of /dev/violet/screen).
    pub fn map_surface(&mut self, i: usize, va: Va, len: Va, offset: u32) -> Result<(), i32> {
        self.surface(i)?;
        let app = self.apps[i].as_mut().unwrap();
        let pages = app.surface.as_ref().unwrap().pages.clone();
        let first = offset as usize / PAGE;
        let count = usize::try_from(len).map_err(|_| super::syscall::EINVAL)?.div_ceil(PAGE);
        if first + count > pages.len() {
            return Err(super::syscall::EINVAL);
        }
        for n in 0..count {
            let at = va + (n * PAGE) as Va;
            app.space.map(&mut self.k, &self.pool, at, pages[first + n], false)?;
        }
        Ok(())
    }

    /// Whether a wait can finish now, and with what result.
    pub fn ready(&mut self, i: usize, wait: &Wait) -> Option<i32> {
        match wait {
            // (Wait::Page: the loop wakes it when its fill lands, mod.rs `page_ins`.)
            Wait::Futex { .. } | Wait::Sleep | Wait::Frozen | Wait::Signal | Wait::Page => None,
            Wait::Yield => Some(0),
            // Answered while its app was frozen (mod.rs `wake`); check_waiters skips frozen apps.
            Wait::Held { result } => Some(*result),
            // The prompt was answered or withdrawn: the call runs again, and policy has the answer.
            Wait::Consent { cap } => {
                let pid = self.apps[i].as_ref().map_or(0, |a| a.pid);
                (!super::trusted_ui::pending(pid, *cap)).then_some(super::trusted_ui::RESTART)
            }
            Wait::Present { result } => (!self.present_pending(i)).then_some(*result),
            Wait::Sync { id } => super::data::answer(*id, i),
            Wait::Vsync { after, ptr } => {
                if self.beam.frame <= *after {
                    return None;
                }
                let (ptr, info) = (*ptr, self.vsync_info());
                if ptr != 0 {
                    let app = self.apps[i].as_mut().unwrap();
                    app.space.write(&mut self.k, &mut self.pool, ptr, &info);
                }
                Some(0)
            }
            Wait::Audio { fd, buf, len } => {
                let r = self.write_audio(i, *fd, *buf, *len);
                (r != 0).then_some(r)
            }
            Wait::Connect { fd } => self.connect_result(i, *fd),
            Wait::Send { fd, buf, len } => {
                let r = self.write(i, *fd, *buf, *len, None);
                (r != super::syscall::EAGAIN).then_some(r)
            }
            Wait::Read { fd, buf, len } => {
                let r = self.read_now(i, *fd, *buf, *len);
                (r != super::syscall::EAGAIN).then_some(r)
            }
            Wait::RecvFrom { fd, buf, len, name, name_len } => {
                let r = self.recv_from(i, *fd, *buf, *len, *name, *name_len);
                (r != super::syscall::EAGAIN).then_some(r)
            }
            Wait::RecvMsg { fd, msg, flags } => match self.message_call(i, *fd, *msg, *flags | 0x40, false) {
                super::syscall::Outcome::Done(r) if r != super::syscall::EAGAIN => Some(r),
                _ => None,
            },
            Wait::Accept { fd, addr, len, flags } => {
                let r = self.accept_now(i, *fd, *addr, *len, *flags);
                (r != super::syscall::EAGAIN).then_some(r)
            }
            Wait::Poll { fds, ptr, time64: _ } => {
                let mut n = 0;
                let mut out = Vec::new();
                for &(fd, events) in fds {
                    let rev = self.poll_mask(i, fd) & (events as u32 | 0x18);
                    if rev != 0 {
                        n += 1;
                    }
                    out.push(rev as i16);
                }
                if n == 0 {
                    return None;
                }
                let app = self.apps[i].as_mut().unwrap();
                for (k, rev) in out.iter().enumerate() {
                    app.space.write(&mut self.k, &mut self.pool, ptr + 8 * k as Va + 6, &rev.to_le_bytes());
                }
                Some(n)
            }
            Wait::Epoll { epfd, events, max } => {
                let n = self.epoll_collect(i, *epfd, *events, *max);
                (n > 0).then_some(n)
            }
        }
    }

    /// VsyncInfo for SCREEN_IOC_WAIT_VSYNC / SCREEN_IOC_VSYNC_INFO: sequence,
    /// period in µs, and hardware VSync start in µs of CLOCK_MONOTONIC.
    pub fn vsync_info(&mut self) -> [u8; 16] {
        let now = super::sys::now_ns();
        self.beam.tick();
        let ts_us = self.beam.vsync_at(now).unwrap_or(self.beam.frame_ns) / 1000;
        let mut b = [0u8; 16];
        b[0..4].copy_from_slice(&(self.beam.frame as u32).to_le_bytes());
        b[4..8].copy_from_slice(&self.beam.period_us().to_le_bytes());
        b[8..16].copy_from_slice(&ts_us.to_le_bytes());
        b
    }

    pub(super) fn serial_in_front(&self, i: usize, pid: u32) -> bool {
        self.focused && self.foreground == Some(i) && !self.power.asleep
            && super::trusted_ui::usb_access()
            && self.apps[i].as_ref().is_some_and(|app| app.pid == pid)
            && !super::trusted_ui::locked() && !super::trusted_ui::covers()
    }

    /// poll(2) bits for a descriptor: POLLIN 1, POLLOUT 4, POLLHUP 0x10, POLLNVAL 0x20.
    pub fn poll_mask(&mut self, i: usize, fd: i32) -> u32 {
        let app = self.apps[i].as_ref().unwrap();
        let Some(Some(f)) = app.fds.get(fd as usize) else { return 0x20 };
        let f = f.borrow();
        match &f.kind {
            Kind::Events => {
                if app.events.is_empty() { 4 } else { 5 }
            }
            Kind::EventFd { count } => 4 | (*count > 0) as u32,
            Kind::Pipe { buffer, write: false, peer_open } => {
                let b = buffer.borrow();
                (!b.is_empty()) as u32 | if *peer_open.borrow() == 0 { 0x11 } else { 0 }
            }
            // Writable while a PIPE_BUF write fits (lifecycle.rs `pipe_room`); POLLERR with no reader.
            Kind::Pipe { buffer, write: true, .. } if Rc::strong_count(buffer) < 2 => 0xc,
            Kind::Pipe { buffer, write: true, .. } => {
                let room = super::lifecycle::pipe_room(buffer.borrow().len(), super::pipe_bytes(app), super::lifecycle::PIPE_BUF);
                if room > 0 { 4 } else { 0 }
            }
            Kind::Audio { at, .. } => if pcm_room(*at) > 0 { 4 } else { 0 },
            Kind::Camera { seen } => (camera::frames() != *seen && self.focused && self.foreground == Some(i) && !super::trusted_ui::covers()) as u32,
            Kind::Mic { seen, revoked } => {
                if super::mic_policy::mic_fd_revoked(*revoked, self.holds(i, Cap::Mic)) {
                    0x18
                } else {
                    (mic::written() != *seen) as u32
                }
            }
            Kind::Hci { client } => super::hci::readable(*client) as u32 | if super::hci::writable(*client) { 4 } else { 0 },
            Kind::Bluetooth { client } => super::btlink::readable(*client) as u32 | 4,
            Kind::UsbSerial(port) => {
                if self.serial_in_front(i, port.pid) && self.holds(i, Cap::UsbSerial) { port.poll() } else { 0x18 }
            }
            Kind::Vpn { owner, claim } => {
                if app.pid == *owner && self.vpn_service(i) { super::net::vpn_poll(*owner, *claim) } else { 0x18 }
            },
            Kind::Udp { replies, slot, .. } => 4 | (!replies.is_empty() || slot.is_some_and(|s| self.net.rx_ready(s) > 0)) as u32,
            // A listener or a loopback connection (sockets.rs): a listener is
            // readable when a connection waits here or in Radio.
            Kind::Tcp { lo: Some(lo), slot, .. } => {
                let accepting = match lo {
                    super::loopback::Lo::Listen(l) => l.accepting,
                    _ => None,
                };
                // While Radio is handing one over, readable once it has.
                let net = match accepting {
                    Some(s) => self.net.state(s).0 != super::net::CONNECTING,
                    None => slot.is_some_and(|s| self.net.waiting(s) > 0),
                };
                lo.poll(net)
            }
            Kind::Tcp { slot: None, .. } => 4,
            Kind::Tcp { slot: Some(slot), .. } => {
                let net = &self.net;
                match net.state(*slot).0 {
                    super::net::CONNECTING => 0,
                    super::net::OPEN => (net.rx_ready(*slot) > 0) as u32 | if net.tx_space(*slot) > 0 { 4 } else { 0 },
                    // EOF is readable even after the ring drains. The peer's FIN
                    // closes only the read half; the send ring still has normal backpressure.
                    super::net::PEER_CLOSED => 1 | 0x2000 | if net.send_closed(*slot) { 0x10 | 4 }
                        else if net.tx_space(*slot) != 0 { 4 } else { 0 },
                    _ => 1 | 4 | 8 | 0x10,
                }
            }
            Kind::Epoll { .. } => 0,
            Kind::Sys { pending } | Kind::Bio { pending } => 4 | (!pending.is_empty()) as u32,
            _ => 5,
        }
    }

    pub fn epoll_collect(&mut self, i: usize, epfd: i32, events: Va, max: u32) -> i32 {
        let interest = {
            let app = self.apps[i].as_ref().unwrap();
            let Some(Some(f)) = app.fds.get(epfd as usize) else { return super::syscall::EBADF };
            let f = f.borrow();
            match &f.kind {
                Kind::Epoll { interest, .. } => interest.clone(),
                _ => return super::syscall::EINVAL,
            }
        };
        const EPOLLET: u32 = 1 << 31;
        let mut n = 0u32;
        let mut edges: Vec<(i32, u32)> = Vec::new();
        for (fd, mask, data) in interest {
            if n >= max {
                break;
            }
            let ready = self.poll_mask(i, fd) & (mask | 0x18);
            let mut rev = ready;
            if mask & EPOLLET != 0 {
                // Edge-triggered writability: an idle socket stays writable, and
                // Go's poller would wake for it forever. EPOLLOUT is reported
                // once, and again after a write would block (epoll_rearm). Input
                // stays level-triggered: readers drain until EAGAIN.
                const EPOLLOUT: u32 = 4;
                let last = self.epoll_reported(i, epfd, fd);
                rev = ready & !(last & EPOLLOUT);
                edges.push((fd, ready & EPOLLOUT));
            }
            if rev == 0 {
                continue;
            }
            // struct epoll_event on ARM EABI: u32 events, 4 bytes padding, u64 data.
            let mut bytes = [0u8; 16];
            bytes[..4].copy_from_slice(&rev.to_le_bytes());
            bytes[8..].copy_from_slice(&data.to_le_bytes());
            let app = self.apps[i].as_mut().unwrap();
            app.space.write(&mut self.k, &mut self.pool, events + 16 * Va::from(n), &bytes);
            n += 1;
        }
        if !edges.is_empty() {
            if let Some(Some(f)) = self.apps[i].as_ref().unwrap().fds.get(epfd as usize) {
                if let Kind::Epoll { reported, .. } = &mut f.borrow_mut().kind {
                    for (fd, ready) in edges {
                        match reported.iter_mut().find(|r| r.0 == fd) {
                            Some(r) => r.1 = ready,
                            None => reported.push((fd, ready)),
                        }
                    }
                }
            }
        }
        n as i32
    }

    /// A write to fd would block: report its writability again when it returns.
    pub fn epoll_rearm(&mut self, i: usize, fd: i32) {
        for f in self.apps[i].as_ref().unwrap().fds.iter().flatten() {
            if let Ok(mut f) = f.try_borrow_mut() {
                if let Kind::Epoll { reported, .. } = &mut f.kind {
                    reported.retain(|r| r.0 != fd);
                }
            }
        }
    }

    fn epoll_reported(&self, i: usize, epfd: i32, fd: i32) -> u32 {
        let Some(Some(f)) = self.apps[i].as_ref().unwrap().fds.get(epfd as usize) else { return 0 };
        match &f.borrow().kind {
            Kind::Epoll { reported, .. } => reported.iter().find(|r| r.0 == fd).map_or(0, |r| r.1),
            _ => 0,
        }
    }

    /// Read without blocking; EAGAIN when nothing is available yet.
    pub fn read_now(&mut self, i: usize, fd: i32, buf: Va, len: u32) -> i32 {
        use super::syscall::*;
        let f = match self.apps[i].as_ref().unwrap().fds.get(fd as usize) {
            Some(Some(f)) => f.clone(),
            _ => return EBADF,
        };
        let mut f = f.borrow_mut();
        let offset = f.offset;
        // Violet Shield judged a write-only open as a write only: it cannot read.
        let write_only = !super::shield::fd_reads(f.flags);
        let data: Vec<u8> = match &mut f.kind {
            Kind::UsbSerial(port) => {
                if write_only || !self.serial_in_front(i, port.pid) || self.quarantined(i) || !self.holds(i, Cap::UsbSerial) {
                    return EACCES;
                }
                match port.read(len as usize) { Ok(bytes) => bytes, Err(e) => return e }
            }
            Kind::File { .. } if write_only => return EBADF,
            Kind::File { path } => {
                let who = self.who(i, path);
                let Some(c) = self.fs.read_at_as(&who, path, offset, len.min(RW_SLICE) as usize) else { return EIO };
                c
            }
            Kind::MemFd { shm, .. } => shm.read(offset, len.min(RW_SLICE) as usize),
            Kind::Dir { .. } => return EISDIR,
            Kind::Null | Kind::Log => Vec::new(),
            Kind::Random => {
                // The same generator as getrandom (entropy.rs); at most 64 KiB a read.
                self.poll_resume_info();
                let mut v = alloc::vec![0u8; (len as usize).min(65536)];
                if !self.entropy.fill(&mut v) {
                    return EIO;
                }
                v
            }
            Kind::Vpn { owner, claim } => {
                if write_only || !self.vpn_service(i) || self.apps[i].as_ref().map(|a| a.pid) != Some(*owner) {
                    return EACCES;
                }
                if self.quarantined(i) {
                    super::net::vpn_close(*owner, *claim);
                    return EACCES;
                }
                match super::net::vpn_read(*owner, *claim, len as usize) {
                    Ok(packet) => packet,
                    Err(e) => return e,
                }
            }
            Kind::Events => {
                let app = self.apps[i].as_mut().unwrap();
                let mut v = Vec::new();
                while v.len() + 24 <= len as usize {
                    let Some(e) = app.events.pop_front() else { break };
                    let raw: [u8; 24] = unsafe { core::mem::transmute(e) };
                    v.extend_from_slice(&raw);
                }
                if v.is_empty() {
                    return if len < 24 { EINVAL } else { EAGAIN };
                }
                v
            }
            Kind::Sys { pending } | Kind::Bio { pending } => {
                if pending.is_empty() {
                    return 0;
                }
                let n = pending.len().min(len as usize);
                pending.drain(..n).collect()
            }
            // A loopback connection (a listener: ENOTCONN).
            Kind::Tcp { lo: Some(lo), .. } => match lo.read(len as usize) {
                Ok(v) => v,
                Err(e) => return e,
            },
            Kind::Tcp { slot: None, .. } => return -107, // ENOTCONN
            Kind::Tcp { slot: Some(slot), .. } => {
                let slot = *slot;
                let mut got = self.net.recv(slot, len as usize);
                if got.is_empty() {
                    let (state, error) = self.net.state(slot);
                    if state == super::net::PEER_CLOSED {
                        // Re-check recv once: the relay or stack may finish advancing `rin`
                        // and set PEER_CLOSED between our initial recv() and state() checks.
                        got = self.net.recv(slot, len as usize);
                    }
                    if got.is_empty() {
                        return match state {
                            super::net::PEER_CLOSED => 0,
                            super::net::FAILED => -error.max(1),
                            super::net::CONNECTING => EAGAIN,
                            _ => EAGAIN,
                        };
                    }
                }
                super::sockets::touch(slot);
                got
            }
            Kind::Udp { replies, slot, .. } => {
                if let Some(d) = slot.and_then(|s| self.net.recv_datagram(s)) {
                    replies.push_back(d);
                }
                let Some((from, mut r)) = replies.pop_front() else { return EAGAIN };
                r.truncate(len as usize);
                self.net.last_from = from;
                r
            }
            Kind::EventFd { count } => {
                if *count == 0 {
                    return EAGAIN;
                }
                let v = count.to_le_bytes().to_vec();
                *count = 0;
                v
            }
            Kind::Pipe { buffer, write: false, peer_open } => {
                let mut b = buffer.borrow_mut();
                if b.is_empty() {
                    return if *peer_open.borrow() == 0 { 0 } else { EAGAIN };
                }
                let n = b.len().min(len as usize);
                b.drain(..n).collect()
            }
            Kind::Hci { client } => {
                if !super::hci::up() {
                    return ENETDOWN;
                }
                match super::hci::take(*client, len as usize) {
                    Some(v) => v,
                    None => return EAGAIN,
                }
            }
            Kind::Bluetooth { client } => match super::btlink::read(*client, len as usize) {
                Some(v) => v,
                None => return EAGAIN,
            },
            Kind::Mic { seen, revoked } => {
                if super::mic_policy::mic_fd_revoked(*revoked, self.holds(i, Cap::Mic)) {
                    let newly_revoked = !*revoked;
                    if newly_revoked {
                        *revoked = true;
                        mic::close();
                    }
                    drop(f);
                    if newly_revoked {
                        self.sync_mic_keep_asleep();
                    }
                    return EACCES;
                }
                let v = mic::take(seen, len as usize / 2);
                if v.is_empty() {
                    return if len < 2 { EINVAL } else { EAGAIN };
                }
                v
            }
            Kind::Camera { seen } => {
                // Only the app on screen sees frames (not while the phone
                // sleeps or another screen is up); reading keeps the camera on.
                if !self.focused || self.foreground != Some(i) || super::trusted_ui::covers() || len < 32 {
                    return if len < 32 { EINVAL } else { EAGAIN };
                }
                camera::want(true);
                let (mut h, frame) = camera::newest();
                // A failure is reported once, as a header alone.
                let next = match h[7] & 0xff {
                    2 => h[1],
                    3 => u32::MAX,
                    _ => return EAGAIN,
                };
                if next == *seen {
                    return EAGAIN;
                }
                *seen = next;
                let mut n = 0;
                let app = self.apps[i].as_mut().unwrap();
                if let Some((at, bytes)) = frame {
                    n = bytes.min(len as usize - 32);
                    let pixels = unsafe { core::slice::from_raw_parts(at as *const u8, n) };
                    if !app.space.write(&mut self.k, &mut self.pool, buf + 32, pixels) {
                        return EFAULT;
                    }
                    // A frame that Camera overwrote while it was copied is marked torn.
                    if camera::frames().wrapping_sub(h[1]) > 1 {
                        h[7] |= 1 << 31;
                    }
                }
                let raw: [u8; 32] = unsafe { core::mem::transmute(h) };
                if !app.space.write(&mut self.k, &mut self.pool, buf, &raw) {
                    return EFAULT;
                }
                return 32 + n as i32;
            }
            _ => return EBADF,
        };
        if matches!(f.kind, Kind::File { .. }) {
            f.offset += data.len() as u64;
        }
        drop(f);
        let app = self.apps[i].as_mut().unwrap();
        if !app.space.write(&mut self.k, &mut self.pool, buf, &data) {
            return EFAULT;
        }
        data.len() as i32
    }

    /// Write PCM; 0 means the ring is full and nothing was taken.
    pub fn write_audio(&mut self, i: usize, fd: i32, buf: Va, len: u32) -> i32 {
        use super::syscall::*;
        let f = match self.apps[i].as_ref().unwrap().fds.get(fd as usize) {
            Some(Some(f)) => f.clone(),
            _ => return EBADF,
        };
        let data = {
            let app = self.apps[i].as_mut().unwrap();
            let mut v = alloc::vec![0u8; len.min(64 << 10) as usize];
            if !app.space.read(&mut self.k, &mut self.pool, buf, &mut v) {
                return EFAULT;
            }
            v
        };
        let mut f = f.borrow_mut();
        let Kind::Audio { channels, pending, at } = &mut f.kind else { return EBADF };
        audio_write(*channels, pending, at, &data) as i32
    }

    /// Only the authentic executable built into the image can carry the
    /// decrypted IP traffic. Installed apps cannot gain access via manifests
    /// or by inheriting a descriptor into another process.
    pub(super) fn vpn_service(&self, i: usize) -> bool {
        self.apps[i].as_ref().is_some_and(|a| {
            a.path == "/apps/wireguard" && a.owner == "wireguard" &&
                !a.new_hash && (!self.fs.from_layer(&a.path) || self.is_authentic_layer(&a.path, &a.digest))
        }) && self.holds(i, Cap::System)
    }

    fn is_trusted_installer(&self, i: usize) -> bool {
        self.apps[i].as_ref().is_some_and(|a| {
            !a.new_hash
                && (!self.fs.from_layer(&a.path) || self.is_authentic_layer(&a.path, &a.digest))
                && matches!(
                    a.path.as_str(),
                    super::HOME_APP | super::wifi::SETTINGS_APP | super::appstore::INSTALLER | super::STORE_APP
                )
        })
    }

    fn is_image_installer(&self, i: usize) -> bool {
        self.apps[i].as_ref().is_some_and(|a| {
            !a.new_hash
                && (!self.fs.from_layer(&a.path) || self.is_authentic_layer(&a.path, &a.digest))
                && a.path == super::appstore::INSTALLER
        })
    }

    /// A command written to /dev/violet/sys. Answers are read back from it.
    pub fn system(&mut self, i: usize, line: &str) -> String {
        // The capability each command needs (policy.rs `sys_cap`).
        if let Some(refused) = self.sys_refused(i, line) {
            return refused;
        }
        // Who may give it, in front or not, locked or not (trusted_ui.rs, sysui.rs `may`).
        if let Err(refused) = self.ui_may(i, line) {
            return String::from(refused);
        }
        let mut words = line.split_whitespace();
        match words.next() {
            // Back to the Home app (or, without one, the classic launcher).
            Some("home") => {
                // set_foreground: the app leaving hears FOCUS_LOST and its grace counts from now.
                if self.home.is_some() && self.home != Some(i) {
                    // on the closing movement into its tile (os/shell.js os.home: close())
                    if !self.close_to_home() {
                        self.set_foreground(None);
                        self.show_home();
                    }
                    return String::from("ok\n");
                }
                if self.foreground == Some(i) {
                    self.set_foreground(None);
                    self.shell.dirty = true;
                }
                request(EXECUTE, OPEN, LAUNCHER);
                String::from("ok\n")
            }
            Some("multitouch") => {
                let enable = match words.next() {
                    Some("1" | "on") if words.next().is_none() => true,
                    Some("0" | "off") if words.next().is_none() => false,
                    _ => return String::from("error usage: multitouch 0|1\n"),
                };
                if let Some(app) = self.apps[i].as_mut() {
                    app.multitouch = enable;
                }
                if !enable && self.foreground == Some(i) {
                    self.shell.mt_slots = [None; 16];
                }
                String::from("ok\n")
            }
            // The list of every program in /apps.
            // "power off", "power reboot" and "power sheet" (power.rs); plain "power" is Power's state
            // (powerctl.rs, below).
            Some("power") if matches!(line.split_whitespace().nth(1), Some("off" | "reboot" | "sheet")) => self.power_command(i, &mut words),
            Some("location") if words.next().is_none() && self.foreground == Some(i) && self.focused && !super::trusted_ui::covers() => self.location.read(i, sys::now_ns()),
            Some("location") => String::from("unavailable\n"),
            // What the phone is (Settings › About › Device).
            Some("device") if words.next().is_none() => line_nl(device_label(cfg!(fogona_board), cfg!(moto_board))),
            Some("apps") => {
                self.set_foreground(None);
                self.shell.dirty = true;
                String::from("ok\n")
            }
            // Bluetooth: whether the controller is on, and whether an app has its HCI open.
            // The host (btlink.rs): ready, and how many bonds it keeps.
            Some("bluetooth") => {
                let (ready, bonds) = super::btlink::status();
                let mut s = String::new();
                push_kv_list(&mut s, &[
                    ("on=", super::hci::up() as u64),
                    (" open=", super::hci::is_open() as u64),
                    (" host=", ready as u64),
                    (" bonds=", bonds as u64),
                ]);
                s.push('\n');
                s
            }
            // Phone Internet (runtime/open/wifi.rs).
            Some("relay") => {
                let admin = self.holds(i, Cap::WifiAdmin);
                self.wifi.relay(admin, &mut words)
            }
            #[cfg(fogona_board)]
            Some("meter") => {
                let verb = words.next();
                let image = self.profile(i).origin == super::policy::Origin::Image;
                let trusted = self.apps[i].as_ref().is_some_and(|a| {
                    matches!(a.path.as_str(), "/apps/meter" | "/apps/settings")
                        && (!self.fs.from_layer(&a.path) || self.is_authentic_layer(&a.path, &a.digest))
                });
                let settings = self.holds(i, Cap::WifiAdmin) && self.apps[i].as_ref().is_some_and(|a| a.path == "/apps/settings");
                if !image || !trusted || words.next().is_some() ||
                    (verb.is_some() && (!self.focused || self.foreground != Some(i) || self.power.asleep
                        || super::trusted_ui::locked() || super::trusted_ui::covers())) {
                    return String::from("error denied\n");
                }
                self.wifi.meter_cmd(&mut self.fs, settings, verb)
            }
            // Cellular data modem, APN and SIM status (runtime/open/wifi.rs).
            Some("cellular") => {
                let admin = self.holds(i, Cap::WifiAdmin);
                let now_s = (super::timesync::wall_ns(sys::now_ns()) / 1_000_000_000) as u32;
                self.wifi.cellular_cmd(&mut self.fs, admin, &mut words, now_s)
            }
            // Bring an app to the front, starting it if it is not running.
            Some("open") => match words.next() {
                Some(path) => {
                    let tile = if self.home == Some(i) && self.foreground == Some(i) && self.focused { super::app_motion::Tile::read(&mut words) } else { None };
                    if self.shell.pending_open.as_ref().is_some_and(|p| p.path == path) {
                        return String::from("ok\n");
                    }
                    if let Some(n) = (0..MAX_APPS).find(|&n| self.started_from(n, path)) {
                        if self.foreground != Some(n) {
                            // in front, with Violet Shield told who put it there
                            if !self.bring_moving(i, n, tile) { self.refresh(n); }
                            self.lifecycle(n, LIFECYCLE_FOCUS_GAINED);
                        }
                        return String::from("ok\n");
                    }
                    // Fast synchronous validation so invalid/missing apps still return "error ...".
                    if let Err(e) = self.can_launch(path) {
                        return alloc::format!("error {}\n", e);
                    }
                    // When Home is visible, start `Motion::opening()` frame 0 immediately and
                    // defer the heavy `launch()` until after frame 0 is presented.
                    let can_animate = self.home_surface().is_some()
                        && self.focused
                        && !super::trusted_ui::covers()
                        && !(path == "/apps/agent" && tile.is_none());
                    if can_animate {
                        use super::app_motion::{Motion, Tile};
                        let opener = self.foreground;
                        let closing = self.shell.motion.is_some_and(|m| m.goal == 0.0 && !m.has_contact());
                        let pid = self.next_pid;
                        self.next_pid += 1;
                        self.shell.closing = if closing { self.shell.motion.take() } else { None };
                        let under = opener
                            .filter(|&o| Some(o) != self.home)
                            .and_then(|o| self.apps[o].as_ref())
                            .filter(|a| a.surface.as_ref().is_some_and(|s| s.has_frame))
                            .map(|a| a.pid);
                        if let Some(t) = tile {
                            self.shell.origin = Some((pid, t));
                        }
                        let (ground, corner) = (self.home_ground(), self.home_corner());
                        let mut m = Motion::opening(pid, tile.unwrap_or(Tile::fallback()), sys::now_ns());
                        m.at_home = tile.is_some();
                        m.under = if tile.is_some() { None } else { under };
                        m.ground = ground;
                        m.corner = corner;
                        self.shell.motion = Some(m);
                        self.shell.motion_dirty = None;
                        self.shell.meter = MotionMeter::default();
                        self.shell.pending_open = Some(PendingOpen { caller: i, path: String::from(path), pid });
                        return String::from("ok\n");
                    }
                    match self.launch(path, &[], Some(i)) {
                        Ok(n) => {
                            // in front, with Violet Shield told who put it there
                            if !self.bring_moving(i, n, tile) {
                                let bg = self.launch_ground();
                                fill(0, 0, WIDTH, HEIGHT, bg);
                            }
                            String::from("ok\n")
                        }
                        Err(e) => err_line(&e),
                    }
                }
                None => String::from("error usage: open PATH\n"),
            },
            // Frame-pipeline measurements since the last `frames` (frames.rs).
            // The serve loop's costs since the last `loop` (meter.rs; tools/loop_bench.py).
            Some("loop") => {
                let now = sys::now_ns();
                self.stats.meter_asked = now;
                let report = self.meter.report(now, super::meter::PROCMGR.take());
                self.meter = super::meter::Meter { since: now, current: super::meter::OTHER, ..Default::default() };
                report
            }
            Some("frames") => {
                let mut s = super::touch::describe(&self.ring);
                s.push(' ');
                s.push_str(&self.frames.report(sys::now_ns()));
                s
            }
            // `bench tap X Y N`: N synthetic presses on the app in front;
            // `bench drag X Y DY N`: N drags of DY pixels over 250 ms each.
            // The foreground app's name, without capturing any pixels (agent only).
            Some("front") => {
                if !self.is_image_installer(i) {
                    return String::from("error only the agent may query the foreground app\n");
                }
                if !self.focused || super::trusted_ui::locked() || super::trusted_ui::covers() || self.power.asleep {
                    return String::from("error unavailable\n");
                }
                let front = self.foreground.and_then(|f| self.apps[f].as_ref()).map_or("apps", |a| a.name.as_str());
                let mut out = String::from("ok ");
                out.push_str(front);
                out.push('\n');
                return out;
            }
            // Semantic UI Tree (`violet.ui_tree.v1`): aggregates live foreground/lock/compositor
            // state with `/tmp/.ui-tree-<app>.json` (or `/tmp/.home-tiles` fallback for Home).
            Some("ui-tree") => {
                if !self.is_image_installer(i) {
                    return String::from("error only the agent may query ui-tree\n");
                }
                return self.sys_ui_tree();
            }
            // Explicit screen-share control: revoke immediately or query active share.
            Some("agent-unpair") => {
                self.ephemeral_settings.insert(String::from("agent.cmd"), alloc::format!("settings{}:unpair", sys::now_ns()));
                String::from("ok\n")
            }
            Some("screen-access") => {
                let app = self.apps[i].as_ref().unwrap();
                let image = !app.new_hash
                    && (!self.fs.from_layer(&app.path) || self.is_authentic_layer(&app.path, &app.digest));
                return self.screen_access_command(app.pid, image && app.path == super::wifi::SETTINGS_APP, image && app.path == super::appstore::INSTALLER, words)
            }
            Some("screen-share") => match words.next() {
                Some("stop") => {
                    super::trusted_ui::screen_share_revoke();
                    self.cancel_display_capture();
                    let _ = self.fs.unlink("/tmp/.agent-screen", false);
                    return String::from("ok\n");
                }
                Some("status") => {
                    return match super::trusted_ui::screen_share_active() {
                        Some((_, owner, one_shot)) => {
                            let mut s = String::from("active ");
                            s.push_str(&owner);
                            s.push_str(if one_shot { " once\n" } else { " app\n" });
                            s
                        }
                        None => String::from("off\n"),
                    };
                }
                _ => return String::from("error usage: screen-share stop|status\n"),
            },
            // The agent's eyes and finger, for the owner's requests:
            // "screenshot [once|app]" captures ONLY the explicitly user-authorized foreground
            // app's own private Surface (never Display scanout, never sensitive system UI,
            // never unrelated apps, never without Display-verified consent) into
            // /tmp/.agent-screen; "gesture X1 Y1 X2 Y2 MS" touches the screen.
            // Only the boot-image agent (/apps/agent) may use them.
            Some(verb @ ("screenshot" | "gesture")) => {
                if !self.is_image_installer(i) {
                    return String::from("error only the agent sees and touches the screen\n");
                }
                if verb == "screenshot" {
                    self.sys_screenshot(i, words)
                } else if !self.focused || super::trusted_ui::locked() || super::trusted_ui::covers() || self.power.asleep {
                    String::from("error the open apps are not on screen\n")
                } else {
                    self.sys_gesture(words)
                }
            }
            // A line for the Bluetooth host from the Mac's USB client; its
            // answers go to the open log as "bt-usb: ..." (btlink.rs).
            Some("bt") => {
                let rest = line.trim_start().strip_prefix("bt").unwrap_or("").trim();
                String::from(if super::btlink::usb(rest) { "ok\n" } else { "error not ready\n" })
            }
            Some("bench") => {
                let verb = words.next();
                let (drag, release) = (verb == Some("drag"), verb == Some("press"));
                let mut n = words.map(|w| w.parse::<i32>().unwrap_or(-1));
                let (x, y) = (n.next().unwrap_or(-1), n.next().unwrap_or(-1));
                let dy = if drag { n.next().unwrap_or(0) } else { 0 };
                match n.next() {
                    Some(count) if x >= 0 && y >= 0 && count > 0 && drag == (dy != 0) => {
                        let now = sys::now_ns();
                        self.frames.report(now);
                        self.frames.bench = Some(super::frames::Bench { x, y, dy, step: 0, left: count as u32, next_ns: now + 300_000_000, pressed: false, release });
                        String::from("ok\n")
                    }
                    _ => String::from("error usage: bench tap X Y N | bench press X Y N | bench drag X Y DY N\n"),
                }
            }
            // The programs running now, as paths.
            // Installed apps (runtime/open/appstore.rs): "install NAME TITLE" keeps
            // the staged program as /apps/NAME across restarts and lists it under
            // TITLE; "uninstall NAME" removes it; "installed" lists them. Only an
            // app with the system capability (the agent, which takes installs from
            // the paired Mac and alone may write the staged program, and Settings)
            // gives them (checked above, policy.rs `sys_cap`).
            Some(verb @ ("install" | "uninstall")) => self.sys_install(verb, &mut words),
            Some("install-app") => match self.sys_install_app(i, &mut words) {
                Ok(()) => String::from("ok\n"),
                Err(e) => err_line(e),
            },
            Some("installed") => self.store.list(),
            // Settings › Privacy: what every app was answered when the system asked for one of its
            // powers (manifest.rs `consents`), and an answer taken back. Settings only
            // (the system capability: policy.rs `sys_cap`).
            // (not in the 32-bit QEMU image, whose catalog has one 1 MiB window: its look has no Privacy page)
            #[cfg(not(small_catalog))]
            Some("consents") => self.consents(words.next()),
            #[cfg(not(small_catalog))]
            Some("consent-set") => match (words.next(), words.next().and_then(Cap::parse), words.next()) {
                (Some(name), Some(cap), Some(to)) => self.consent_set(name, cap, to),
                _ => String::from("error usage: consent-set NAME CAP deny|ask\n"),
            },
            // Full-system updates into the inactive boot slot (update.rs), for Settings and the agent.
            Some("update") => {
                let path = self.apps[i].as_ref().map_or(String::new(), |a| a.path.clone());
                let replaced = self.fs.from_layer(&path);
                super::update::command(&path, replaced, &mut self.fs, words)
            }
            // Signed personal `/apps/*` overlays + probation watchdog (overlay.rs).
            Some("overlay") => {
                if !self.is_trusted_installer(i) {
                    return String::from("error only system apps may manage overlays\n");
                }
                self.overlay_command(i, words)
            }
            // Phone Twin boundary snapshot & generation queries (twin.rs): built-in /apps/agent only.
            Some("twin-state") => {
                if !self.is_image_installer(i) {
                    return String::from("error only the agent may read twin state\n");
                }
                self.sync_twin_dirty();
                let commit = super::twin::resolve_base_commit(
                    self.fs.contents(super::twin::COMMIT_FILE),
                    &self.overlay.base_os_digest,
                );
                let mut out = String::new();
                super::twin::push_u64(&mut out, self.twin.generation());
                out.push('\t');
                out.push_str(&commit);
                out.push('\n');
                out
            }
            Some("twin-apps") => {
                if !self.is_image_installer(i) {
                    return String::from("error only the agent may list twin apps\n");
                }
                let mut paths: alloc::collections::BTreeSet<String> = alloc::collections::BTreeSet::new();
                for e in &self.store.entries {
                    if e.package || e.bundle {
                        continue;
                    }
                    let p = super::appstore::app_path(&e.name);
                    if super::twin::is_mirrorable_app_path(&p) && self.fs.stat(&p).is_some() {
                        paths.insert(p);
                    }
                }
                for app_name in self.overlay.active.keys() {
                    let p = super::appstore::app_path(app_name);
                    if super::twin::is_mirrorable_app_path(&p) && self.fs.stat(&p).is_some() {
                        paths.insert(p);
                    }
                }
                for meta in [super::appstore::TITLES, super::manifest::MANIFESTS] {
                    if super::twin::is_mirrorable_app_path(meta)
                        && self.fs.stat(meta).is_some_and(|st| st.mode & super::fs::S_IFMT == super::fs::S_IFREG)
                    {
                        paths.insert(String::from(meta));
                    }
                }
                let mut out = String::new();
                for p in paths {
                    out.push_str(&p);
                    out.push('\n');
                }
                out
            }
            Some("twin-prefs") => {
                if !self.is_image_installer(i) {
                    return String::from("error only the agent may read twin prefs\n");
                }
                let mut out = super::twin::filter_mirrorable_prefs(&self.settings_text());
                match self.fs.with("/data/home.layout", |d| d.to_vec()) {
                    Some(raw_layout) if !raw_layout.is_empty() => {
                        if let Some(one_line) = super::twin::format_home_layout_pref(&raw_layout) {
                            out.push_str("twin.home_layout=");
                            out.push_str(&one_line);
                            out.push('\n');
                        } else {
                            crate::log!("twin-prefs: omitting invalid or oversized /data/home.layout ({} bytes)", raw_layout.len());
                        }
                    }
                    _ => {
                        out.push_str("twin.home_layout=");
                        out.push_str(super::twin::HOME_LAYOUT_ABSENT);
                        out.push('\n');
                    }
                }
                out
            }
            // App memory: the pool left, and what each running app holds (its pages,
            // its screen surface), in KiB. "@sys memory" over USB.
            Some("memory") => {
                let mut out = self.memory_report(i);
                out.push('\n');
                out
            }
            Some("running") => {
                // (an app warmed behind Home and never opened is not running for it)
                let mut out = String::new();
                for a in self.apps.iter().flatten().filter(|a| !a.warm) {
                    if !out.is_empty() {
                        out.push(' ');
                    }
                    out.push_str(self.started_as(&a.path));
                }
                out.push('\n');
                out
            }
            // Live voice glow state from the Agent app (or USB diagnostics):
            // "voice ACTIVE MUTED OUT_U8 IN_U8 [COMMAND_TOKEN CONNECTING]"
            Some("voice") => {
                let active = words.next().and_then(|w| w.parse::<u8>().ok());
                let muted = words.next().and_then(|w| w.parse::<u8>().ok());
                let out_lvl = words.next().and_then(|w| w.parse::<u8>().ok()).unwrap_or(0);
                let in_lvl = words.next().and_then(|w| w.parse::<u8>().ok()).unwrap_or(0);
                if let (Some(a), Some(m)) = (active, muted) {
                    let token = words.next();
                    let connecting = words.next().is_some_and(|w| w == "1");
                    super::trusted_ui::set_voice(a != 0, m != 0, out_lvl, in_lvl, token, connecting, sys::now_ns());
                    String::from("ok\n")
                } else {
                    String::from("error usage: voice ACTIVE MUTED OUT IN\n")
                }
            }
            // Shared settings ("get KEY", "set KEY VALUE"), kept by the runtime in
            // /data/settings, so apps can share a preference (Weather's city, which
            // Home shows) without opening each other's private /data files.
            Some("get") => match words.next().filter(|k| setting_key(k)) {
                Some(key) => {
                    let mut out = self.setting(key).unwrap_or_default();
                    out.push('\n');
                    out
                }
                None => String::from("error\n"),
            },
            Some("get-prefix") => {
                let prefix = words.next().filter(|k| setting_key(k));
                match (prefix, words.next()) {
                    (Some(prefix), None) => self.sys_get_prefix(prefix),
                    _ => String::from("error\n"),
                }
            }
            Some("set") => self.sys_set(words),
            // Off unless Settings turned the Mac link on (shield.rs `LINK_FILE`).
            Some("shield-agent") if !self.shield.link => String::from("error off"),
            Some("shield-agent") =>
            {
                match words.next() {
                    Some("pull") => self.sentinel.agent_pull(sys::now_ns(), false),
                    Some("start") => self.sentinel.agent_pull(sys::now_ns(), true),
                    Some("push") if words.next().is_some_and(|text| self.sentinel.agent_push(text)) => String::from("ok"),
                    _ => String::from("error"),
                }
            }
            // Violet Shield's own enforcement (guard.rs): "shield-local" reports the mode,
            // quarantined apps and counts; Settings sets "shield-mode" and "shield-release NAME".
            Some(verb @ ("shield-local" | "shield-mode" | "shield-release")) => self.shield_sys(i, verb, words.next()),
            // Violet Shield's link to the paired Mac, on or off (Settings › Phone Link).
            Some("shield-link") => self.shield_link_sys(words.next()),
            // Violet Shield: the companion link, live rules and frozen apps, for Home.
            Some("shield") => self.sys_shield_summary(),
            Some("status") => self.sys_status(i),
            Some("volume") => self.sys_volume(line, words),
            // Audio state in one line, sound playback, and microphone control.
            Some(verb @ ("audio" | "sound" | "mic")) => self.sys_audio(verb, words),
            Some("launch") => match words.next() {
                Some(path) => match self.launch(path, &[], Some(i)) {
                    Ok(n) => {
                        self.set_foreground(Some(n));
                        self.shield_fronted(i, n); // Violet Shield: who put it in front
                        String::from("ok\n")
                    }
                    Err(e) => err_line(&e),
                },
                None => String::from("error usage: launch PATH\n"),
            },
            // Wi-Fi: scan, list, join and leave (runtime/open/wifi.rs).
            Some("vpn") => {
                // Only Settings and the authentic service may manage this.
                let settings = self.apps[i].as_ref().is_some_and(|a| {
                    a.path == super::wifi::SETTINGS_APP && !a.new_hash &&
                        (!self.fs.from_layer(&a.path) || self.is_authentic_layer(&a.path, &a.digest))
                });
                if !settings && !self.vpn_service(i) { return String::from("error not allowed\n"); }
                match (words.next(), words.next()) {
                    (Some("status"), None) => {
                        let state = match super::net::vpn_status() {
                            1 => "off", 2 => "starting", 3 => "routing",
                            4 => "locked", _ => "unsupported",
                        };
                        alloc::format!("{state}\n")
                    }
                    (Some("stop"), None) if self.foreground == Some(i) && self.focused &&
                        !super::trusted_ui::locked() && !super::trusted_ui::covers() => {
                        match super::net::vpn_stop() {
                            Ok(_) => String::from("ok\n"),
                            Err(_) => String::from("error unavailable\n"),
                        }
                    }
                    _ => String::from("error not allowed\n"),
                }
            }
            Some("wifi") => {
                let admin = self.holds(i, Cap::WifiAdmin);
                self.wifi.command(admin, &mut words)
            }
            // Wake locks and Power's governors (powerctl.rs); the wall clock (timesync.rs).
            Some("wakelock" | "wakelocks" | "power") => {
                let (pid, path) = self.apps[i].as_ref().map_or((0, ""), |a| (a.pid, a.path.as_str()));
                super::powerctl::command(pid, path, line)
            }
            Some("time") if words.next().is_none() => super::timesync::command(sys::now_ns()),
            Some("log") => {
                crate::log!("{}", join_words(&mut words));
                String::from("ok\n")
            }
            // The passcode, locking, secure prompts and notifications (trusted_ui.rs).
            Some("camera") => {
                if self.foreground != Some(i) {
                    String::from("error not in front\n")
                } else {
                    let val = match words.next() {
                        Some("flip") => camera::flip(),
                        Some("facing") => camera::facing(),
                        _ => return String::from("error unknown\n"),
                    };
                    let mut s = String::new();
                    super::appstore::push_u64(&mut s, u64::from(val));
                    s.push('\n');
                    s
                }
            }
            Some(verb @ ("passcode" | "usb" | "lock" | "brightness" | "consent" | "notify" | "notifications")) => self.ui_sys(i, verb, line),
            // the motor, for the app in front (apps/lib/violet/src/haptic.rs)
            Some("haptic") => match words.next() {
                Some(kind) if self.foreground == Some(i) || self.home == Some(i) => {
                    if super::haptic::play(kind) { String::from("ok\n") } else { String::from("error no motor\n") }
                }
                Some(_) => String::from("error not in front\n"),
                None => String::from("error usage: haptic tick|press|commit|success|warning|error\n"),
            },
            _ => String::from("error unknown command\n"),
        }
    }

    /// Aggregate live compositor/lock/foreground state with `/tmp/.ui-tree-<app>.json`
    /// (falling back to `/tmp/.home-tiles` when Home is active and no JSON tree exists yet).
    pub(super) fn sys_ui_tree(&self) -> String {
        use core::fmt::Write as _;
        let fg_app = self
            .foreground
            .and_then(|f| self.apps[f].as_ref())
            .map_or("home", |a| a.name.as_str());
        let active_app = if fg_app.is_empty() || fg_app == "apps" { "home" } else { fg_app };
        let locked = super::trusted_ui::locked();
        let covers = super::trusted_ui::covers();
        let asleep = self.power.asleep;
        let focused = self.focused;
        let frame_seq = self.frames.flips;

        let mut tree_path = String::with_capacity(24 + active_app.len());
        tree_path.push_str("/tmp/.ui-tree-");
        tree_path.push_str(active_app);
        tree_path.push_str(".json");

        let app_tree: Option<String> = self.fs.with(&tree_path, |bytes| {
            if bytes.len() <= 24 * 1024 {
                core::str::from_utf8(bytes)
                    .ok()
                    .map(|s| s.trim())
                    .filter(|s| s.starts_with('{') && s.ends_with('}'))
                    .map(String::from)
            } else {
                None
            }
        }).flatten();

        let mut out = String::with_capacity(256 + app_tree.as_ref().map_or(256, |s| s.len()));
        out.push_str("{\"ok\":true,\"schema\":\"violet.ui_tree.v1\",\"active_app\":\"");
        for ch in active_app.chars() {
            if ch == '"' || ch == '\\' { out.push('\\'); }
            out.push(ch);
        }
        let _ = core::write!(
            &mut out,
            "\",\"focused\":{},\"locked\":{},\"covers\":{},\"asleep\":{},\"frame_seq\":{},\"screen\":[{},{}]",
            focused, locked, covers, asleep, frame_seq, WIDTH, HEIGHT
        );
        if let Some(raw_tree) = app_tree {
            out.push_str(",\"tree\":");
            out.push_str(&raw_tree);
        } else if active_app == "home" {
            // Synthesize fallback Home tiles from `/tmp/.home-tiles` if Home hasn't written JSON yet.
            let synth: Option<String> = self.fs.with(HOME_TILES, |bytes| {
                let text = core::str::from_utf8(bytes).ok()?;
                let mut s = String::from("{\"schema\":\"violet.ui_tree.v1\",\"app\":\"home\",\"screen\":[720,1600],\"elements\":[");
                let mut first = true;
                for line in text.lines() {
                    let mut it = line.split_whitespace();
                    let Some(path) = it.next() else { continue };
                    let Some(pkg) = path.strip_prefix("/apps/") else { continue };
                    let (Some(x), Some(y), Some(w), Some(h)) = (
                        it.next().and_then(|v| v.parse::<i32>().ok()),
                        it.next().and_then(|v| v.parse::<i32>().ok()),
                        it.next().and_then(|v| v.parse::<i32>().ok()),
                        it.next().and_then(|v| v.parse::<i32>().ok()),
                    ) else { continue };
                    if !first { s.push(','); }
                    first = false;
                    let visible = w > 0 && h > 0 && x + w > 0 && x < WIDTH as i32 && y + h > 0 && y < HEIGHT as i32;
                    let _ = core::write!(
                        &mut s,
                        "{{\"id\":\"tile.{pkg}\",\"role\":\"app_tile\",\"package\":\"{pkg}\",\"label\":\"{pkg}\",\"rect\":[{x},{y},{w},{h}],\"visible\":{visible}}}"
                    );
                }
                s.push_str("]}");
                Some(s)
            }).flatten();
            if let Some(s) = synth {
                out.push_str(",\"tree\":");
                out.push_str(&s);
            }
        }
        out.push_str("}\n");
        out
    }
}

#[allow(dead_code)]
fn _size_check() {
    let _: [u8; 24] = unsafe { core::mem::transmute(InputEvent::default()) };
}

fn sound_name(sound: u32) -> &'static str {
    match sound {
        SOUND_CLICK => "click",
        SOUND_CHIME => "chime",
        SOUND_ALERT => "alert",
        SOUND_TONE => "tone",
        SOUND_RECORDING => "recording",
        SOUND_STREAM => "stream",
        _ => "none",
    }
}

/// Customer-facing device name reported by `violet::sys("device")` (Settings › About › Device).
pub fn device_label(fogona: bool, moto: bool) -> &'static str {
    if fogona || moto {
        "Violet phone"
    } else {
        "QEMU"
    }
}

#[inline(never)]
fn err_line(msg: &str) -> String {
    let mut s = String::with_capacity(7 + msg.len());
    s.push_str("error ");
    s.push_str(msg);
    s.push('\n');
    s
}

#[inline(never)]
fn line_nl(val: &str) -> String {
    let mut s = String::with_capacity(val.len() + 1);
    s.push_str(val);
    s.push('\n');
    s
}

#[inline(never)]
fn join_words(words: &mut core::str::SplitWhitespace<'_>) -> String {
    let mut out = String::new();
    for w in words {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(w);
    }
    out
}

#[inline(never)]
fn push_kv_u(s: &mut String, k: &str, v: u64) {
    s.push_str(k);
    super::appstore::push_u64(s, v);
}

#[inline(never)]
fn push_kv_i(s: &mut String, k: &str, v: i64) {
    s.push_str(k);
    super::appstore::push_i64(s, v);
}

#[inline(never)]
fn push_kv_str(s: &mut String, k: &str, v: &str) {
    s.push_str(k);
    s.push_str(v);
}

#[inline(never)]
fn push_kv_list(s: &mut String, pairs: &[(&str, u64)]) {
    for &(k, v) in pairs {
        push_kv_u(s, k, v);
    }
}

#[inline(never)]
fn ok_or_op(op: u32) -> String {
    if op == OK {
        String::from("ok\n")
    } else {
        let mut s = String::from("error ");
        super::appstore::push_u64(&mut s, u64::from(op));
        s.push('\n');
        s
    }
}

#[inline(never)]
fn chunk_path(owner: &str) -> String {
    let mut p = String::with_capacity(19 + owner.len());
    p.push_str("/data/");
    p.push_str(owner);
    p.push_str(".bundle-chunk");
    p
}

fn invalid_title(title: &str) -> bool {
    title.is_empty() || title.chars().any(char::is_control)
}

impl Runtime {
    fn can_install_name(&self, name: &str) -> bool {
        !matches!(name, "python" | "agent")
            && !self.fs.local().has_image_app(name)
            && !self.book.reserved(name)
    }

    #[inline(never)]
    pub(super) fn reap_named(&mut self, name: &str) {
        let installed = super::appstore::app_path(name);
        if let Some(n) = (0..MAX_APPS).find(|&n| self.started_from(n, &installed)) {
            self.reap(n);
        }
    }

    /// Stop every process in the protected owner's namespace, including
    /// detached helpers holding old executable pages or credential material.
    fn reap_protected_owner(&mut self, name: &str) {
        for i in 0..MAX_APPS {
            if self.apps[i].as_ref().is_some_and(|app| app.owner == name) {
                self.reap(i);
            }
        }
    }

    #[inline(never)]
    pub(super) fn finish_app_change(&mut self, name: &str, wipe_data: bool) {
        if wipe_data {
            self.forget_app(name);
        } else {
            self.forget_consent(name);
        }
        self.apps_changed();
    }

    #[inline(never)]
    fn sys_screenshot(&mut self, i: usize, mut words: core::str::SplitWhitespace<'_>) -> String {
        if words.clone().next() == Some("display") {
            words.next();
            let requester = self.apps[i].as_ref().unwrap().pid;
            return self.screenshot_display(requester, words);
        }
        let _ = self.fs.unlink("/tmp/.agent-screen", false);
        if !self.focused || super::trusted_ui::locked() || super::trusted_ui::covers() || self.power.asleep {
            return String::from("error the open apps are not on screen\n");
        }
        let one_shot = match words.next() {
            None | Some("app") => false,
            Some("once") => true,
            _ => return String::from("error usage: screenshot [app|once]\n"),
        };
        let Some(fg) = self.foreground else {
            return String::from("error no_foreground_app\n");
        };
        let Some((fg_pid, fg_owner, fg_name)) = self.apps[fg].as_ref().map(|a| (a.pid, a.owner.clone(), a.name.clone())) else {
            return String::from("error no_foreground_app\n");
        };
        let fg_image = self.profile(fg).origin == super::policy::Origin::Image;
        let fg_priv = fg_image
            && (self.holds(fg, Cap::System)
                || self.holds(fg, Cap::WifiAdmin)
                || self.holds(fg, Cap::Hci)
                || self.holds(fg, Cap::Biometrics));
        if !super::sysui::screen_share_target_allowed(&fg_owner, fg_image, fg_priv) {
            return String::from("error sensitive_ui\n");
        }
        match super::trusted_ui::screen_share_consume(fg_pid, &fg_owner) {
            Ok(_) => {}
            Err("wrong_app") => return String::from("error wrong_app\n"),
            Err("revoked") => return String::from("error revoked\n"),
            Err(_) => {
                let reason = self.request_screen_share(fg, one_shot);
                return err_line(reason);
            }
        }
        let Some(s) = self.apps[fg].as_ref().and_then(|a| a.surface.as_ref()) else {
            return String::from("error no_frame\n");
        };
        if !s.has_frame {
            return String::from("error no_frame\n");
        }
        let cap_bytes = (WIDTH / 2) * (HEIGHT / 2) * 3;
        let mut rgb = Vec::new();
        if rgb.try_reserve_exact(cap_bytes).is_err() {
            return String::from("error no_memory\n");
        }
        let mut row = [0u32; WIDTH];
        let base = s.shown as usize * BUFFER_BYTES;
        for y in (0..HEIGHT).step_by(2) {
            s.copy_span(base + y * STRIDE, row.as_mut_ptr() as usize, STRIDE);
            for &p in row.iter().step_by(2) {
                rgb.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, p as u8]);
            }
        }
        if let Some(f) = self.fs.writable("/tmp/.agent-screen", true, true, 0) {
            *f = rgb;
        }
        let mut out = String::from("ok");
        push_kv_list(&mut out, &[
            (" ", (WIDTH / 2) as u64),
            (" ", (HEIGHT / 2) as u64),
            (" ", WIDTH as u64),
            (" ", HEIGHT as u64),
        ]);
        out.push(' ');
        out.push_str(&fg_name);
        out.push('\n');
        out
    }

    #[inline(never)]
    fn sys_gesture(&mut self, words: core::str::SplitWhitespace<'_>) -> String {
        let v: Vec<i32> = words.map(|w| w.parse::<i32>().unwrap_or(-1)).collect();
        let inside = |x: i32, y: i32| (0..WIDTH as i32).contains(&x) && (0..HEIGHT as i32).contains(&y);
        match v.as_slice() {
            &[x1, y1, x2, y2, ms] if inside(x1, y1) && inside(x2, y2) && (0..=3000).contains(&ms) => {
                if self.gesture.is_some() {
                    return String::from("error a gesture is in progress\n");
                }
                self.gesture = Some(super::frames::Gesture { from: (x1, y1), to: (x2, y2), ms: ms.max(60) as u64, start_ns: 0 });
                String::from("ok\n")
            }
            _ => String::from("error usage: gesture X1 Y1 X2 Y2 MS\n"),
        }
    }

    #[inline(never)]
    fn sys_get_prefix(&self, prefix: &str) -> String {
        let mut out = String::new();
        for l in self.settings_text().lines() {
            if let Some((k, v)) = l.split_once('=') {
                if k.starts_with(prefix) && !is_ephemeral_setting(k) {
                    out.push_str(k);
                    out.push('=');
                    out.push_str(v);
                    out.push('\n');
                }
            }
        }
        for (k, v) in &self.ephemeral_settings {
            if is_ephemeral_setting(k) && k.starts_with(prefix) {
                out.push_str(k);
                out.push('=');
                out.push_str(v);
                out.push('\n');
            }
        }
        if out.is_empty() {
            String::from("empty\n")
        } else {
            out
        }
    }

    pub(super) fn sync_trusted_ui_setting(key: &str, value: &str) {
        if key == "fp.edgeRows" {
            super::trusted_ui::edge_rows_set(matches!(value, "ramp" | "three"));
        }
        if matches!(key, "fp.agentLook" | "fp.reduce") {
            super::trusted_ui::voice_header_set();
        }
        if matches!(
            key,
            "fp.agentDrop" | "fp.form" | "fp.agentKey" | "fp.theme" | "fp.appearance" | "fp.ground" | "fp.box" | "fp.depth" | "fp.look"
        ) {
            super::trusted_ui::drop_top_set();
        }
        if key == "time.city" {
            if let Ok(city) = value.parse::<usize>() {
                super::trusted_ui::time_city_set(city);
            }
        }
        if key == "fp.unlock" {
            super::trusted_ui::fp_unlock_set(matches!(value.trim(), "1" | "on" | "true"));
        }
        if key == "time.24h" {
            super::trusted_ui::time_24h_set(matches!(value, "1" | "on" | "true"));
        }
    }

    #[inline(never)]
    pub(super) fn sys_set(&mut self, mut words: core::str::SplitWhitespace<'_>) -> String {
        let (Some(key), Some(value)) = (words.next().filter(|k| setting_key(k)), words.next()) else {
            return String::from("error\n");
        };
        if value.len() > 64 || words.next().is_some() {
            return String::from("error\n");
        }
        // Revocation must come through Settings' authorized command, never a
        // generic setting another foreground application can write.
        if key == "agent.cmd" && !super::sysui::agent_command_setting_allowed(value) {
            return String::from("error use agent-unpair\n");
        }
        if is_ephemeral_setting(key) {
            self.ephemeral_settings.insert(String::from(key), String::from(value));
            if key == "agent.cmd" {
                super::trusted_ui::on_voice_cmd(value, sys::now_ns());
            }
            if key == "agent.ui" {
                super::trusted_ui::voice_agent_ui(value);
            }
            return String::from("ok\n");
        }
        Self::sync_trusted_ui_setting(key, value);
        let prev_raw = self.settings_text();
        let mut text = String::new();
        for l in prev_raw.lines() {
            if l.split_once('=').is_some_and(|(k, _)| k != key) {
                text.push_str(l);
                text.push('\n');
            }
        }
        text.push_str(key);
        text.push('=');
        text.push_str(value);
        text.push('\n');
        if text.len() <= super::twin::MAX_PREFS_BYTES && self.fs.replace(SETTINGS, text.as_bytes(), 0) {
            self.sync_twin_dirty();
            String::from("ok\n")
        } else {
            String::from("error\n")
        }
    }

    pub fn twin_load(&mut self) {
        let raw = self.fs.with(super::twin::TWIN_GEN_FILE, |d| String::from_utf8_lossy(d).into_owned());
        self.twin.load(raw.as_deref());
        let mirrored = super::twin::filter_mirrorable_prefs(&self.settings_text());
        self.twin.seed_mirrored_prefs(&mirrored);
        let _ = self.fs.take_twin_dirty();
        let _ = self.fs.take_settings_dirty();
    }

    /// Flush any pending Phone Twin storage-boundary mutations (`vfs.rs`) into a
    /// single monotonic `state_generation` bump persisted to `/data/.twin-gen`.
    pub(super) fn sync_twin_dirty(&mut self) {
        let mut should_bump = self.fs.take_twin_dirty();
        if self.fs.take_settings_dirty() {
            let mirrored = super::twin::filter_mirrorable_prefs(&self.settings_text());
            if self.twin.update_mirrored_prefs(&mirrored) {
                should_bump = true;
            }
        }
        if should_bump {
            self.bump_twin_generation();
        }
    }

    pub(super) fn bump_twin_generation(&mut self) {
        self.twin.bump();
        let persisted = self.twin.format_persisted();
        let _ = self.fs.replace(super::twin::TWIN_GEN_FILE, persisted.as_bytes(), 0);
    }

    #[inline(never)]
    fn sys_shield_summary(&self) -> String {
        let mut s = String::new();
        push_kv_list(&mut s, &[
            ("on=", self.shield.link as u64),
            (" linked=", self.sentinel.online() as u64),
            (" rules=", self.shield.active() as u64),
        ]);
        s.push_str(" frozen=");
        let mut any = false;
        for a in self.apps.iter().flatten().filter(|a| a.frozen.is_some()) {
            if any {
                s.push(',');
            }
            any = true;
            s.push_str(&a.name);
        }
        if !any {
            s.push('-');
        }
        push_kv_u(&mut s, " warnings=", self.sentinel.warnings as u64);
        s.push('\n');
        s
    }

    #[inline(never)]
    fn sys_status(&mut self, i: usize) -> String {
        let power = request(GET, POWER, 0);
        let volume = request(GET, VOLUME, 0);
        let mut s = String::new();
        push_kv_i(&mut s, "battery=", if power.op == OK { i64::from(power.value as i32) } else { -1 });
        push_kv_i(&mut s, " volume=", if volume.op == OK { i64::from(volume.value as i32) } else { -1 });
        push_kv_list(&mut s, &[
            (" headphones=", (volume.op == OK && volume.arg & AUDIO_HEADPHONES != 0) as u64),
            (" focused=", (self.focused && self.foreground == Some(i)) as u64),
            (" listening=", self.background_listener().is_some() as u64),
            (" paired=", self.agent_paired() as u64),
            (" emulator=", (!cfg!(any(moto_board, fogona_board))) as u64),
        ]);
        if cfg!(band_over_app) {
            s.push_str(" band=over");
        }
        #[cfg(fogona_usb_status)]
        push_kv_u(&mut s, " usb_phase=", u64::from(unsafe { (0x09b10000 as *const u32).read_volatile() }));
        s.push('\n');
        s
    }

    #[inline(never)]
    fn sys_volume(&self, line: &str, mut words: core::str::SplitWhitespace<'_>) -> String {
        let r = if line.split_whitespace().nth(1).is_some_and(|w| w == "up" || w == "down") {
            let step = if words.next() == Some("up") { VOLUME_UP } else { VOLUME_DOWN };
            request(EXECUTE, VOLUME, step)
        } else {
            let level = words.next().and_then(|w| w.parse::<u32>().ok()).unwrap_or(u32::MAX);
            request(EXECUTE, VOLUME, level)
        };
        if r.op == OK {
            let mut s = String::new();
            push_kv_u(&mut s, "volume=", u64::from(r.value));
            s.push('\n');
            s
        } else {
            String::from("error\n")
        }
    }

    #[inline(never)]
    fn sys_audio(&self, verb: &str, mut words: core::str::SplitWhitespace<'_>) -> String {
        match verb {
            "audio" => {
                let volume = request(GET, VOLUME, 0);
                let playback = request(GET, PLAYBACK, 0);
                let mic = request(GET, MICROPHONE, 0);
                if volume.op != OK {
                    return String::from("error no audio\n");
                }
                let f = volume.arg;
                let outcome = match playback.arg & PLAYBACK_OUTCOME {
                    PLAYBACK_PLAYED => "played",
                    PLAYBACK_STOPPED => "stopped",
                    PLAYBACK_NO_OUTPUT => "no-output",
                    _ => "ready",
                };
                let mode = match mic.arg & MIC_MODE {
                    MIC_LISTEN => "listen",
                    MIC_RECORD => "record",
                    _ => "off",
                };
                let mut s = String::new();
                push_kv_list(&mut s, &[
                    ("volume=", u64::from(volume.value)),
                    (" max=", u64::from(VOLUME_MAX)),
                    (" headphones=", (f & AUDIO_HEADPHONES != 0) as u64),
                    (" speaker=", (f & AUDIO_SPEAKER_OUT != 0) as u64),
                    (" headphone_out=", (f & AUDIO_HEADPHONE_OUT != 0) as u64),
                    (" mic=", (f & AUDIO_MIC != 0) as u64),
                ]);
                push_kv_str(&mut s, " playing=", if playback.op == OK { sound_name(playback.value) } else { "none" });
                push_kv_str(&mut s, " outcome=", outcome);
                push_kv_str(&mut s, " mic_mode=", mode);
                push_kv_list(&mut s, &[
                    (" mic_level=", if mic.op == OK { u64::from(mic.value) } else { 0 }),
                    (" recording_ms=", if mic.op == OK { u64::from((mic.arg >> 16) * 10) } else { 0 }),
                ]);
                s.push('\n');
                s
            }
            "sound" => {
                let sound = match words.next().unwrap_or("") {
                    "stop" => SOUND_STOP,
                    "click" => SOUND_CLICK,
                    "chime" => SOUND_CHIME,
                    "alert" => SOUND_ALERT,
                    "tone" => SOUND_TONE,
                    "recording" => SOUND_RECORDING,
                    _ => return String::from("error usage: sound stop|click|chime|alert|tone HZ MS|recording\n"),
                };
                let hz = words.next().and_then(|w| w.parse::<u32>().ok()).unwrap_or(440).min(0xffff);
                let ms = words.next().and_then(|w| w.parse::<u32>().ok()).unwrap_or(1500).min(0xffff);
                let arg = if sound == SOUND_TONE { hz | ms << 16 } else { 0 };
                ok_or_op(super::request_with(EXECUTE, PLAYBACK, sound, arg).op)
            }
            _ => {
                let mode = match words.next() {
                    Some("record") => MIC_RECORD,
                    Some("listen") => MIC_LISTEN,
                    Some("off") => MIC_OFF,
                    _ => return String::from("error usage: mic record|listen|off\n"),
                };
                ok_or_op(request(EXECUTE, MICROPHONE, mode).op)
            }
        }
    }

    #[inline(never)]
    pub(super) fn remove_installed(&mut self, name: &str, protect_image: bool) -> Result<(), &'static str> {
        if !self.store.writable() { return Err("app directory unavailable or incompatible; retry after restart"); }
        let installed = super::appstore::app_path(name);
        let has_image = self.fs.local().has_image_app(name);
        let has_store_entry = self.store.entries.iter().any(|e| e.name == name && !e.package);
        let image = protect_image && self.fs.stat(&installed).is_some() && !self.fs.from_layer(&installed) && !has_store_entry;
        let blocked_name = if protect_image {
            installed == super::appstore::INSTALLER
        } else {
            matches!(name, "python" | "agent" | "home" | "settings" | "store")
        };
        if blocked_name || (!has_store_entry && (has_image || image || self.book.reserved(name))) {
            return Err("a built-in app has that name");
        }
        if self.store.is_protected(name) {
            if has_image || self.book.reserved(name) { return Err("protected name belongs to the system image"); }
            self.reap_protected_owner(name);
            if !self.erase_protected_data(name) { return Err("could not durably erase protected app data"); }
            self.store.remove_erased_protected(self.fs.local_mut(), &mut super::data::AppWindow, name)?;
            self.finish_app_change(name, false);
        } else {
            self.reap_named(name);
            self.store.remove(self.fs.local_mut(), &mut super::data::AppWindow, name)?;
            self.finish_app_change(name, !(has_image || self.book.reserved(name)));
        }
        Ok(())
    }

    #[inline(never)]
    fn sys_install(&mut self, verb: &str, words: &mut core::str::SplitWhitespace<'_>) -> String {
        let Some(name) = words.next().filter(|n| super::appstore::valid_name(n)) else {
            return err_line(if verb == "install" { "usage: install NAME TITLE" } else { "usage: uninstall NAME" });
        };
        let title = join_words(words);
        let now = (self.clock(0) / 1_000_000_000) as u32;
        let _lowered = sys::Lowered::new();
        let res = if verb == "install" {
            let installed = super::appstore::app_path(name);
            let has_image = self.fs.local().has_image_app(name);
            let has_store_entry = self.store.entries.iter().any(|e| e.name == name && !e.package);
            let image = self.fs.stat(&installed).is_some() && !self.fs.from_layer(&installed) && !has_store_entry;
            if installed == super::appstore::INSTALLER || has_image || image || self.book.reserved(name) {
                return String::from("error a built-in app has that name\n");
            }
            self.store.install(self.fs.local_mut(), &mut super::data::AppWindow, name, &title, now).map(|(bytes, after_restart)| {
                self.reap_named(name);
                self.finish_app_change(name, false);
                let mut out = String::from("ok ");
                super::appstore::push_u64(&mut out, bytes as u64);
                if after_restart {
                    out.push_str(" after-restart");
                }
                out.push('\n');
                out
            })
        } else {
            self.remove_installed(name, true).map(|()| String::from("ok\n"))
        };
        match res {
            Ok(s) => {
                crate::log!("{} {}", verb, name);
                s
            }
            Err(e) => err_line(e),
        }
    }

    #[inline(never)]
    fn check_install_name(&self, name: &str, max_len: usize) -> Result<(), &'static str> {
        if !super::appstore::valid_name(name) || name.len() > max_len || !self.can_install_name(name) {
            return Err("invalid app details");
        }
        Ok(())
    }

    #[inline(never)]
    fn sys_install_app(&mut self, i: usize, words: &mut core::str::SplitWhitespace<'_>) -> Result<(), &'static str> {
        let first = words.next();
        if first.is_some_and(|w| w.starts_with('.')) && !self.is_trusted_installer(i) {
            return Err("not allowed");
        }
        let owner = self.apps[i].as_ref().map_or(String::new(), |a| a.owner.clone());
        if first == Some(".bundle-abort") {
            if let Some(name) = words.next() {
                self.cancel_protected_release(name);
                self.store.abort_bundle_upload(name);
            }
            let _ = self.fs.unlink(&chunk_path(&owner), false);
            return Ok(());
        }
        let now = (self.clock(0) / 1_000_000_000) as u32;
        let _lowered = sys::Lowered::new();
        match first {
            Some(".remove") => {
                let name = words
                    .next()
                    .filter(|n| super::appstore::valid_name(n) && words.next().is_none())
                    .ok_or("bad arguments")?;
                self.remove_installed(name, false)
            }
            Some(".bundle-chunk") => {
                let (Some(name), Some(off_s)) = (words.next(), words.next()) else {
                    return Err("bad arguments");
                };
                let offset = off_s.parse::<u32>().map_err(|_| "invalid offset")?;
                let title = join_words(words);
                self.check_install_name(name, super::appstore::NEW_NAME)?;
                if offset == 0 && invalid_title(&title) {
                    return Err("invalid app details");
                }
                let path = chunk_path(&owner);
                let data = self.fs.with(&path, |d| d.to_vec()).ok_or("chunk missing")?;
                let _ = self.fs.unlink(&path, false);
                if data.is_empty() || data.len() > (super::appstore::WINDOW_SECTORS as usize) * 512 {
                    return Err("bad chunk size");
                }
                self.store.push_bundle_chunk(self.fs.local_mut(), &mut super::data::AppWindow, name, &title, offset, &data, now)?;
                Ok(())
            }
            Some(".protected-end") => {
                // Only the boot-image Store may assert independently verified
                // publisher/release provenance. Other installers may not make
                // an unrelated executable a successor of a protected release.
                if !self.apps[i].as_ref().is_some_and(|app| app.path == super::STORE_APP
                    && !app.new_hash && !self.fs.from_layer(&app.path)) {
                    return Err("protected release requires the image Store");
                }
                let (Some(name), Some(len), Some(digest), Some(publisher), Some(repository), Some(release),
                     Some(version), Some(commit), Some(slots)) = (words.next(), words.next(), words.next(), words.next(), words.next(),
                        words.next(), words.next(), words.next(), words.next()) else { return Err("bad arguments"); };
                if words.next().is_some() || !self.can_install_name(name) { return Err("invalid app details"); }
                let total_len = len.parse::<u32>().map_err(|_| "invalid length")?;
                let digest = super::appstore::parse_hex32(digest).ok_or("bad download digest")?;
                let provenance = super::appstore::Provenance::parse(publisher, repository, release, version, commit, digest, slots)
                    .ok_or("invalid protected release details")?;
                let candidate = self.store.prepare_release(&mut super::data::AppWindow, name, total_len, provenance)?;
                self.protected_release_consent(i, &candidate)?;
                self.reap_protected_owner(name);
                self.store.commit_release(self.fs.local_mut(), &mut super::data::AppWindow, candidate, now)?;
                self.finish_app_change(name, false);
                Ok(())
            }
            Some(".protected-confirm") => {
                let name = words.next().filter(|n| super::appstore::valid_name(n) && words.next().is_none()).ok_or("bad arguments")?;
                let candidate = self.confirmed_protected_release(i, name)?;
                self.reap_protected_owner(name);
                self.store.commit_release(self.fs.local_mut(), &mut super::data::AppWindow, candidate, now)?;
                self.finish_app_change(name, false);
                Ok(())
            }
            Some(".bundle-end") => {
                let (Some(name), Some(len_s), Some(digest)) = (words.next(), words.next(), words.next()) else {
                    return Err("bad arguments");
                };
                let total_len = len_s.parse::<u32>().map_err(|_| "invalid length")?;
                let expected = super::appstore::parse_hex32(digest).ok_or("bad download digest")?;
                if !self.can_install_name(name) {
                    return Err("invalid app details");
                }
                self.store.push_bundle_finish_verified(self.fs.local_mut(), &mut super::data::AppWindow, name, total_len, expected, now)?;
                self.reap_named(name);
                self.finish_app_change(name, false);
                Ok(())
            }
            _ => {
                let replace = first == Some(".update");
                let (Some(name), Some(digest)) = (if replace { words.next() } else { first }, words.next()) else {
                    return Err("missing download details");
                };
                let title = join_words(words);
                self.check_install_name(name, super::appstore::NEW_NAME)?;
                if invalid_title(&title) {
                    return Err("invalid app details");
                }
                let changed = if replace {
                    self.store.update_app(self.fs.local_mut(), &mut super::data::AppWindow, name, &title, digest, now)?
                } else {
                    self.store.add_app(self.fs.local_mut(), &mut super::data::AppWindow, name, &title, digest, now)?
                };
                if changed {
                    if replace {
                        self.reap_named(name);
                    }
                    self.finish_app_change(name, false);
                } else if !replace {
                    self.apps_changed();
                }
                Ok(())
            }
        }
    }
}
