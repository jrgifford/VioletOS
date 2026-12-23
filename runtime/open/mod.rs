//! Open Runtime ("Runtime v2"): runs unmodified Linux ARM EABI programs on
//! seL4. Each app is an seL4 address space whose threads have this process as
//! their fault handler. A Linux `svc #0` is an unknown syscall to seL4, so it
//! arrives here as a fault message; the reply carries the result. Page faults
//! map memory on demand. Built-in apps keep using Runtime, which knows this
//! process as client 9 (OPEN_APPS).
pub mod abi;
#[cfg(target_os = "none")]
mod credential_runtime;
#[cfg(target_arch = "aarch64")]
pub mod abi64;
/// What differs between AArch32 and AArch64 (runtime/arch), pure code.
#[path = "../arch/mod.rs"]
pub mod arch;
pub mod contain;
pub mod appstore;
pub mod bundle;
pub mod cmsg;
// /data and its write-back to Storage: on AArch64 in the file bridge
// (component 29, services/files), which datalink.rs asks; on AArch32 here.
#[cfg_attr(target_arch = "aarch64", path = "datalink.rs")]
pub mod data;
#[cfg(any(moto_board, fogona_board))]
pub mod display;
pub mod device;
mod usb_serial;
pub mod gpu;
/// Open apps' PCM streams mixed into Audio's ring.
pub mod pcmmix;
pub mod flip;
mod app_motion;
/// One frame of an app's movement, drawn (device.rs `render_motion`).
mod motion_draw;
pub mod haptic;
mod location;
pub mod frames;
pub mod fs;
pub mod fileops;
/// The files apps see by path (fs.rs here, /data in the file bridge on AArch64).
pub mod vfs;
pub use vfs::{Files, Who};
// The Bluetooth controller's HCI and the host: on AArch64 in the Bluetooth
// service (component 23, services/bluetooth), which btremote.rs asks under
// hci.rs's and btlink.rs's names; on AArch32 here.
#[cfg(not(target_arch = "aarch64"))]
pub mod hci;
/// The Bluetooth host (services/bluetooth) and its place in the runtime.
#[cfg(not(target_arch = "aarch64"))]
pub mod bluetooth;
#[cfg(not(target_arch = "aarch64"))]
pub mod btlink;
#[cfg(target_arch = "aarch64")]
pub mod btremote;
#[cfg(target_arch = "aarch64")]
pub use btremote::{btlink, hci};
pub mod heap;
pub mod inflate;
pub mod iov;
pub mod names;
// Open apps' sockets and the resolver: on AArch64 in the network bridge
// (component 28, services/net), which netlink.rs asks; on AArch32 here.
#[cfg_attr(target_arch = "aarch64", path = "netlink.rs")]
pub mod net;
pub mod loopback;
pub mod sockaddr;
pub mod slots;
pub mod scanout;
pub mod sender;
pub mod sockets;
pub mod sort;
pub mod touch;
pub mod shm_ring;
pub mod shm;
pub mod sysui;
pub mod mic_policy;
pub mod trusted_ui;
mod snapshot;
pub mod policy;
pub mod manifest;
pub mod shield;
// scorer.rs and scorer_model.rs are built into the Sentinel (system/sentinel/), not here.
pub mod guard;
#[path = "../../services/sentinel/mod.rs"]
pub mod sentinel;
/// SHA-256 (BearSSL's, through the Sentinel's binding), for appstore.rs.
pub fn sha256(data: &[u8]) -> [u8; 32] {
    sentinel::sha256(data)
}
pub mod pool;
pub mod cores;
pub mod lifecycle;
pub mod meter;
pub mod waitset;
pub mod vma;
pub mod signal;
pub mod entropy;
pub mod resume;
/// App memory is the process manager's (component 27, system/procmgr):
/// memory.rs asks it, under the names procmgr.rs gave the same calls.
#[path = "memory.rs"]
pub mod memory;
pub mod elf;
pub use memory as procmgr;
pub mod syscall;
pub mod sys;
pub mod wifi;
pub mod powerctl;
pub mod sntp;
pub mod timesync;
pub mod tz;
pub mod update;
pub mod hotswap;
pub mod overlay;
pub mod twin;
pub mod lock;
pub mod power;

use crate::protocol::*;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;
use policy::{Action, AppId};
use shield::{EventKind, ShieldPolicy, TelemetryEvent};
use memory::Pool;
use pool::Kernel;
use procmgr::Space;
use sys::Object;

/// Apps the socket and name quotas are kept for (slots.rs floors, Radio's
/// name questions; tools/test_net_layout.py checks they add up). An app is
/// its owner, however many processes it runs.
pub const QUOTA_APPS: usize = 12;
/// The app table: the most processes that may run at once on any board. How
/// many actually may is `Runtime::app_limit`, set at boot from the kernel
/// memory slices that fit and what the pool holds (lifecycle::app_limit).
/// Fault badges are app << 12. The Moto G Play has up to 32 (the process
/// manager's SLOTS; 32 x 4 MiB slices across PM_SLOT_KERNEL + KERNEL2..4):
/// a browser alone runs eleven to fifteen processes, leaving plenty of room
/// for Home, Agent, and background apps simultaneously.
pub const MAX_APPS: usize = memory::proto::SLOTS;
// `frozen_seen` packs one bit per app slot into a u32.
const _: () = assert!(MAX_APPS <= 32);
/// `wake`'s result for a thread in Wait::Page: an empty answer to its
/// fault (no system call result is this).
pub const PAGE_RESUME: i32 = i32::MIN;
/// Pages one more app behind the front is budgeted in the pool: its two
/// screen buffers and 2 MiB, for `app_limit`.
const PER_APP_PAGES: usize = 2 * device::BUFFER_BYTES / sys::PAGE + 2 * sys::MIB_PAGES;
/// The Home app: started at boot and shown whenever no other app is in front.
pub const HOME_APP: &str = "/apps/home";
/// The built-in Store app, allowed to update/uninstall Store-installed apps.
pub const STORE_APP: &str = "/apps/store";

const APP_CNODE_BITS: u32 = 8;
/// Pages of the pool kept for the runtime's own heap.
const HEAP_PAGES: usize = sys::HEAP_PAGES; // 48 MiB: the runtime, pushed apps and file data (pages.rs)

pub struct Log;
impl Log {
    fn page() -> *mut u32 {
        sys::LOG_PAGE as *mut u32
    }
    pub fn init() {
        unsafe {
            Self::page().add(1).write_volatile(0);
            Self::page().write_volatile(0x474f4c4f); // "OLOG"
        }
        shm::early_init();
    }
    /// One line of the log (the `log!` macro), with its prefix.
    #[inline(never)]
    pub fn line(args: core::fmt::Arguments) {
        Self::write(alloc::format!("[open] {}\n", args).as_bytes());
    }
    /// Append to the ring: word 0 magic, word 1 bytes written in total, data from byte 8.
    pub fn write(bytes: &[u8]) {
        const SIZE: u32 = 4096 - 8;
        unsafe {
            let head = Self::page().add(1).read_volatile();
            let data = (sys::LOG_PAGE + 8) as *mut u8;
            for (i, b) in bytes.iter().enumerate() {
                data.add(((head + i as u32) % SIZE) as usize).write_volatile(*b);
            }
            core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
            Self::page().add(1).write_volatile(head.wrapping_add(bytes.len() as u32));
        }
        shm::write_log(bytes);
    }
}
#[macro_export]
macro_rules! log {
    // One call per line logged; the text is put together in `Log::line`.
    ($($arg:tt)*) => {
        $crate::process::Log::line(format_args!($($arg)*))
    };
}

#[derive(Clone)]
/// (Every app address a wait keeps is whole: vma::Va.)
pub enum Wait {
    Futex { app: usize, addr: vma::Va },
    Sleep,
    Poll { fds: Vec<(i32, i16)>, ptr: vma::Va, time64: bool },
    Epoll { epfd: i32, events: vma::Va, max: u32 },
    Read { fd: i32, buf: vma::Va, len: u32 },
    /// recvfrom/recvmsg: a read whose source address goes to `name`
    /// (`name_len`: the address of its length).
    RecvFrom { fd: i32, buf: vma::Va, len: u32, name: vma::Va, name_len: vma::Va },
    /// recvmsg: run again whole when bytes come, so the descriptors queued
    /// with them and msg_controllen are answered too (sockets.rs `message_call`).
    RecvMsg { fd: i32, msg: vma::Va, flags: u32 },
    /// A blocking accept/accept4 on a listening socket (sockets.rs).
    Accept { fd: i32, addr: vma::Va, len: vma::Va, flags: u32 },
    /// A blocking write to /dev/violet/audio waiting for room in the ring.
    Audio { fd: i32, buf: vma::Va, len: u32 },
    /// A blocking connect, or a send waiting for room in the socket's ring.
    Connect { fd: i32 },
    Send { fd: i32, buf: vma::Va, len: u32 },
    /// Held by a Violet Shield freeze; answered with EACCES when the app thaws.
    Frozen,
    /// A call that finished while its app was frozen (lifecycle or Shield):
    /// answered with `result` once the app runs again (`wake`).
    Held { result: i32 },
    /// fsync, fdatasync or sync: until the write-back has its scope on the
    /// volume and committed (data.rs `fsync`), which the loop carries on
    /// between other calls.
    Sync { id: u32 },
    /// A present waiting for the panel to scan past its rows (scanout.rs);
    /// answers the write with `result`.
    Present { result: i32 },
    /// SCREEN_IOC_WAIT_VSYNC: until a frame after `after` starts; VsyncInfo to `ptr`.
    Vsync { after: u64, ptr: vma::Va },
    /// An open or socket that needs the user's answer to the consent prompt
    /// up for it (trusted_ui.rs `pending`): run again once it is answered
    /// or withdrawn, when policy has the answer.
    Consent { cap: policy::Cap },
    /// sched_yield: answered 0 at the end of this pass of the serve loop,
    /// after every call already waiting for it (at once when there are
    /// none), never interrupted. A thread spinning on it waits its turn
    /// instead of taking one round trip of the loop after another.
    Yield,
    /// A page fault waiting for its page's fill, which Storage reads while
    /// the loop serves on (memory.rs pagein.rs): answered (`PAGE_RESUME`)
    /// when it lands or fails, and the thread faults again. Never
    /// interrupted, never timed out.
    Page,
    /// For a signal or a child (Thread.sig.waiting says which: pause,
    /// sigsuspend, sigtimedwait, wait4, a vfork parent); only syscall.rs
    /// wakes it. A timeout (sigtimedwait) answers EAGAIN.
    Signal,
}

/// The outcome of the Shield check at the choke point.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Gate {
    Allow,
    Deny,
    /// The app was frozen; the calling thread waits until it thaws.
    Frozen,
    /// The app was ended.
    Killed,
}

pub struct Frozen {
    pub until_ns: u64,
    pub shield_id: u32,
    /// Threads this freeze suspended (the rest were already blocked in a call).
    pub suspended: Vec<usize>,
}

/// Bytes an app has sent on a connection, reported as SOCK_TX.
pub struct TxStat {
    pub pid: u32,
    pub index: usize,
    pub host: String,
    pub port: u16,
    pub pending: u32,
    pub reported: u64,
    pub last_ns: u64,
}

pub struct Thread {
    pub tid: u32,
    pub tcb: u32,
    pub reply: Option<u32>,
    pub wait: Option<Wait>,
    pub deadline: Option<u64>,
    /// The fault message to answer with when it wakes: r0..r7 and FaultIP.
    pub saved: [u32; 9],
    /// set_tid_address / CLONE_CHILD_CLEARTID: an app address, or 0.
    pub clear_tid: vma::Va,
    pub alive: bool,
    pub slot: u32,
    /// Its scheduling context (MCS), or 0.
    pub sc: u32,
    /// Its signal mask, pending signals and alternate stack (signal.rs).
    pub sig: signal::Thread<syscall::Vfork>,
}

pub type FileRef = Rc<RefCell<device::OpenFile>>;

pub struct App {
    /// Started behind Home so that its first open is as quick as the next (`warm_tick`), and
    /// not yet opened: Home does not count it as running.
    pub warm: bool,
    pub pid: u32,
    pub name: String,
    pub path: String,
    pub space: Space,
    pub cnode: u32,
    pub threads: Vec<Thread>,
    pub fds: Vec<Option<FileRef>>,
    pub cwd: String,
    pub events: alloc::collections::VecDeque<abi::InputEvent>,
    pub surface: Option<device::Surface>,
    pub exit_code: Option<i32>,
    /// SHA-256 of the program file (the script, for interpreted programs).
    pub digest: [u8; 32],
    /// Not part of the boot image (written or pushed since boot).
    pub new_hash: bool,
    /// Violet Shield: the app this program belongs to (shield.rs `owner_of`).
    pub owner: String,
    pub frozen: Option<Frozen>,
    /// When it was last in front (ns), to close the least recently used first.
    pub used_ns: u64,
    /// Foreground, visible, cached or frozen (lifecycle.rs).
    pub life: lifecycle::Life,
    /// Signal actions, the parent and children, timers (signal.rs).
    pub sig: signal::Proc<syscall::CloseOnExec>,
    /// Opted into multi-touch slot events (`MT_DOWN`/`MOVE`/`UP`) via /dev/violet/sys.
    pub multitouch: bool,
}

/// Room the pool keeps for the app in front: a launch closes background apps
/// until this much is free (32 MiB).
const RESERVE_PAGES: usize = 32 * sys::MIB_PAGES;

pub struct Runtime {
    pub k: Kernel,
    pub pool: Pool,
    pub fs: Files,
    /// Installed apps kept on disk (appstore.rs).
    pub store: appstore::Store,
    pub apps: [Option<App>; MAX_APPS],
    untypeds: Vec<u32>,
    /// The capability policy: the image's manifests and the user's answers (manifest.rs).
    pub book: manifest::Book,
    /// Runtime has put this process in front.
    pub focused: bool,
    /// The app on screen while focused; None shows the app list.
    pub foreground: Option<usize>,
    /// The running Home app, if /apps/home exists.
    pub home: Option<usize>,
    home_tried: bool,
    pub shell: device::Shell,
    next_pid: u32,
    /// The random generator behind getrandom, AT_RANDOM and app layouts.
    pub entropy: entropy::Drbg,
    contact: Option<u32>,
    last_poll: u64,
    /// Loop statistics, logged every 30 s while apps run.
    pub stats: Stats,
    /// The loop's costs since the last `loop` command (meter.rs).
    pub meter: meter::Meter,
    /// Which waiting threads a pass looks at (waitset.rs).
    pub waits: waitset::WaitSet,
    /// The apps frozen when the waits were last looked at (a change looks at all of them).
    frozen_seen: u32,
    usb_serial: u32,
    #[cfg(all(qemu_board, target_arch = "aarch64"))]
    resume_gen: u32,
    /// Audio is installed, so its PCM ring is mapped at 0x09100000.
    pub audio: bool,
    /// The Camera service's page and frames are mapped.
    pub camera: bool,
    /// The isolated Fingerprint service's state/command pages are mapped.
    pub fp: bool,
    fp_touch_seen: u32,
    pub net: net::Net,
    pub shield: ShieldPolicy,
    pub scorer: guard::ScoreLink,
    pub sentinel: sentinel::Sentinel,
    pub last_touch_ns: u64,
    /// When `warm_tick` looks next, and the apps it could not start.
    warm_next: u64,
    warm_failed: Vec<String>,
    /// When the last USB install block was taken (`usb_installs`): the
    /// runtime then polls every millisecond, so the next block is not held
    /// up by the 16 or 50 ms poll.
    pub usb_install_ns: u64,
    pub tx_stats: Vec<Option<TxStat>>,
    last_sentinel: u64,
    /// The "wifi" commands' running Radio requests.
    pub wifi: wifi::Wifi,
    location: location::Location,
    /// Present cost, input-to-frame latency and touch polling (frames.rs).
    pub frames: frames::Frames,
    /// The agent's finger in progress (frames.rs Gesture).
    pub gesture: Option<frames::Gesture>,
    /// The panel's scan line and frame count (scanout.rs).
    pub beam: scanout::Beam,
    /// Reports Touch reads on its interrupt (touch.rs, handset).
    pub ring: touch::Ring,
    /// The app whose threads run in the foreground tier (MCS), as last applied.
    tiered: Option<usize>,
    /// How many apps may run at once (at most MAX_APPS; see lifecycle::app_limit).
    pub app_limit: usize,
    /// Memory pressure and the apps closed for memory (lifecycle.rs).
    pub life: lifecycle::Book,
    /// The power key: screen off and on, the power sheet (power.rs).
    pub power: power::Power,
    /// QEMU-only unified shared-memory ring state (zero-sized elsewhere).
    pub shm: shm::Shm,
    /// Ephemeral RAM-only shared keys (e.g. `agent.*` live UI IPC) so high-frequency
    /// updates never thrash UFS flash storage.
    screen_access: snapshot::ScreenAccess,
    pub ephemeral_settings: alloc::collections::BTreeMap<String, String>,
    pub hotswap: hotswap::State,
    pub overlay: overlay::State,
    pub twin: twin::TwinState,
    /// Last time `poll_runtime` kicked idle `/data` write-back (`last_flush_ns`)
    /// and polled `GET FOCUS` (`last_focus_ns`), plus the lock state sent.
    last_flush_ns: u64,
    last_focus_ns: u64,
    focus_locked_sent: bool,
}

/// A request to Runtime, waiting for its ticket like the app SDK does.
pub fn request(op: u32, key: u32, value: u32) -> Message {
    request_with(op, key, value, 0)
}
/// As `request`, with the argument word (a tone's pitch and length).
pub fn request_with(op: u32, key: u32, value: u32, arg: u32) -> Message {
    // Only Power / power-key operations share Power's lane and need `key_settle`.
    if matches!(key, POWER | POWER_KEY) {
        key_settle();
    }
    let r = Message::new(op, key, value).with_arg(arg).call(sys::SLOT_RUNTIME);
    if r.op != OK {
        return Message::error(r.op);
    }
    loop {
        let p = Message::new(POLL, 0, r.value).call(sys::SLOT_RUNTIME);
        if p.op != BUSY {
            return p;
        }
        sys::pause();
    }
}

// The power key's question to Power, out on Runtime's lane (power.rs
// `power_tick`): its ticket while Power has not answered, then the answer
// until the next pass takes it. The serve loop is the only thread.
static mut KEY_TICKET: Option<u32> = None;
static mut KEY_ANSWER: Option<Message> = None;

/// Ask Power for the power key without waiting (the ticket is kept).
fn key_ask() -> Result<(), u32> {
    key_settle();
    let r = Message::new(GET, POWER_KEY, 0).call(sys::SLOT_RUNTIME);
    if r.op != OK {
        return Err(r.op);
    }
    unsafe { KEY_TICKET = Some(r.value) };
    Ok(())
}
/// Whether the question is still out.
fn key_pending() -> bool {
    unsafe { (*core::ptr::addr_of!(KEY_TICKET)).is_some() }
}
/// The answer, once Power gave it (asked once a pass: no waiting).
fn key_answer() -> Option<Message> {
    if let Some(a) = unsafe { (*core::ptr::addr_of_mut!(KEY_ANSWER)).take() } {
        return Some(a);
    }
    let ticket = unsafe { *core::ptr::addr_of!(KEY_TICKET) }?;
    let p = Message::new(POLL, 0, ticket).call(sys::SLOT_RUNTIME);
    if p.op == BUSY {
        return None;
    }
    unsafe { KEY_TICKET = None };
    Some(p)
}
/// Wait for the question still out, if any, and keep its answer for the
/// next pass: before any other request takes Power's lane.
fn key_settle() {
    let Some(ticket) = (unsafe { (*core::ptr::addr_of_mut!(KEY_TICKET)).take() }) else { return };
    let p = loop {
        let p = Message::new(POLL, 0, ticket).call(sys::SLOT_RUNTIME);
        if p.op != BUSY {
            break p;
        }
        sys::pause();
    };
    unsafe { KEY_ANSWER = Some(p) };
}

fn badge(app: usize, thread: usize) -> u32 {
    sender::fault_badge(app, thread)
}

impl Runtime {
    fn new() -> Result<Runtime, i32> {
        let mut k = Kernel::new();
        // The process manager holds the pool, the apps' page directories and
        // kernel memory (system/procmgr). Its first answer maps this
        // process's heap (the pool's first pages, at POOL_VA) and says how
        // many app slots its kernel memory holds; app slots are named by
        // number from here on (`untypeds`). The fault endpoint app threads
        // report to is the supervisor's, in SLOT_FAULT_EP.
        let boot = memory::boot().map_err(|e| { log!("no process manager (error {})", e); e })?;
        unsafe { heap::HEAP.add(sys::POOL_VA, boot.heap_pages * sys::PAGE) };
        let mut pool = Pool { total: boot.total, app_pages: boot.app_pages };
        log!("memory: the process manager holds the pool ({} MiB for apps, {} app slots); this process sees its heap and the screen surfaces only", boot.app_pages / sys::MIB_PAGES, boot.slots);
        #[cfg(target_arch = "aarch64")]
        log!("net: the network bridge (component 28) answers (online {}); it holds the socket pages and the resolver, this process maps neither", net::Net::new(true).online());
        // Emulator test images only (cfg net_fault_probe): the bridge faults
        // on a request, the supervisor starts it alone again, this call gets
        // EIO and the next is answered (services/net/process.rs).
        #[cfg(all(target_arch = "aarch64", net_fault_probe))]
        {
            let (got, online) = net::probe_fault();
            log!("net: a fault in the network bridge (probe) restarted it alone: the request got {}, then online {}", got, online);
        }
        #[cfg(target_arch = "aarch64")]
        match btlink::boot() {
            Some(on) => log!("bluetooth: the Bluetooth service (component 23) answers (controller {}); it holds the HCI pages, the host and the bonds, this process maps none of them", if on { "on" } else { "off" }),
            None => log!("bluetooth: the Bluetooth service (component 23) does not answer"),
        }
        // Emulator test images only (cfg bt_fault_probe): the same for the
        // Bluetooth service (services/bluetooth/process.rs).
        #[cfg(all(target_arch = "aarch64", bt_fault_probe))]
        {
            let (got, answered) = btlink::probe_fault();
            log!("bluetooth: a fault in the Bluetooth service (probe) restarted it alone: the request got {}, then {}", got, if answered { "answered" } else { "silent" });
        }
        // 64 KiB of this process's own kernel memory for Reply objects (MCS).
        k.replies = k.object(sys::SLOT_KERNEL, Object::Untyped, 16).unwrap_or(0);
        let untypeds: Vec<u32> = (0..boot.slots.min(MAX_APPS) as u32).collect();
        if untypeds.is_empty() {
            log!("no kernel memory for apps");
            return Err(-1);
        }
        let mut image: &'static [u8] =
            unsafe { core::slice::from_raw_parts(sys::INITFS as *const u8, sys::INITFS_BYTES) };
        // The handset's image is compressed: "VGZ1", the gzip length, the gzip.
        if &image[..4] == b"VGZ1" {
            let packed_len = u32::from_le_bytes(image[4..8].try_into().unwrap()) as usize;
            let packed = &image[8..(8 + packed_len).min(image.len())];
            let size = inflate::gzip_size(packed).unwrap_or(0);
            let pages = (size + sys::PAGE - 1) / sys::PAGE;
            let base = memory::image(pages);
            if base.is_some() {
                pool.app_pages -= pages;
            }
            let Some(base) = base else {
                log!("no room to unpack the {} byte file system image", size);
                return Err(-1);
            };
            let dest = unsafe { core::slice::from_raw_parts_mut(base as *mut u8, size) };
            let start = sys::now_ns();
            match inflate::gunzip(packed, dest) {
                Ok(n) => {
                    log!("unpacked the file system image: {} KiB in {} ms", n >> 10, (sys::now_ns() - start) / 1_000_000);
                    image = &dest[..n];
                }
                Err(e) => {
                    log!("file system image: {}", e);
                    image = &[];
                }
            }
        }
        // The pages apps may map (system/procmgr/frames.rs): the pool less
        // the heaps below and the unpacked image above. Until this, none.
        memory::seal();
        let base_os_digest = sentinel::sha256(image);
        let mut fs = Files::new(image);
        // The volume is encrypted (services/storage/mount.rs): its key first.
        // A passcode locks the phone before anything is shown, and /data and
        // the installed apps stay closed until it is typed (`open_data`).
        let mut entropy = sys::entropy_boot();
        // This boot's open of the volume (with its random bytes: a first boot
        // makes it here), then Display, which owns the passcode, reads the
        // key block too and locks if one is set (trusted_ui.rs).
        let _ = data::unlock(&mut entropy);
        // What the bridge and Runtime answer, not what they should: the
        // bridge's start count (0 if it never answered the unlock), and
        // Runtime's answer to this process for Storage's lane and its
        // private files (DENIED, 1, while the bridge runs).
        #[cfg(target_arch = "aarch64")]
        log!(
            "files: the file bridge (component 29) answers (start {}); Runtime refuses this process Storage's lane ({}) and files ({})",
            data::starts(),
            request(GET, APPSTORE, 0).op,
            request(GET, FILE_LIST, 0).op
        );
        // The surfaces are device memory nobody cleared: black before
        // anything shows, drawn into the one Display does not show (after a
        // restart of this process it may still show the other).
        scanout::ask();
        device::fill(0, 0, device::WIDTH, device::HEIGHT, 0xfff6_f5f1);
        trusted_ui::boot();
        let store = if trusted_ui::opened() {
            data::load(&mut fs);
            // Emulator test images only (cfg files_fault_probe): the file
            // bridge faults on a request, the supervisor starts it alone
            // again, this call gets EIO and /data is read into it again.
            #[cfg(all(target_arch = "aarch64", files_fault_probe))]
            {
                let got = data::probe_fault();
                log!("files: a fault in the file bridge (probe) restarted it alone: the request got {}, then {} restart, /data kept {}", got, data::restarts(), data::kept());
            }
            btlink::data_ready();
            let store = appstore::Store::load(fs.local_mut(), &mut data::AppWindow);
            for (src, dst) in [("/data/.twin-home", appstore::TITLES), ("/data/.twin-manifests", manifest::MANIFESTS)] {
                if let Some(bytes) = fs.with(src, |d| d.to_vec()).filter(|d| !d.is_empty()) {
                    if let Some(f) = fs.writable(dst, true, true, 0) {
                        *f = bytes;
                    }
                }
            }
            store
        } else {
            log!("/data: closed until the passcode is typed");
            appstore::Store::default()
        };
        let book = manifest::Book::load(&mut fs);
        let app_limit = lifecycle::app_limit(MAX_APPS, untypeds.len(), pool.app_pages, RESERVE_PAGES, PER_APP_PAGES).max(1);
        log!("apps: up to {} at once ({} kernel slices, {} MiB of pool for apps)", app_limit, untypeds.len(), pool.app_pages / sys::MIB_PAGES);
        // Sealed files' pages kept after their apps exit: an eighth of the
        // apps' pool at most (the process manager's page cache holds a quarter).
        memory::pagein::set_limit((pool.app_pages / 8) as u64);
        Ok(Runtime {
            app_limit,
            life: lifecycle::Book::default(),
            k,
            pool,
            fs,
            store,
            apps: core::array::from_fn(|_| None),
            home: None,
            home_tried: false,
            untypeds,
            book,
            focused: false,
            foreground: None,
            shell: device::Shell::default(),
            next_pid: 100,
            entropy,
            contact: None,
            last_poll: 0,
            stats: Stats::default(),
            meter: meter::Meter { current: meter::OTHER, ..Default::default() },
            waits: waitset::WaitSet::default(),
            frozen_seen: 0,
            #[cfg(all(qemu_board, target_arch = "aarch64"))]
            resume_gen: 0,
            audio: false,
            camera: false,
            fp: false,
            fp_touch_seen: 0,
            // Radio (handset) or the emulator's host relay serves the socket
            // pages (on AArch64 to the network bridge, which this asks).
            net: net::Net::new(true),
            shield: ShieldPolicy::new(),
            scorer: guard::ScoreLink::default(),
            sentinel: {
                let mut id = [0u8; 16];
                let (a, b) = (sys::counter() ^ 0x5bd1e995, sys::counter().rotate_left(17) ^ 0x9e3779b97f4a7c15);
                id[..8].copy_from_slice(&a.to_le_bytes());
                id[8..].copy_from_slice(&b.to_le_bytes());
                sentinel::Sentinel::new(crate::companion_key::COMPANION_KEY, id)
            },
            last_touch_ns: 0,
            warm_next: 0,
            warm_failed: Vec::new(),
            usb_install_ns: 0,
            tx_stats: (0..net::SLOTS).map(|_| None).collect(),
            last_sentinel: 0,
            screen_access: snapshot::ScreenAccess::default(),
            ephemeral_settings: alloc::collections::BTreeMap::new(),
            hotswap: hotswap::State::new(),
            overlay: overlay::State::new(base_os_digest),
            twin: twin::TwinState::new(),
            wifi: wifi::Wifi::default(),
            location: location::Location::default(),
            frames: frames::Frames::default(),
            gesture: None,
            beam: scanout::Beam::default(),
            ring: touch::Ring::default(),
            tiered: None,
            power: power::Power::default(),
            shm: shm::Shm::new(),
            // Requests made before this boot are not repeated.
            usb_serial: if cfg!(moto_board) { unsafe { (0x0900_1000 as *const u32).read_volatile() } } else { 0 },
            last_flush_ns: 0,
            last_focus_ns: 0,
            focus_locked_sent: false,
        })
    }

    /// The passcode opened the volume after boot: /data, the installed apps
    /// and the answers kept in /data come in now, before Home starts.
    pub fn open_data(&mut self) {
        let listed = data::load(&mut self.fs);
        btlink::data_ready();
        self.store = appstore::Store::load(self.fs.local_mut(), &mut data::AppWindow);
        self.book = manifest::Book::load(&mut self.fs);
        self.overlay_load();
        self.twin_load();
        // Restore persisted Phone Twin `/apps/.home` and `/apps/.manifests` metadata from `/data`
        // after `Store::load` so QEMU Preview boots directly with exact mirrored tile order & casing.
        for (src, dst) in [("/data/.twin-home", appstore::TITLES), ("/data/.twin-manifests", manifest::MANIFESTS)] {
            if let Some(bytes) = self.fs.with(src, |d| d.to_vec()).filter(|d| !d.is_empty()) {
                if let Some(f) = self.fs.writable(dst, true, true, 0) {
                    *f = bytes;
                }
            }
        }
        // The Shield's mode is read from /data again (guard.rs).
        self.shield.loaded = false;
        trusted_ui::drop_top_set();
        if !listed {
            log!("/data: not read whole; nothing is written back this run");
        }
    }

    pub fn next_pid_bump(&mut self) -> u32 {
        self.next_pid += 1;
        self.next_pid - 1
    }

    /// 64 bits from the random generator (entropy.rs), for the runtime's own
    /// use. Zero if it was never seeded: then no app runs (see `start`).
    pub fn next_random(&mut self) -> u64 {
        let mut b = [0u8; 8];
        self.entropy.fill(&mut b);
        u64::from_le_bytes(b)
    }

    /// Was app `i` started from `path` (an /apps/NAME a tap or "open"
    /// names)? An installed bundle's app runs as its entrypoint (`launch`).
    pub fn started_from(&self, i: usize, path: &str) -> bool {
        self.apps[i].as_ref().is_some_and(|a| self.fs.local().started_from(&a.path, path))
    }
    /// The /apps/NAME a program running as `path` was started from (fs.rs).
    pub fn started_as<'a>(&self, path: &'a str) -> &'a str {
        self.fs.local().started_as(path)
    }

    /// Start Home's applications behind it, one at a time while nothing else happens, so that
    /// the first open of each is as quick as the next (a cold start drew its first frame after
    /// a quarter to half a second, and the opening waited for it). Only while Home is in front,
    /// untouched for a second and a half, with no movement; one at a time, 0.4 s apart; only
    /// into a free slot with another left over and room to spare in the pool: nothing is
    /// closed for it. Such an app is not "running" for Home until it is opened.
    fn warm_tick(&mut self, now: u64) {
        /// Home's own applications (the Faceplate ones); a browser or a test is not warmed.
        /// In the order they are warmed: the most used first (there are not slots for all).
        const WARM: [&str; 14] = ["settings", "notes", "music", "locomo", "recorder", "store", "calculator", "compass", "maps", "health", "chess", "pixels", "missions", "myviolet"];
        if now < self.warm_next {
            return;
        }
        self.warm_next = now + 400_000_000;
        let Some(h) = self.home else { return };
        if self.foreground != Some(h) || !self.focused || self.shell_moving() || trusted_ui::covers() {
            return;
        }
        #[cfg(all(qemu_board, target_arch = "aarch64"))]
        if self.hotswap.ready && self.hotswap.is_hot(now) {
            return;
        }
        if now.saturating_sub(self.last_touch_ns) < 1_500_000_000 || self.apps[h].as_ref().is_none_or(|a| a.surface.as_ref().is_none_or(|s| !s.has_frame)) {
            return;
        }
        let limit = self.app_limit.min(self.untypeds.len());
        if self.apps[..limit].iter().filter(|a| a.is_none()).count() < 2 || self.pool.available() < 4 * RESERVE_PAGES {
            return;
        }
        let running: Vec<String> = self.apps.iter().flatten().map(|a| String::from(self.started_as(&a.path))).collect();
        let entries = self.app_entries();
        let next = WARM.iter().map(|name| alloc::format!("/apps/{}", name)).find(|p| {
            entries.contains(p) && !running.iter().any(|r| r == p) && !self.warm_failed.contains(p)
        });
        let Some(path) = next else { return };
        match self.launch(&path, &[], None) {
            Ok(i) => {
                if let Some(app) = self.apps[i].as_mut() {
                    app.warm = true;
                }
                log!("warmed {} behind Home", path);
            }
            Err(e) => {
                log!("could not warm {}: {}", path, e);
                self.warm_failed.push(path);
            }
        }
    }

    /// Fast synchronous validation before starting a cold `open` animation so invalid or
    /// missing paths still return `"error ..."` immediately without blocking on SHA-256 or
    /// bundle loading.
    pub(super) fn can_launch(&self, path: &str) -> Result<(), String> {
        let st = self.fs.stat(path).ok_or_else(|| {
            let name = path.strip_prefix("/apps/").and_then(|n| n.split('/').next()).unwrap_or("");
            match self.store.checking(name) {
                Some(pct) => alloc::format!("{} is still being checked after the restart ({}% done)", path, pct),
                None => alloc::format!("{} not found", path),
            }
        })?;
        let mut program = String::from(path);
        if st.mode & fs::S_IFMT == fs::S_IFDIR {
            if let Some(ep) = self.fs.local().resolve_app_entry(path) {
                program = String::from(ep);
            } else {
                for main in ["main", "main.py"] {
                    let p = alloc::format!("{}/{}", path, main);
                    if self.fs.stat(&p).is_some() {
                        program = p;
                        break;
                    }
                }
            }
        }
        let via = self.bundle_via_loader(&program);
        if via.is_some() {
            if self.fs.contents(procmgr::elf::LOADER).is_none() {
                return Err(alloc::format!("{} not found", procmgr::elf::LOADER));
            }
        } else if let Some(image) = self.fs.contents(&program) {
            if image.starts_with(b"#!") {
                let line_end = image.iter().position(|&b| b == b'\n').unwrap_or(image.len());
                let line = core::str::from_utf8(&image[2..line_end]).map_err(|_| String::from("bad #! line"))?;
                let interp = line.split_whitespace().next().ok_or_else(|| String::from("empty #! line"))?;
                if self.fs.contents(interp).is_none() && self.fs.local().bundle_file(interp).is_none() {
                    return Err(alloc::format!("{} not found", interp));
                }
            } else if program.ends_with(".py") && self.fs.contents("/bin/python3").is_none() {
                return Err(String::from("/bin/python3 not found"));
            }
        } else if self.fs.local().bundle_file(&program).is_none() {
            return Err(String::from("not a file"));
        }
        if self.app_limit.min(self.untypeds.len()) == 0 {
            return Err(String::from("too many apps running"));
        }
        Ok(())
    }

    /// Whether `path` (with content digest `digest`) is an active,
    /// `VHSP`-authenticated dev hot-swap binary on AArch64 QEMU. Always
    /// false on physical handsets and 32-bit builds.
    pub(crate) fn is_hotswap_authentic(&self, path: &str, digest: &[u8; 32]) -> bool {
        #[cfg(all(qemu_board, target_arch = "aarch64"))]
        {
            return self.hotswap.is_authentic(path, digest);
        }
        #[cfg(not(all(qemu_board, target_arch = "aarch64")))]
        {
            let _ = (path, digest);
            false
        }
    }

    /// Whether `path` (with content digest `digest`) is an active,
    /// P-256-verified personal `/apps/*` overlay.
    pub(crate) fn is_overlay_authentic(&self, path: &str, digest: &[u8; 32]) -> bool {
        self.overlay.is_authentic(path, digest)
    }

    /// Whether `path` (with content digest `digest`) is backed by an
    /// authenticated runtime layer (either QEMU VHSP hotswap or a signed
    /// personal `/apps/*` overlay) and therefore keeps `Origin::Image` trust.
    pub(crate) fn is_authentic_layer(&self, path: &str, digest: &[u8; 32]) -> bool {
        self.is_hotswap_authentic(path, digest) || self.is_overlay_authentic(path, digest)
    }

    #[cfg(not(all(qemu_board, target_arch = "aarch64")))]
    #[inline(always)]
    pub fn hotswap_init_boot(&mut self) {}
    #[cfg(not(all(qemu_board, target_arch = "aarch64")))]
    #[inline(always)]
    pub fn hotswap_on_warm_restart(&mut self) {}
    #[cfg(not(all(qemu_board, target_arch = "aarch64")))]
    #[inline(always)]
    pub fn hotswap_has_request(&self) -> bool { false }
    #[cfg(not(all(qemu_board, target_arch = "aarch64")))]
    #[inline(always)]
    pub fn hotswap_poll(&mut self, _now_ns: u64) {}
    #[cfg(not(all(qemu_board, target_arch = "aarch64")))]
    #[inline(always)]
    pub(crate) fn on_hotswap_present(&mut self, _i: usize, _buf_idx: u32) -> Option<abi::PresentRect> { None }
    #[cfg(not(all(qemu_board, target_arch = "aarch64")))]
    #[inline(always)]
    pub(crate) fn on_hotswap_flushed(&mut self, _i: usize) {}
    #[cfg(not(all(qemu_board, target_arch = "aarch64")))]
    #[inline(always)]
    pub(crate) fn on_hotswap_reaped(&mut self, _slot: usize, _path: &str, _pid: u32, _exit_code: Option<i32>, _was_home: bool, _was_front: bool) {}

    pub(super) fn holds_exclusive_hw(&self, i: usize) -> bool {
        self.apps.get(i).and_then(|a| a.as_ref()).is_some_and(|a| {
            a.fds.iter().flatten().any(|f| {
                matches!(
                    f.borrow().kind,
                    device::Kind::Mic { revoked: false, .. }
                        | device::Kind::Audio { .. }
                        | device::Kind::Camera { .. }
                        | device::Kind::Hci { .. }
                        | device::Kind::Bluetooth { .. }
                )
            })
        })
    }

    /// Start a program from the file system. Scripts name their interpreter
    /// on a "#!" line; a ".py" file without one runs under /bin/python3.
    pub fn launch(&mut self, path: &str, args: &[String], caller: Option<usize>) -> Result<usize, String> {
        self.launch_with_preset(path, args, caller, None, None)
    }

    pub(super) fn launch_with_pid(&mut self, path: &str, args: &[String], caller: Option<usize>, preset_pid: Option<u32>) -> Result<usize, String> {
        self.launch_with_preset(path, args, caller, preset_pid, None)
    }

    pub(super) fn launch_with_preset(
        &mut self,
        path: &str,
        args: &[String],
        caller: Option<usize>,
        preset_pid: Option<u32>,
        preset_digest: Option<[u8; 32]>,
    ) -> Result<usize, String> {
        // Loading a program can take a while; Audio and Radio keep running.
        let _lowered = sys::Lowered::new();
        let began = sys::now_ns();
        let st = self.fs.stat(path).ok_or_else(|| {
            let name = path.strip_prefix("/apps/").and_then(|n| n.split('/').next()).unwrap_or("");
            match self.store.checking(name) {
                Some(pct) => alloc::format!("{} is still being checked after the restart ({}% done)", path, pct),
                None => alloc::format!("{} not found", path),
            }
        })?;
        let mut program = String::from(path);
        let mut argv: Vec<String> = Vec::new();
        // What the app runs as (App::path: /proc/self/exe, so musl's $ORIGIN):
        // an installed bundle's entrypoint, /apps/NAME/bin/..., not its folder.
        let mut app_path = String::from(path);
        if st.mode & fs::S_IFMT == fs::S_IFDIR {
            if let Some(ep) = self.fs.local().resolve_app_entry(path) {
                program = String::from(ep);
                app_path = program.clone();
            } else {
                for main in ["main", "main.py"] {
                    let p = alloc::format!("{}/{}", path, main);
                    if self.fs.stat(&p).is_some() {
                        program = p;
                        break;
                    }
                }
            }
        }
        // A bundle's dynamic program: the loader maps it (syscall.rs bundle_via_loader).
        let via = self.bundle_via_loader(&program);
        let owned_first: Option<Vec<u8>> = if via.is_some() || self.fs.contents(&program).is_some() {
            None
        } else if let Some(b) = self.fs.local().bundle_file(&program) {
            appstore::read_bundle_slice(&mut data::AppWindow, b, 0, b.len as usize)
        } else {
            None
        };
        let image = match owned_first.as_deref() {
            Some(bytes) => bytes,
            None if via.is_some() => &[][..],
            None => self.fs.contents(&program).ok_or("not a file")?,
        };
        let digest = via.or(preset_digest).unwrap_or_else(|| sentinel::sha256(image));
        let authentic = self.is_authentic_layer(&program, &digest);
        let new_hash = !authentic && (self.fs.from_layer(&program) || owned_first.is_some() || via.is_some());
        let owner = self.shield_owner(path, &digest, caller); // Violet Shield
        let measured = program.clone();
        if via.is_some() {
            let loader = String::from(procmgr::elf::LOADER);
            argv.push(loader.clone());
            argv.push(String::from("--argv0"));
            argv.push(program.clone());
            argv.push(program.clone());
            program = loader;
        } else if image.starts_with(b"#!") {
            let line_end = image.iter().position(|&b| b == b'\n').unwrap_or(image.len());
            let line = core::str::from_utf8(&image[2..line_end]).map_err(|_| "bad #! line")?;
            let mut words = line.split_whitespace();
            let interp = String::from(words.next().ok_or("empty #! line")?);
            argv.push(interp.clone());
            argv.extend(words.map(String::from));
            argv.push(program.clone());
            program = interp;
        } else if program.ends_with(".py") {
            argv.push(String::from("/bin/python3"));
            argv.push(program.clone());
            program = String::from("/bin/python3");
        } else {
            argv.push(program.clone());
        }
        argv.extend(args.iter().cloned());
        let owned_exec: Option<Vec<u8>> = if program == measured && owned_first.is_some() {
            owned_first
        } else if self.fs.contents(&program).is_some() {
            None
        } else if let Some(b) = self.fs.local().bundle_file(&program) {
            appstore::read_bundle_slice(&mut data::AppWindow, b, 0, b.len as usize)
        } else {
            None
        };
        let image_slice = match owned_exec.as_deref() {
            Some(bytes) => bytes,
            None => self.fs.contents(&program).ok_or_else(|| alloc::format!("{} not found", program))?,
        };
        // The image is either part of the file system or `owned_exec`, both of which outlive the load below.
        let image: &'static [u8] = unsafe { core::slice::from_raw_parts(image_slice.as_ptr(), image_slice.len()) };

        // A new foreground app needs both an app slot and room for its startup.
        // Separate RAM pressure from app-slot pressure so full slots with ample
        // pool RAM never wipe the sealed-file page cache or claim "low memory".
        let limit = self.app_limit.min(self.untypeds.len());
        while self.pool.available() < RESERVE_PAGES && self.reclaim(caller) {}
        while self.apps[..limit].iter().all(Option::is_some) && self.reclaim_for_slot(caller) {}
        let index = self.apps[..limit].iter().position(|a| a.is_none()).ok_or("too many apps running")?;
        // AT_RANDOM and a random address-space layout; without a seeded
        // generator nothing starts, rather than start predictably.
        let mut drawn = [0u8; 40];
        if !self.entropy.fill(&mut drawn) && !(sys::entropy_collect(&mut self.entropy) && self.entropy.fill(&mut drawn)) {
            return Err(String::from("no entropy to start an app"));
        }
        let mut random = [0u8; 16];
        random.copy_from_slice(&drawn[..16]);
        // AArch64 apps: vma::Layout64, the 47-bit layout above 4 GiB.
        let layout = procmgr::Layout::native_random(&drawn[16..]);
        let untyped = self.untypeds[index];
        let k = &mut self.k;
        // A new address space with its CNode, one app's share of the pool at
        // most (the process manager's `Space::cap`).
        let mut space = Space::new(k, untyped).map_err(|e| alloc::format!("address space: {}", e))?;
        let cnode = 0;
        let name = String::from(path.rsplit('/').next().unwrap_or(path));
        let cwd = String::from(match path.rfind('/') {
            Some(0) | None => "/",
            Some(i) => &path[..i],
        });
        let env: Vec<String> = [
            "HOME=/data",
            "PATH=/bin",
            "TMPDIR=/tmp",
            "LANG=C.UTF-8",
            "TERM=dumb",
            "PYTHONHOME=/",
            "PYTHONDONTWRITEBYTECODE=1",
            "PYTHONUNBUFFERED=1",
            "GODEBUG=asyncpreemptoff=1",
            "VIOLET=1",
        ]
        .iter()
        .map(|s| String::from(*s))
        .collect();
        // A dynamically linked program: musl's loader, as the system image has it.
        // (Never a copy an app wrote there: syscall.rs `loader`.)
        let interp = procmgr::interp(image).filter(|l| !self.fs.from_layer(l)).and_then(|l| self.fs.contents(l));
        let loaded = match procmgr::load(&mut space, k, &mut self.pool, image, interp, &argv, &env, random, layout) {
            Ok(l) => l,
            Err(e) => {
                self.release_objects(index, core::mem::take(&mut space.object_slots));
                return Err(alloc::format!("{}: {}", program, e));
            }
        };
        // ARM-mode trampolines: `ldr pc, [pc, #-4]` then the target, per thread.
        // The app has the page read-execute; the runtime writes it through its own mapping.
        space.add(layout.stubs, layout.stubs + procmgr::WINDOW, procmgr::PROT_READ | procmgr::PROT_EXEC);
        // AArch64: the A64 signal gate, at the end of the same page (abi64.rs).
        #[cfg(target_arch = "aarch64")]
        let gate = abi64::install_gate(&mut space, k, &mut self.pool);
        #[cfg(not(target_arch = "aarch64"))]
        let gate = true;
        let Some(_) = space.resolve(k, &mut self.pool, layout.stubs).filter(|_| gate) else {
            self.release_objects(index, core::mem::take(&mut space.object_slots));
            return Err(String::from("out of memory"));
        };
        let pid = preset_pid.unwrap_or_else(|| {
            let p = self.next_pid;
            self.next_pid += 1;
            p
        });
        let mut app = App {
            pid,
            name,
            path: app_path,
            space,
            cnode,
            threads: Vec::new(),
            fds: Vec::new(),
            cwd,
            events: Default::default(),
            surface: None,
            exit_code: None,
            digest,
            new_hash,
            owner,
            frozen: None,
            used_ns: sys::now_ns(),
            life: Default::default(),
            sig: signal::Proc::new(0),
            warm: false,
            multitouch: false,
        };
        for _ in 0..3 {
            app.fds.push(Some(Rc::new(RefCell::new(device::OpenFile::new(device::Kind::Log, 2)))));
        }
        self.apps[index] = Some(app);
        #[cfg(not(target_arch = "aarch64"))]
        let started = match (u32::try_from(loaded.sp), u32::try_from(loaded.entry)) {
            (Ok(sp), Ok(entry)) => self.spawn(index, pid, sys::Regs { sp, ..Default::default() }, entry),
            _ => Err(-22),
        };
        #[cfg(target_arch = "aarch64")]
        let started = self.spawn64(index, pid, arch::NATIVE.start_context(loaded.entry, loaded.sp, 0, 0));
        if let Err(e) = started {
            self.reap(index);
            return Err(alloc::format!("thread: {}", e));
        }
        log!("started {} as pid {} in {} ms ({} KiB free)", program, pid, (sys::now_ns() - began) / 1_000_000, self.pool.available() * sys::PAGE_KIB);
        let app_name = self.apps[index].as_ref().unwrap().name.clone();
        self.sentinel.note_exec(pid, &app_name, &digest);
        let _ = measured;
        let line = argv.join(" ");
        match self.gate(index, &Action::SpawnApp { path: &line }) {
            Gate::Deny | Gate::Killed => {
                if let Some(app) = self.apps[index].as_mut() {
                    app.exit_code = Some(126);
                }
                self.reap(index);
                return Err(String::from("blocked by Violet Shield"));
            }
            _ => {}
        }
        Ok(index)
    }

    /// Create a thread in app `index` that starts at `target` (bit 0 selects
    /// Thumb) with `regs`. seL4 clears the Thumb bit in a written CPSR, so the
    /// thread starts at its ARM-mode trampoline, which jumps there.
    pub fn spawn(&mut self, index: usize, tid: u32, mut regs: sys::Regs, target: u32) -> Result<usize, i32> {
        if vma::WIDE {
            return Err(-22); // the AArch32 register form: spawn64
        }
        let tier = self.tier_of(index);
        let app = self.apps[index].as_mut().unwrap();
        // A thread that ended (exit, a vfork child after execve) leaves its
        // slot, TCB and fault endpoint for the next: posix_spawn makes and
        // ends one each time, and slots and kernel memory are never freed.
        let reuse = app.threads.iter().position(|t| !t.alive && t.reply.is_none());
        let slot = reuse.unwrap_or(app.threads.len());
        let tier = sys::tier_thread(tier, slot);
        // The app's CNode holds one badged fault endpoint per thread.
        if slot >= (1 << APP_CNODE_BITS) - 2 {
            return Err(-11);
        }
        let k = &mut self.k;
        if let Some(s) = reuse {
            let (tcb, sc) = (app.threads[s].tcb, app.threads[s].sc);
            if sys::mcs() || sys::cores() > 1 {
                sys::tcb_schedule(tcb, sc, 0, tier)?;
            }
            let stub = app.space.stub(k, &mut self.pool, slot, target).and_then(|s| u32::try_from(s).ok()).ok_or(-12)?;
            (regs.pc, regs.cpsr) = (stub, 0x10);
            let t = &mut app.threads[s];
            (t.tid, t.wait, t.deadline, t.saved, t.clear_tid, t.alive) = (tid, None, None, [0; 9], 0, true);
            t.sig = signal::Thread::new(0);
            sys::tcb_write(tcb, true, &regs)?;
            return Ok(slot);
        }
        // The process manager makes the thread in the app's kernel memory,
        // its fault endpoint badged in the app's CNode, and gives this
        // process a copy (MCS: and of its scheduling context).
        let (tcb, sc) = app.space.thread(k, slot, badge(index, slot), sys::mcs())?;
        if sys::mcs() {
            let fault = k.slot();
            sys::mint_into(sys::SLOT_CNODE, fault, sys::CNODE_BITS, sys::SLOT_FAULT_EP, badge(index, slot), memory::proto::FAULT_EP_RIGHTS)?;
            let r = sys::tcb_schedule(tcb, sc, fault, tier);
            sys::delete(fault);
            k.release(fault);
            r?;
        } else if sys::cores() > 1 {
            // Without MCS: just the core.
            sys::tcb_schedule(tcb, 0, 0, tier)?;
        }
        // The trampoline page is looked up each time, never through a kept
        // address: no thread starts if the runtime's page is not there.
        let stub = app.space.stub(k, &mut self.pool, slot, target).and_then(|s| u32::try_from(s).ok()).ok_or(-12)?;
        regs.pc = stub;
        regs.cpsr = 0x10;
        app.threads.push(Thread {
            tid,
            tcb,
            reply: None,
            wait: None,
            deadline: None,
            saved: [0; 9],
            clear_tid: 0,
            alive: true,
            slot: slot as u32,
            sc,
            sig: signal::Thread::new(0),
        });
        sys::tcb_write(tcb, true, &regs)?;
        Ok(slot)
    }

    /// AArch64: create a thread in app `index` that starts with context `c`
    /// (its pc, sp, x0 and tpidr_el0 set). A64 code needs no trampoline: the
    /// kernel starts it where the context says. The slot, kernel objects and
    /// scheduling are `spawn`'s.
    #[cfg(target_arch = "aarch64")]
    pub fn spawn64(&mut self, index: usize, tid: u32, c: arch::Context) -> Result<usize, i32> {
        let tier = self.tier_of(index);
        let app = self.apps[index].as_mut().unwrap();
        let reuse = app.threads.iter().position(|t| !t.alive && t.reply.is_none());
        let slot = reuse.unwrap_or(app.threads.len());
        let tier = sys::tier_thread(tier, slot);
        if slot >= (1 << APP_CNODE_BITS) - 2 {
            return Err(-11);
        }
        let k = &mut self.k;
        let tcb = if let Some(s) = reuse {
            let tcb = app.threads[s].tcb;
            if sys::cores() > 1 {
                sys::tcb_schedule(tcb, 0, 0, tier)?;
            }
            let t = &mut app.threads[s];
            (t.tid, t.wait, t.deadline, t.saved, t.clear_tid, t.alive) = (tid, None, None, [0; 9], 0, true);
            t.sig = signal::Thread::new(0);
            tcb
        } else {
            let (tcb, _) = app.space.thread(k, slot, badge(index, slot), false)?;
            // (The AArch64 kernel is built without MCS: kernel/sel4/aarch64.)
            if sys::cores() > 1 {
                sys::tcb_schedule(tcb, 0, 0, tier)?;
            }
            app.threads.push(Thread {
                tid,
                tcb,
                reply: None,
                wait: None,
                deadline: None,
                saved: [0; 9],
                clear_tid: 0,
                alive: true,
                slot: slot as u32,
                sc: 0,
                sig: signal::Thread::new(0),
            });
            tcb
        };
        if let Err(e) = sys::tcb_write_context(tcb, true, &c) {
            app.threads[slot].alive = false;
            return Err(e);
        }
        Ok(slot)
    }

    fn release_objects(&mut self, index: usize, slots: Vec<u32>) {
        // The process manager revokes the app's kernel memory, which deletes
        // every object made from it (this process's copies of its threads
        // too), and takes back its pages and screen surface.
        memory::drop_slot(index);
        for slot in slots {
            self.k.release(slot);
        }
    }

    /// Free pool pages for a pending allocation. Drop cached file pages before
    /// closing an app, even if a large allocation exceeds the usual reserve.
    fn reclaim(&mut self, caller: Option<usize>) -> bool {
        if memory::pagein::release_all() > 0 {
            return true;
        }
        self.update_pressure(sys::now_ns());
        let Some(v) = self.victim(caller, 3) else { return false };
        self.close_for_memory(v, "low memory");
        true
    }

    /// Free an app slot while preserving cached pages. The lifecycle policy
    /// prefers frozen and cached apps over visible ones.
    fn reclaim_for_slot(&mut self, caller: Option<usize>) -> bool {
        let Some(v) = self.victim(caller, 3) else { return false };
        self.close_for_memory(v, "app slot limit");
        true
    }

    /// An app slot for a new process of app `caller`, the app in front:
    /// close one app behind it (never one of its own, Home or the agent:
    /// `candidates`), frozen or cached ones first.
    pub(crate) fn reclaim_slot(&mut self, caller: usize) -> bool {
        if self.pool.available() < RESERVE_PAGES {
            self.update_pressure(sys::now_ns());
        }
        let Some(v) = self.victim(Some(caller), 3) else { return false };
        self.close_for_memory(v, "the app in front needed its slot");
        true
    }

    /// Tear an app down: its threads stop and its memory returns to the pool.
    pub fn reap(&mut self, index: usize) {
        // The programs an installed bundle's program started from its own
        // bundle (a browser's network, GPU and render processes) end with
        // it, as an app's processes do: an orphan the lifecycle freezes in
        // the background could never see its connection close and exit.
        let helpers: Vec<usize> = match self.apps[index].as_ref() {
            Some(a) if a.new_hash && a.path.starts_with(&alloc::format!("/apps/{}/", a.owner)) => {
                let (pid, bundle) = (a.pid, alloc::format!("/apps/{}/", a.owner));
                (0..MAX_APPS)
                    .filter(|&j| j != index && self.apps[j].as_ref().is_some_and(|c| c.sig.ppid == pid && c.owner == a.owner && c.path.starts_with(&bundle)))
                    .collect()
            }
            _ => Vec::new(),
        };
        let meta = self.apps[index].as_ref().map(|a| {
            (
                a.path.clone(),
                a.pid,
                a.exit_code,
                self.home == Some(index),
                self.foreground == Some(index),
            )
        });
        let Some(mut app) = self.apps[index].take() else { return };
        // Its descriptors close with it: their peers' waits may end.
        self.waits.full();
        let began = sys::now_ns();
        // Its parent learns its wait status (syscall.rs, processes).
        self.proc_ended(&app);
        // Close its descriptors before checking whether another mic reader stays
        // active, so an exiting background listener cannot leave MIC_KEEP_ASLEEP set.
        let had_mic = app.fds.iter().flatten().any(|f| matches!(f.borrow().kind, device::Kind::Mic { .. }));
        app.fds.clear();
        net::vpn_release(app.pid);
        if had_mic {
            self.sync_mic_keep_asleep();
        }
        // Its wake lock, if it held one, ends with it.
        powerctl::app_gone(app.pid);
        // Any screen share or prompt bound to this process ends with it.
        if trusted_ui::screen_share_app_gone(app.pid) {
            let _ = self.fs.unlink("/tmp/.agent-screen", false);
        }
        if !app.new_hash && app.path == appstore::INSTALLER {
            trusted_ui::call(snapshot::process_ended(app.pid));
            let _ = self.fs.unlink(snapshot::PATH, false);
        }
        // The resolver forgets the names it resolved (names.rs).
        self.net.forget(app.pid);
        for t in &app.threads {
            if t.alive {
                sys::tcb_suspend(t.tcb);
            }
            if let Some(r) = t.reply {
                sys::delete(r);
                self.k.release(r);
            }
        }
        // Its page directory goes first (with its kernel objects), so giving
        // back each page costs no page-table walk or TLB flush of its own.
        // `release_objects` (`DROP`) already destroyed the space and freed its
        // pages/surfaces in `procmgr`, so no separate `DESTROY` IPC is needed.
        self.release_objects(index, core::mem::take(&mut app.space.object_slots));
        // (Its screen pages went back with the slot: release_objects.)
        app.surface = None;
        log!("{} (pid {}) exited with status {} ({} ms to end)", app.name, app.pid, app.exit_code.unwrap_or(-1), (sys::now_ns() - began) / 1_000_000);
        if self.home == Some(index) {
            self.home = None;
        }
        if app.frozen.is_some() {
            self.sentinel.frozen_apps = self.sentinel.frozen_apps.saturating_sub(1);
        }
        let status = alloc::format!("status {}", app.exit_code.unwrap_or(-1));
        let ev = TelemetryEvent::new(sys::now_ns(), AppId(app.pid), EventKind::Exit, 0, status.as_bytes());
        self.shield.ring.emit(ev);
        if self.foreground == Some(index) {
            self.foreground = None;
            let now = sys::now_ns();
            let skip_shell = meta.as_ref().is_some_and(|(p, pid, ec, _, _)| {
                let hotswap_rb = !self.hotswap.suppress_reap
                    && self.hotswap.should_rollback_on_reap(p, *pid, *ec, now);
                let overlay_rb = !self.overlay.suppress_reap
                    && (self.overlay.pending.as_ref().is_some_and(|x| x.path == *p && x.new_pid == *pid)
                        || self.overlay.probation.as_ref().is_some_and(|x| x.path == *p && x.pid == *pid && now < x.until_ns));
                (hotswap_rb || overlay_rb) && p == HOME_APP
            });
            if !skip_shell {
                self.show_home();
            }
        }
        for j in helpers {
            if let Some(c) = self.apps[j].as_mut() {
                c.exit_code.get_or_insert(137);
                self.reap(j);
            }
        }
        if let Some((path, pid, exit_code, was_home, was_front)) = meta {
            self.on_hotswap_reaped(index, &path, pid, exit_code, was_home, was_front);
            self.on_overlay_reaped(&path, pid, exit_code, was_home, was_front);
        }
    }

    /// Answer a waiting thread and let it run again.
    /// While its app is frozen (lifecycle or Shield) the answer is held
    /// (Wait::Held) and given when it thaws: a frozen app runs no code.
    pub fn wake(&mut self, index: usize, slot: usize, result: i32) {
        let Some(app) = self.apps[index].as_mut() else { return };
        let held = lifecycle::held(app.frozen.is_some(), &app.life);
        let t = &mut app.threads[slot];
        if held && t.reply.is_some() {
            t.wait = Some(Wait::Held { result });
            t.deadline = None;
            self.file_wait(index, slot);
            return;
        }
        let Some(reply) = t.reply.take() else { return };
        t.wait = None;
        t.deadline = None;
        if result == PAGE_RESUME {
            // A fault (Wait::Page): an empty answer runs the thread again at the access.
            sys::send(reply, &[]);
            return self.k.reply_done(reply);
        }
        let mut mrs = t.saved;
        if result == trusted_ui::RESTART {
            // Back onto the svc (saved[8] is past it: 4 bytes in ARM, 2 in Thumb): the call runs again as made.
            let thumb = sys::tcb_read(t.tcb).is_ok_and(|r| signal::thumb(r.cpsr));
            mrs[8] = mrs[8].wrapping_sub(if thumb { 2 } else { 4 });
        } else {
            mrs[0] = result as u32;
        }
        sys::send(reply, &mrs);
        self.k.reply_done(reply);
    }

    fn handle_fault(&mut self, r: sys::Received) {
        let Some((index, slot)) = sender::fault_sender(r.badge) else { return };
        if index >= MAX_APPS || self.apps[index].as_ref().map_or(true, |a| slot >= a.threads.len()) {
            return;
        }
        // A fault in the runtime from here on closes this app only (contain.rs);
        // the callers say when the work is over.
        contain::STATE.serve(index);
        // A message the kernel cannot have sent (sender.rs): the app sent it
        // itself, naming a thread that ended or waits in a saved call.
        let t = &self.apps[index].as_ref().unwrap().threads[slot];
        if let Some(why) = sender::forged(t.alive, t.reply.is_some()) {
            let app = self.apps[index].as_mut().unwrap();
            log!("{} (pid {}): a message of its own on its fault endpoint, as {}: closed", app.name, app.pid, why);
            app.exit_code = Some(132);
            return self.reap(index);
        }
        // Test images only (built with VIOLET_TEST_FAULT=1, never a release):
        // system call 0xffa17 makes the runtime fault while it serves the
        // caller, by a panic (r0 = 0) or a write to the unmapped page at 0.
        #[cfg(open_fault_probe)]
        if r.label == sys::FAULT_UNKNOWN_SYSCALL && r.mrs[7] == 0xf_fa17 {
            if r.mrs[0] == 0 {
                panic!("fault probe");
            }
            unsafe { ((r.mrs[0] & 0xffc) as usize as *mut u32).write_volatile(0) };
        }
        match r.label {
            #[cfg(target_arch = "aarch64")]
            sys::FAULT_UNKNOWN_SYSCALL => {
                if let Some(mrs) = self.enter64(index, &r) {
                    self.syscall(index, slot, &mrs);
                    self.sync_twin_dirty();
                }
            }
            #[cfg(not(target_arch = "aarch64"))]
            sys::FAULT_UNKNOWN_SYSCALL => {
                self.syscall(index, slot, &r.mrs);
                self.sync_twin_dirty();
            }
            sys::FAULT_VM => {
                #[cfg(target_arch = "aarch64")]
                let (pc, addr) = (sys::wide()[0], arch::enter64::fault_address(sys::wide()[1]));
                #[cfg(not(target_arch = "aarch64"))]
                let (pc, addr) = (r.mrs[0], vma::Va::from(r.mrs[1]));
                // Read, write or instruction fetch: the region must allow it (vma.rs).
                let access = vma::access(r.mrs[2], r.mrs[3]);
                let waiter = memory::pagein::Waiter { app: index, pid: self.apps[index].as_ref().unwrap().pid, slot };
                // Developer trace ("@sys trace NAME faults").
                let traced = self.apps[index].as_ref().is_some_and(|a| syscall::tracing_faults(&a.path));
                let (t0, file) = if traced { (sys::now_ns(), self.apps[index].as_ref().unwrap().space.file_at(addr).is_some()) } else { (0, false) };
                let mut resolved = match self.apps[index].as_mut().unwrap().space.fault_or_wait(addr, access, Some(waiter)) {
                    Some(done) => done,
                    // A sealed bundle's page on its way from Storage: this
                    // thread waits for it (Wait::Page), the loop serves on.
                    None if self.park_fault(index, slot) => {
                        if traced {
                            syscall::trace_fault(waiter.pid, addr as u64, access, "wait", sys::now_ns() - t0);
                        }
                        return;
                    }
                    None => self.apps[index].as_mut().unwrap().space.fault(&mut self.k, &mut self.pool, addr, access),
                };
                if traced {
                    syscall::trace_fault(waiter.pid, addr as u64, access, if file { "file" } else { "anon" }, sys::now_ns() - t0);
                }
                // Out of pages: the page cache kept for apps that ran
                // (memory.rs pagein.rs) goes first; then close an app that
                // matters less and try again. The app in front, Home or the
                // agent may close any app behind; another app only frozen
                // and cached ones, then itself (lifecycle.rs `fault_victim`).
                let valid = self.apps[index].as_ref().unwrap().space.find(addr).is_some_and(|v| access.allowed(v.prot));
                if !resolved && valid && self.pool.available() == 0 && memory::pagein::release_all() > 0 {
                    resolved = self.apps[index].as_mut().unwrap().space.fault(&mut self.k, &mut self.pool, addr, access);
                }
                if !resolved && valid && self.pool.available() == 0 {
                    self.update_pressure(sys::now_ns());
                }
                while !resolved && valid && self.pool.available() == 0 {
                    match self.fault_victim_for(index) {
                        Some(v) if v != index => self.close_for_memory(v, "low memory"),
                        _ => break,
                    }
                    resolved = self.apps[index].as_mut().unwrap().space.fault(&mut self.k, &mut self.pool, addr, access);
                }
                // Any fault a region allows that still has no page ran out
                // of memory (the pool, its family's cap: pool.rs `app_cap`,
                // kernel memory or slots): out of memory, never a bad access
                // (procmgr.rs `starved`).
                if !resolved && valid && !self.apps[index].as_ref().unwrap().space.holds(addr) {
                    return self.close_for_memory(index, "out of memory");
                }
                if resolved {
                    sys::reply(&[]);
                    // A fault that waited while its app froze: the thread stays put until it thaws.
                    if self.apps[index].as_ref().is_some_and(|a| a.frozen.is_none() && a.life.state == lifecycle::State::Frozen) {
                        self.hold_thread(index, slot);
                    }
                } else if self.fault_signal(index, slot, r.label, addr, Some(access), r.mrs[3]) {
                    // A SIGSEGV handler runs (syscall.rs, signals).
                } else {
                    let app = self.apps[index].as_mut().unwrap();
                    let (pages, tables) = app.space.usage();
                    log!("{} (pid {}): bad memory access ({:?}) at {:#x}, pc {:#x} ({} KiB free; it held {} KiB in {} tables)", app.name, app.pid, access, addr, pc, self.pool.available() * sys::PAGE_KIB, pages * sys::PAGE_KIB, tables);
                    app.exit_code = Some(139);
                    self.reap(index);
                }
            }
            // An undefined instruction: SIGILL, to a handler if there is one.
            sys::FAULT_USER_EXCEPTION if self.fault_signal(index, slot, r.label, vma::Va::from(r.mrs[0]), None, 0) => {}
            _ => {
                let app = self.apps[index].as_mut().unwrap();
                log!("{} (pid {}): fault {} at pc {:#x}", app.name, app.pid, r.label, r.mrs[0]);
                app.exit_code = Some(132);
                self.reap(index);
            }
        }
    }

    /// Thread `slot` of app `i` waits for its page's fill (Wait::Page), its
    /// fault's answer kept. False if the answer could not be kept: the fault
    /// is then served at once.
    fn park_fault(&mut self, i: usize, slot: usize) -> bool {
        let reply = self.k.slot();
        if sys::save_caller(reply).is_err() || (sys::mcs() && self.k.refill_reply().is_err()) {
            self.k.release(reply);
            return false;
        }
        let t = &mut self.apps[i].as_mut().unwrap().threads[slot];
        t.reply = Some(reply);
        t.wait = Some(Wait::Page);
        t.deadline = None;
        true
    }

    /// Fills of sealed bundle pages that landed (or failed) since the last
    /// pass (memory.rs pagein.rs): each thread that waited for one, if it
    /// still does (its app may have ended, its slot gone to another), runs
    /// again and faults again, served from the filled pages.
    fn page_ins(&mut self) {
        for w in memory::pagein::poll() {
            let waiting = self.apps[w.app].as_ref().is_some_and(|a| a.pid == w.pid && a.threads.get(w.slot).is_some_and(|t| matches!(t.wait, Some(Wait::Page))));
            if waiting {
                contain::STATE.serve(w.app);
                self.wake(w.app, w.slot, PAGE_RESUME);
                contain::STATE.done();
            }
        }
        // The check of a large bundle found at start (appstore.rs): a window
        // of it at a time through the same queue, after any fill.
        if self.store.verifying() {
            if let Some(got) = memory::pagein::raw_take() {
                self.store.verify_feed(self.fs.local_mut(), &mut data::AppWindow, got.as_deref());
            }
            if !memory::pagein::raw_busy() {
                if let Some((first, count)) = self.store.verify_next() {
                    memory::pagein::raw_send(first, count);
                }
            }
        }
    }

    /// Wake threads whose wait finished or timed out.
    fn check_waiters(&mut self) {
        let now = sys::now_ns();
        // An app frozen or thawed since the last look: its waits were not
        // followed meanwhile, so look at every one (waitset.rs).
        let frozen = (0..MAX_APPS).fold(0u32, |m, i| {
            m | (self.apps[i].as_ref().is_some_and(|a| a.frozen.is_some() || a.life.state == lifecycle::State::Frozen) as u32) << i
        });
        if frozen != self.frozen_seen {
            self.frozen_seen = frozen;
            self.waits.full();
        }
        let due: Vec<waitset::Who> = match self.waits.due(now) {
            waitset::Due::Some(v) => v,
            waitset::Due::All => {
                let mut all = Vec::new();
                for (index, app) in self.apps.iter().enumerate() {
                    let Some(app) = app.as_ref() else { continue };
                    for (slot, t) in app.threads.iter().enumerate() {
                        if t.wait.is_some() {
                            all.push((index, slot));
                        }
                    }
                }
                for &(index, slot) in &all {
                    self.file_wait(index, slot);
                }
                all
            }
        };
        for (index, slot) in due {
            let Some(app) = self.apps[index].as_ref() else { continue };
            // Neither a Shield freeze nor a lifecycle freeze serves waits.
            if app.frozen.is_some() || app.life.state == lifecycle::State::Frozen {
                continue;
            }
            let Some(t) = app.threads.get(slot) else { continue };
            let Some(wait) = t.wait.clone() else {
                self.waits.forget((index, slot));
                continue;
            };
            let deadline = t.deadline;
            contain::STATE.serve(index); // finishing this app's waits is work for it
            self.meter.rechecks += 1;
            memory::new_call();
            let keys = self.wait_keys(index, &wait);
            if let Some(result) = self.ready(index, &wait) {
                self.meter.woken += 1;
                self.wake(index, slot, result);
                self.waits.forget((index, slot));
                // What it took or freed (a pipe read, a socket's room) may end another wait.
                for &k in keys.iter().flatten() {
                    self.waits.touch(k);
                }
            } else if deadline.map_or(false, |d| now >= d) {
                let result = match wait {
                    Wait::Futex { .. } => syscall::ETIMEDOUT,
                    Wait::Poll { .. } | Wait::Epoll { .. } | Wait::Sleep | Wait::Yield => 0,
                    Wait::Read { .. } | Wait::RecvFrom { .. } | Wait::RecvMsg { .. } | Wait::Audio { .. } | Wait::Send { .. } => syscall::EAGAIN,
                    Wait::Accept { .. } => syscall::EAGAIN,
                    Wait::Connect { .. } => -110,
                    Wait::Frozen | Wait::Consent { .. } => syscall::EACCES,
                    Wait::Present { result } | Wait::Held { result } => result,
                    Wait::Vsync { .. } => 0,
                    Wait::Signal => syscall::EAGAIN,
                    Wait::Sync { .. } => syscall::EIO,
                    Wait::Page => PAGE_RESUME,
                };
                self.wake(index, slot, result);
                self.waits.forget((index, slot));
            } else {
                self.waits.refile((index, slot), keys.as_deref());
            }
        }
        contain::STATE.done();
    }

    /// File a waiting thread in the wait set: under the objects its wait
    /// depends on, or to be looked at every pass, and by its deadline.
    pub fn file_wait(&mut self, index: usize, slot: usize) {
        let Some(t) = self.apps[index].as_ref().and_then(|a| a.threads.get(slot)) else { return };
        let Some(wait) = t.wait.as_ref() else { return };
        let deadline = t.deadline;
        let keys = self.wait_keys(index, wait);
        self.waits.park((index, slot), keys.as_deref(), deadline);
    }

    /// The objects a wait depends on (waitset.rs); None when it can end
    /// without a call of this loop's touching it (a network socket, the
    /// audio ring, the panel, a prompt): it is looked at every pass.
    /// Futexes, sleeps and signal waits have none: syscall.rs ends them,
    /// or their deadline does.
    fn wait_keys(&self, index: usize, w: &Wait) -> Option<Vec<waitset::Key>> {
        let app = self.apps[index].as_ref()?;
        let mut out = Vec::new();
        let fd = |fd: i32, out: &mut Vec<waitset::Key>| match app.fds.get(fd as usize) {
            Some(Some(f)) => file_keys(f, out),
            // Closed: the look answers at once.
            _ => true,
        };
        let followed = match w {
            Wait::Futex { .. } | Wait::Sleep | Wait::Signal | Wait::Frozen => true,
            Wait::Read { fd: f, .. } | Wait::RecvFrom { fd: f, .. } | Wait::RecvMsg { fd: f, .. } | Wait::Send { fd: f, .. } | Wait::Connect { fd: f } => fd(*f, &mut out),
            Wait::Poll { fds, .. } => fds.iter().all(|&(f, _)| f < 0 || fd(f, &mut out)),
            Wait::Epoll { epfd, .. } => match app.fds.get(*epfd as usize) {
                Some(Some(e)) => {
                    out.push(Rc::as_ptr(e) as *const u8 as usize as u64);
                    match e.try_borrow().as_deref().map(|e| &e.kind) {
                        Ok(device::Kind::Epoll { interest, .. }) => interest.iter().all(|&(f, _, _)| fd(f, &mut out)),
                        _ => false,
                    }
                }
                _ => true,
            },
            _ => false,
        };
        followed.then_some(out)
    }

    /// A system call by app `index` with these arguments may change the
    /// objects behind any of them that is one of its descriptors: their
    /// keys (waitset.rs), taken before the call (a close ends the descriptor).
    /// An argument that only looks like a descriptor costs a look, no more.
    pub fn arg_keys(&self, index: usize, args: &[u32]) -> Vec<waitset::Key> {
        let mut out = Vec::new();
        let Some(app) = self.apps[index].as_ref() else { return out };
        for &a in args {
            if let Some(Some(f)) = app.fds.get(a as usize) {
                if !file_keys(f, &mut out) {
                    // Not followed by keys: whoever waits on it is looked at every pass anyway.
                }
            }
        }
        out
    }

    /// After a fault in this process (a panic, a bad pointer) the supervisor
    /// started the thread again and `run` found the runtime as the fault left
    /// it (contain.rs). The app being served is closed; the others go on.
    fn recover(&mut self, served: Option<usize>) {
        trusted_ui::forget_usb();
        // What the lost stack would have undone: a lowered priority
        // (sys::Lowered), and with MCS a Reply object taken for a saved call:
        // made from the untyped kept for Replies (pool.rs `Kernel::replies`;
        // SLOT_KERNEL is carved up by then). The retype fails harmlessly
        // when the slot still holds one.
        if sys::timer_ready() {
            sys::set_own_priority(sys::EVENT_PRIORITY);
        }
        if sys::mcs() {
            let from = if self.k.replies != 0 { self.k.replies } else { sys::SLOT_KERNEL };
            let _ = sys::retype(from, Object::Reply, 0, sys::SLOT_REPLY);
        }
        let n = contain::STATE.recovered();
        if contain::recover(self, served) == contain::Verdict::Nothing {
            log!("runtime fault {} in no app's call: stopped", n);
            halt()
        }
    }

    /// On the handset, USB Diagnostics can ask for a program to be started.
    #[cfg(moto_board)]
    fn usb_requests(&mut self) {
        let page = 0x0900_1000 as *const u32;
        let serial = unsafe { page.read_volatile() };
        if serial == self.usb_serial {
            return;
        }
        self.usb_serial = serial;
        let len = (unsafe { page.add(1).read_volatile() } as usize).min(40);
        let mut bytes = [0u8; 40];
        for (i, b) in bytes[..len].iter_mut().enumerate() {
            *b = unsafe { (0x0900_1008 as *const u8).add(i).read_volatile() };
        }
        let path = String::from_utf8_lossy(&bytes[..len]).into_owned();
        if !trusted_ui::usb_access() {
            log!("usb: off, see Settings");
            return;
        }
        if let Some(args) = path.strip_prefix("@shot") {
            // Never the passcode pad or a question (USB Diagnostics asks Display's page too).
            if trusted_ui::covers() || trusted_ui::shown_over() {
                log!("usb: the phone is showing its own question");
                return;
            }
            self.usb_shot(args);
            return;
        }
        // The panel's scan line, sampled for 200 ms (frames seen, period).
        // "@sys frames" or "@sys bench tap X Y N": measurements, answered in the log;
        // "@sys bt LINE": a line for the Bluetooth host (btlink.rs), its answers logged as "bt-usb:".
        if let Some(line) = path.strip_prefix("@sys ") {
            // "@sys trace NAME" logs the failed calls of /apps/NAME's programs; "@sys trace" stops.
            if line == "tracedump" {
                let left = syscall::trace_dump();
                log!("tracedump: {} left", left);
                return;
            }
            if let Some(name) = line.strip_prefix("trace") {
                syscall::set_trace(name.trim());
                log!("trace: {}", if name.trim().is_empty() { "off" } else { name.trim() });
                return;
            }
            // The power key's two short presses, from the cable (measuring
            // screen-off power without a hand on the phone).
            if line == "screen off" || line == "screen on" {
                if (line == "screen off") != self.power.asleep {
                    if line == "screen off" { self.screen_off() } else { self.screen_on() }
                }
                log!("{}: ok", line);
                return;
            }
            // Shared settings too ("@sys set relay 192.168.1.20:8787" points the agent at a relay).
            if line.starts_with("frames") || line.starts_with("bench ") || line.starts_with("set ") || line.starts_with("get ") || line.starts_with("bt ") || line == "installed" || line == "memory"
                || line.starts_with("power") || line == "wakelocks" {
                // The trusted UI knows it is the cable, not the app in front.
                if line.starts_with("bench ") {
                    trusted_ui::cable_touch(sys::now_ns());
                }
                trusted_ui::set_usb(true);
                // "memory" over the cable is every app's, whatever app is in front.
                let answer = if line == "memory" { self.lifecycle_report(None) + "\n" } else { self.system(self.foreground.unwrap_or(0), line) };
                trusted_ui::set_usb(false);
                log!("{}: {}", line, answer.trim_end());
            }
            return;
        }
        // Nothing is started on a locked phone (trusted_ui.rs).
        if trusted_ui::locked() {
            log!("locked: not starting {}", path);
            return;
        }
        // A new build replaces the copy that is running.
        for i in 0..MAX_APPS {
            if self.started_from(i, &path) {
                log!("replacing the running {}", path);
                self.reap(i);
            }
        }
        match self.launch(&path, &[], None) {
            Ok(i) => {
                if path == HOME_APP {
                    self.home = Some(i);
                }
                self.set_foreground(Some(i));
                self.shell.dirty = true;
            }
            Err(e) => log!("could not start {}: {}", path, e),
        }
    }
    #[cfg(not(moto_board))]
    fn usb_requests(&mut self) {}

    /// A screenshot over USB (handset), one strip per request: "@shot STRIP SCALE NONCE"
    /// copies screen rows, scaled down by SCALE, as RGB565 into the 64 KiB install
    /// window after a 32-byte header ("SHOT", nonce, strip, scale, width, height,
    /// rows per strip, rows here). The nonce is written last, so the host knows
    /// when the strip is complete.
    #[cfg(moto_board)]
    fn usb_shot(&self, args: &str) {
        let mut words = args.split_whitespace().map(|w| w.parse::<usize>().unwrap_or(0));
        let (strip, scale, nonce) = (words.next().unwrap_or(0), words.next().unwrap_or(2).clamp(1, 8), words.next().unwrap_or(0));
        let (w, h) = (device::WIDTH / scale, device::HEIGHT / scale);
        let per = (65536 - 32) / (w * 2);
        let (y0, y1) = ((strip * per).min(h), (strip * per + per).min(h));
        let window = 0x0950_1000 as *mut u8;
        let mut at = 32;
        for y in y0..y1 {
            let row = (scanout::latest() + y * scale * device::STRIDE) as *const u32;
            for x in 0..w {
                let p = unsafe { row.add(x * scale).read_volatile() };
                let v = (((p >> 19) & 0x1f) << 11 | ((p >> 10) & 0x3f) << 5 | ((p >> 3) & 0x1f)) as u16;
                unsafe {
                    window.add(at).write_volatile(v as u8);
                    window.add(at + 1).write_volatile((v >> 8) as u8);
                }
                at += 2;
            }
        }
        let head = window as *mut u32;
        let fields = [u32::from_le_bytes(*b"SHOT"), 0, strip as u32, scale as u32, w as u32, h as u32, per as u32, (y1 - y0) as u32];
        unsafe {
            for (i, f) in fields.iter().enumerate().skip(2) {
                head.add(i).write_volatile(*f);
            }
            head.write_volatile(fields[0]);
            core::sync::atomic::fence(core::sync::atomic::Ordering::Release);
            head.add(1).write_volatile(nonce as u32);
        }
    }

    /// Installs over USB (the G Pure through USB Diagnostics, the G Play
    /// through its supervisor's USB worker), or from the Mac (AArch64 QEMU, the same
    /// window: tools/run.py `VIOLET_EMULATOR_BUNDLE`): append the 64 KiB
    /// window to /apps/NAME. Control words: 0 commit serial (USB), 1 done
    /// serial, 2 result; file offset at byte 16, length at 20, the name from
    /// byte 24.
    /// Shared /data write helper used by both `usb_installs` and VSHM `CMD_DATA_WRITE`.
    pub(super) fn install_data_chunk_slice(&mut self, rel: &str, offset: usize, data: &[u8], append: bool) -> bool {
        if matches!(rel, ".publish-code" | ".publish-key") {
            let path = if rel == ".publish-key" { "/data/.publish-key" } else { "/data/.publish-code" };
            let valid = data.len() == 65 && data[32] == b'.' && data.iter().enumerate().all(|(i, b)|
                i == 32 || b.is_ascii_digit() || (b'a'..=b'f').contains(b));
            if data.is_empty() {
                return offset == 65;
            }
            let now = (timesync::wall_ns(sys::now_ns()) / 1_000_000_000) as u32;
            return offset == 0
                && valid
                && self.fs.replace(path, data, now)
                && data::sync(&mut self.fs)
                && self.fs.saved(path, data);
        }
        let valid_data = !rel.is_empty()
            && !rel.starts_with('/')
            && !rel.starts_with('.')
            && rel.split('/').all(|p| !p.is_empty() && p != "." && p != "..");
        if !valid_data {
            return false;
        }
        let path = alloc::format!("/data/{}", rel);
        let now = (timesync::wall_ns(sys::now_ns()) / 1_000_000_000) as u32;
        if rel == "home.layout" && offset == 0 && !append && data.is_empty() {
            let unlinked = self.unlink_data_file(&path);
            let _ = data::sync(&mut self.fs);
            self.apps_changed();
            return unlinked.is_ok();
        }
        if data.is_empty() && offset > 0 {
            log!("data-push saved {} ({} bytes)", path, offset);
            return true;
        }
        #[cfg(all(target_os = "none", not(target_arch = "aarch64")))]
        let rt_who = ();
        #[cfg(not(all(target_os = "none", not(target_arch = "aarch64"))))]
        let rt_who = vfs::Who { owner: String::new(), origin: 0, manifest: String::new() };
        if offset == 0 && !append {
            let _ = self.fs.mkdir("/data");
            let mut cur = String::from("/data");
            let parts: Vec<&str> = rel.split('/').collect();
            for part in &parts[..parts.len().saturating_sub(1)] {
                cur.push('/');
                cur.push_str(part);
                let _ = self.fs.mkdir(&cur);
            }
            let _ = self.fs.create_as(&rt_who, &path, true, true, now);
        }
        let mut pos = 0usize;
        while pos < data.len() {
            let chunk = (data.len() - pos).min(56 * 1024);
            if self.fs.write_as(&rt_who, &path, (offset + pos) as u64, append, &data[pos..pos + chunk], now).is_err() {
                return false;
            }
            pos += chunk;
        }
        // Phone Twin pushes non-secret shared preferences to `/data/twin_prefs.blob`.
        // Apply them into `/data/.settings` (preserving local/excluded keys, bumping `fp.rev`,
        // and notifying Home) so Preview visually mirrors the phone's theme, Studio mode, and prefs.
        if rel == "twin_prefs.blob" && offset == 0 && !append {
            return self.apply_twin_prefs_blob(data, now);
        } else if rel == "home.layout" && offset == 0 && !append {
            let _ = data::sync(&mut self.fs);
            self.apps_changed();
        } else if rel == "twin_disk_state.json" && offset == 0 && !append {
            let _ = data::sync(&mut self.fs);
        }
        true
    }

    fn replace_twin_data_file(&mut self, path: &str, bytes: &[u8], now: u32) -> bool {
        // Fs::replace truncates before allocating. Stage separately so allocation,
        // file bridge, or rename failures cannot empty the existing settings/layout.
        let pending = alloc::format!("{}.twin-pending", path);
        let _ = self.fs.mkdir("/data");
        if !self.fs.replace(&pending, bytes, now) {
            let _ = self.fs.unlink(&pending, false);
            log!("twin prefs: staging failed for {}", path);
            return false;
        }
        if self.fs.is_dir(path) || self.fs.rename(&pending, path).is_err() {
            let _ = self.fs.unlink(&pending, false);
            log!("twin prefs: publish failed for {}", path);
            return false;
        }
        true
    }

    fn unlink_data_file(&mut self, path: &str) -> Result<bool, i32> {
        if self.fs.stat(path).is_none() {
            return Ok(false);
        }
        let dir = self.fs.is_dir(path);
        match self.fs.unlink(path, dir) {
            Ok(()) => Ok(true),
            Err(e) if e == syscall::ENOENT => Ok(false),
            Err(e) => {
                log!("twin prefs: failed to unlink {} (err {})", path, e);
                Err(e)
            }
        }
    }

    /// Apply a Phone Twin preferences blob (`key=value\n`, or empty to clear mirrored prefs)
    /// into `/data/.settings`, preserving excluded/local keys and bumping `fp.rev` so Home refreshes.
    fn apply_twin_prefs_blob(&mut self, data: &[u8], now: u32) -> bool {
        let plan = twin::plan_twin_prefs_apply(&self.settings_text(), data);
        if plan.invalid_home_layout {
            log!("twin prefs: ignoring invalid/truncated twin.home_layout");
        }
        if plan.truncated_settings {
            log!("twin prefs: /data/.settings truncated at {} byte cap", twin::MAX_PREFS_BYTES);
        }
        let applied = twin::apply_prefs_plan(&plan, |operation| match operation {
            twin::PrefsWrite::Replace(path, bytes) => self.replace_twin_data_file(path, bytes, now),
            twin::PrefsWrite::Unlink(path) => self.unlink_data_file(path).is_ok(),
            twin::PrefsWrite::Sync => data::sync(&mut self.fs),
        });
        if !applied {
            log!("twin prefs: apply or durable sync failed; snapshot must be retried");
            return false;
        }
        for line in plan.merged_settings.lines() {
            if let Some((k, v)) = line.split_once('=') {
                Self::sync_trusted_ui_setting(k, v);
            }
        }
        trusted_ui::drop_top_set();
        self.apps_changed();
        log!("twin prefs applied to {} (fp.rev={}, {} bytes)",
            manifest::SETTINGS, plan.bumped_rev, plan.merged_settings.len());
        true
    }

    /// Ensure `/apps/.home` contains `<name>\t<title>` for a RAM-installed raw app so Home displays it.
    pub(super) fn upsert_home_title(&mut self, name: &str, title: &str) {
        let clean = if title.is_empty() { name } else { title };
        let old = self.fs.contents(appstore::TITLES)
            .map(|d| String::from_utf8_lossy(d).into_owned())
            .unwrap_or_default();
        let mut out = String::new();
        let mut found = false;
        for line in old.lines() {
            let existing = line.split('\t').next().unwrap_or("");
            if existing.is_empty() {
                continue;
            }
            if !out.is_empty() {
                out.push('\n');
            }
            if existing == name {
                out.push_str(name);
                out.push('\t');
                out.push_str(clean);
                found = true;
            } else {
                out.push_str(line);
            }
        }
        if !found {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(name);
            out.push('\t');
            out.push_str(clean);
        }
        out.push('\n');
        if let Some(f) = self.fs.writable(appstore::TITLES, true, true, 0) {
            *f = out.into_bytes();
        }
    }

    /// Remove `<name>` from `/apps/.home` when a RAM-installed raw app is uninstalled.
    pub(super) fn remove_home_title(&mut self, name: &str) {
        let Some(old) = self.fs.contents(appstore::TITLES).map(|d| String::from_utf8_lossy(d).into_owned()) else {
            return;
        };
        let mut out = String::new();
        for line in old.lines() {
            let existing = line.split('\t').next().unwrap_or("");
            if existing.is_empty() || existing == name {
                continue;
            }
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(line);
        }
        out.push('\n');
        if let Some(f) = self.fs.writable(appstore::TITLES, true, true, 0) {
            *f = out.into_bytes();
        }
    }

    /// Shared raw `/apps/<name>` staging helper used by both `usb_installs` and VSHM.
    pub(super) fn install_raw_app_chunk_slice(&mut self, name: &str, offset: usize, data: &[u8]) -> bool {
        let is_twin_meta = matches!(name, ".home" | ".manifests");
        let valid = !name.is_empty() && !name.contains('/') && (!name.starts_with('.') || is_twin_meta);
        if !valid {
            return false;
        }
        let path = alloc::format!("/apps/{}", name);
        let staged = alloc::format!("/apps/.{}.part", name);
        let ok = match self.fs.writable(&staged, true, offset == 0, 0) {
            Some(file) => {
                if file.len() < offset {
                    false
                } else {
                    file.truncate(offset);
                    let want = file.len() + data.len();
                    let needed = want - file.len();
                    let step = if want > file.capacity() { needed.max(1 << 20) } else { 0 };
                    let reserved = if step == 0 {
                        true
                    } else if file.try_reserve_exact(step).is_ok() {
                        true
                    } else {
                        file.try_reserve_exact(needed).is_ok()
                    };
                    if !reserved {
                        log!("not enough memory to install {}", path);
                        false
                    } else {
                        file.extend_from_slice(data);
                        true
                    }
                }
            }
            None => false,
        };
        if !ok {
            let _ = self.fs.unlink(&staged, false);
        }
        if ok && offset == 0 {
            log!("installing {}", path);
        }
        ok
    }

    /// Commits a staged raw `/apps/.<name>.part` install to `/apps/<name>`.
    pub(super) fn finish_raw_app_install(&mut self, name: &str, total_len: usize) -> bool {
        self.finish_raw_app_install_titled(name, name, total_len).0
    }

    /// Commits a staged raw `/apps/.<name>.part` install to `/apps/<name>`, persisting to
    /// `emulator.disk` (`appstore` or `/data/.twin-*`) when storage is available, updates
    /// `/apps/.home` for non-image apps, and broadcasts `LIFECYCLE_APPS_CHANGED`.
    /// Returns `(ok, persisted_to_disk)`.
    pub(super) fn finish_raw_app_install_titled(&mut self, name: &str, title: &str, total_len: usize) -> (bool, bool) {
        let is_twin_meta = matches!(name, ".home" | ".manifests");
        let valid = !name.is_empty() && !name.contains('/') && (!name.starts_with('.') || is_twin_meta);
        if !valid || (!is_twin_meta && total_len == 0) {
            return (false, false);
        }
        let path = alloc::format!("/apps/{}", name);
        let staged = alloc::format!("/apps/.{}.part", name);
        if self.fs.contents(&staged).map_or(true, |d| d.len() != total_len) {
            return (false, false);
        }
        let now = (timesync::wall_ns(sys::now_ns()) / 1_000_000_000) as u32;
        if is_twin_meta {
            let bytes = self.fs.contents(&staged).map(|d| d.to_vec()).unwrap_or_default();
            if self.fs.rename(&staged, &path).is_err() {
                return (false, false);
            }
            let twin_data_path = if name == ".home" { "/data/.twin-home" } else { "/data/.twin-manifests" };
            let persisted = {
                let _lowered = sys::Lowered::new();
                self.fs.replace(twin_data_path, &bytes, now) && data::sync(&mut self.fs)
            };
            log!("installed {} ({} bytes, persisted={})", path, total_len, persisted);
            self.apps_changed();
            return (true, persisted);
        }

        // Persist non-image raw apps into `self.store` (`userdata` / `emulator.disk`) so
        // Preview restarts boot directly from disk without redundant VSHM re-pushes.
        if !self.fs.local().has_image_app(name) {
            let mut staged_bytes = self.fs.writable(&staged, false, false, now).map(core::mem::take);
            if let Some(mut bytes) = staged_bytes.take() {
                let res = {
                    let _lowered = sys::Lowered::new();
                    self.store.install_bytes(self.fs.local_mut(), &mut data::AppWindow, name, title, now, &mut bytes)
                };
                match res {
                    Ok(_) => {
                        let _ = self.fs.unlink(&staged, false);
                        log!("installed {} ({} bytes, persisted=true)", path, total_len);
                        self.finish_app_change(name, false);
                        return (true, true);
                    }
                    Err(why) => {
                        log!("store persist {} fell back to RAM ({})", path, why);
                        if let Some(f) = self.fs.writable(&staged, true, true, now) {
                            *f = bytes;
                        }
                    }
                }
            }
        }

        let ok = self.fs.rename(&staged, &path).is_ok();
        if ok {
            log!("installed {} ({} bytes, persisted=false)", path, total_len);
            if !self.fs.local().has_image_app(name) {
                self.upsert_home_title(name, title);
            }
            self.finish_app_change(name, false);
        }
        (ok, false)
    }

    #[cfg(any(moto_board, fogona_board, all(qemu_board, target_arch = "aarch64")))]
    fn usb_installs(&mut self) {
        let control = 0x0950_0000 as *mut u32;
        let (commit, done) = unsafe { (control.read_volatile(), control.add(1).read_volatile()) };
        if commit == done {
            return;
        }
        let _lowered = sys::Lowered::new();
        core::sync::atomic::fence(core::sync::atomic::Ordering::Acquire);
        self.usb_install_ns = sys::now_ns();
        let (offset, len) = unsafe { (control.add(4).read_volatile() as usize, control.add(5).read_volatile() as usize) };
        let mut name = [0u8; 192];
        for (i, b) in name.iter_mut().enumerate() {
            *b = unsafe { (0x0950_0018 as *const u8).add(i).read_volatile() };
        }
        let end = name.iter().position(|&b| b == 0).unwrap_or(192);
        let name = String::from_utf8_lossy(&name[..end]).into_owned();
        let data = unsafe { core::slice::from_raw_parts(0x0950_1000 as *const u8, len.min(65536)) };
        // The USB worker has asked Display's page too: an install has to pass both. (The
        // emulator's window is written by the program that runs it.)
        #[cfg(any(moto_board, fogona_board))]
        if !self.usb_may_install(&name, offset, data) {
            unsafe {
                control.add(2).write_volatile(2); // not allowed
                core::sync::atomic::fence(core::sync::atomic::Ordering::Release);
                control.add(1).write_volatile(commit);
            }
            return;
        }
        // Developer USB push of a VBDL1 RO app bundle: streams 64 KiB blocks directly
        // into the app store extent on userdata, seals, commits and mounts at /apps/<name>/...
        if let Some(rest) = name.strip_prefix("bundle/") {
            let (app_name, title) = match rest.split_once('\t') {
                Some((n, t)) => (n, if t.is_empty() { n } else { t }),
                None => (rest, rest),
            };
            let now = (timesync::wall_ns(sys::now_ns()) / 1_000_000_000) as u32;
            let slice = if len == 0 { &[][..] } else { data };
            let ok = match self.store.push_bundle_chunk(self.fs.local_mut(), &mut data::AppWindow, app_name, title, offset as u32, slice, now) {
                Ok(true) => {
                    self.apps_changed();
                    log!("usb bundle-push installed /apps/{} ({} bytes)", app_name, offset);
                    true
                }
                Ok(false) => true,
                Err(why) => {
                    log!("usb bundle-push {} failed: {}", app_name, why);
                    false
                }
            };
            unsafe {
                control.add(2).write_volatile(if ok { 0 } else { 1 });
                core::sync::atomic::fence(core::sync::atomic::Ordering::Release);
                control.add(1).write_volatile(commit);
            }
            return;
        }
        if let Some(rel) = name.strip_prefix("data/") {
            let slice = if len == 0 { &[][..] } else { data };
            let ok = self.install_data_chunk_slice(rel, offset, slice, false);
            unsafe {
                control.add(2).write_volatile(if ok { 0 } else { 1 });
                core::sync::atomic::fence(core::sync::atomic::Ordering::Release);
                control.add(1).write_volatile(commit);
            }
            return;
        }
        let ok = if len == 0 && offset > 0 {
            self.finish_raw_app_install(&name, offset)
        } else {
            self.install_raw_app_chunk_slice(&name, offset, data)
        };
        unsafe {
            control.add(2).write_volatile(if ok { 0 } else { 1 });
            core::sync::atomic::fence(core::sync::atomic::Ordering::Release);
            control.add(1).write_volatile(commit);
        }
    }
    #[cfg(not(any(moto_board, fogona_board, all(qemu_board, target_arch = "aarch64"))))]
    fn usb_installs(&mut self) {}

    /// Poll the QEMU AArch64 shared-RAM `RSM1` resume control block (`0x0950_0F00`,
    /// PA `0x4910_0F00`). Strictly gated to `qemu_board + aarch64` so Fogona's
    /// overlapping socket page is never touched. Fast-path cost when unchanged
    /// is a single volatile `u32` load.
    #[cfg(all(qemu_board, target_arch = "aarch64"))]
    pub fn poll_resume_info(&mut self) {
        let base = resume::RSM1_VA as *const u32;
        let magic = unsafe { base.read_volatile() };
        if magic != resume::RSM1_MAGIC {
            return;
        }
        let gen = unsafe { base.add(1).read_volatile() };
        if gen == 0 || gen == self.resume_gen {
            return;
        }
        core::sync::atomic::fence(core::sync::atomic::Ordering::Acquire);
        let mut raw = [0u8; resume::RSM1_SIZE];
        let src = resume::RSM1_VA as *const u8;
        for (i, b) in raw.iter_mut().enumerate() {
            *b = unsafe { src.add(i).read_volatile() };
        }
        if let Some(payload) = resume::parse_block(&raw, self.resume_gen) {
            self.entropy.reseed(&payload.entropy);
            timesync::set_wall_ns(sys::now_ns(), payload.wall_unix_ns);
            self.publish_clock();
            self.resume_gen = payload.generation;
            core::sync::atomic::fence(core::sync::atomic::Ordering::Release);
            unsafe {
                ((resume::RSM1_VA + resume::RSM1_ACK_OFFSET) as *mut u32)
                    .write_volatile(payload.generation);
            }
        }
    }
    #[cfg(not(all(qemu_board, target_arch = "aarch64")))]
    pub fn poll_resume_info(&mut self) {}

    fn poll_runtime(&mut self) {
        self.poll_resume_info();
        let w = sys::now_ns();
        // Do not synchronously ping FILES on every 4/8/16 ms touch poll when
        // write-back is idle; run when work is active or periodically (250 ms)
        // to notice new dirty /data entries.
        let flushed = if data::busy() || data::waiting() || data::wanted() || w.wrapping_sub(self.last_flush_ns) >= 250_000_000 {
            self.last_flush_ns = w;
            data::flush(&mut self.fs);
            true
        } else {
            false
        };
        let t0 = sys::now_ns();
        if flushed {
            self.stats.step(3, t0.wrapping_sub(w));
        }
        self.wifi.tick(&self.fs, t0, timesync::wall_ns(t0) / 1_000_000_000);
        #[cfg(fogona_board)]
        if self.wifi.meter_due(t0) {
            let utc = (timesync::wall_ns(t0) / 1_000_000_000) as i64;
            let city = self.setting("time.city").and_then(|v| v.trim().parse().ok()).unwrap_or(0);
            let day = ((utc + tz::offset_secs(city, utc)) / 86400) as u32;
            self.wifi.tick_meter(&mut self.fs, t0, day, timesync::synced());
        }
        // Bluetooth sharing (hci.rs): its own clean-up after an app closed.
        hci::tick();
        // The Bluetooth host (btlink.rs): HCI both ways, bonds, HID input.
        btlink::tick(self);
        // Network time (timesync.rs).
        // Each request draws its own 64 bits; none if the generator is unseeded.
        let entropy = &mut self.entropy;
        timesync::tick(&mut self.net, t0, &mut || {
            let mut b = [0u8; 8];
            entropy.fill(&mut b).then(|| u64::from_le_bytes(b))
        });
        // The new wall clock, if it moved, to every AArch64 app's vDSO.
        #[cfg(target_arch = "aarch64")]
        self.publish_clock();
        self.usb_requests();
        self.usb_installs();
        if let Some(pid) = usb_serial::owner() {
            if !self.foreground.is_some_and(|i| self.serial_in_front(i, pid) && !self.quarantined(i) && self.holds(i, policy::Cap::UsbSerial)) {
                usb_serial::revoke();
            }
        }
        self.hotswap_poll(t0);
        self.overlay_poll(t0);
        // (A large bundle found at start is hashed a window at a time as
        // Storage reads it, and mounted once it checks out: `page_ins`.)
        let t1 = sys::now_ns();
        self.stats.step(0, t1.wrapping_sub(t0));
        // Decouple GET FOCUS from 4/8 ms touch polls while focused & awake with
        // no lock/power transition pending: poll RUNTIME at most every 50 ms so
        // touch polls never spin behind prio-100 RUNTIME.
        let locked = trusted_ui::locked();
        let need_focus = !self.focused
            || !self.home_tried
            || self.power.asleep
            || locked != self.focus_locked_sent
            || t1.wrapping_sub(self.last_focus_ns) >= 50_000_000;
        let focused = if need_focus {
            // With the poll, whether the lock screen is up: Runtime then keeps the
            // open apps in front, so no built-in screen is reachable behind it.
            let focus = request(GET, FOCUS, locked as u32);
            self.last_focus_ns = t1;
            self.focus_locked_sent = locked;
            let t2 = sys::now_ns();
            self.stats.step(1, t2.wrapping_sub(t1));
            // Runtime answers 0 while the phone sleeps: the screen is off, so lock.
            if focus.op == OK && focus.value == 0 {
                trusted_ui::screen_off();
            } else if focus.op == OK && !self.power.asleep {
                trusted_ui::screen_on();
            }
            let f = focus.op == OK && focus.value == OPEN_APPS;
            if f != self.focused {
                log!("in front: {} (focus {} op {})", f, focus.value, focus.op);
            }
            f
        } else {
            true
        };
        // Not before /data is open: Home and every app see it whole.
        if focused && !self.home_tried && trusted_ui::opened() {
            // Home starts the first time the open apps come to the front, so it
            // costs nothing on a system that never shows them.
            self.home_tried = true;
            self.start_home(true);
        }
        if focused && !self.focused {
            self.shell.dirty = true;
            // (a hold of the agent's screen the screen went off under: over, device.rs; power.rs
            // turns it off without passing the loss of focus below)
            self.lip_forget();
            // Display passes on changes only, never idle samples that would
            // arm the shell: a finger already lifted counts as lifted.
            self.shell.arm_with(trusted_ui::word() & ST_DOWN != 0);
            // Not under system UI: the app hears FOCUS_GAINED when it goes (trusted_ui.rs).
            if let Some(i) = self.foreground.filter(|_| !trusted_ui::shown_over()) {
                self.refresh(i);
                self.lifecycle(i, abi::LIFECYCLE_FOCUS_GAINED);
            }
            // Runtime turned the microphone off with the screen: an agent
            // listening from the background hears again.
            if self.audio && self.background_listener().is_some() {
                device::mic::resume(true);
            }
        }
        if !focused && self.focused {
            // Under system UI it was told already (trusted_ui.rs ui_switch).
            if let Some(i) = self.foreground.filter(|_| !trusted_ui::shown_over()) {
                self.lifecycle(i, abi::LIFECYCLE_FOCUS_LOST);
            }
            // a finger holding the agent's screen from the bottom edge: no longer (device.rs)
            self.lip_forget();
        }
        self.focused = focused;
        if !focused {
            self.frames.last_poll_ns = 0;
            return;
        }
        self.frames.polled(t0);
        // Touches come from Display, which reads Touch's interrupt ring;
        // ask it to sample the controller too if the ring is not running, or
        // to confirm a release that never arrived. Still every 500 ms: Touch
        // kicks the hardware watchdog when it serves a request, so this chain
        // (Display and Touch) is also how the phone knows the system is alive.
        let stuck = self.ring.down && t0.wrapping_sub(self.ring.last_ns) > 200_000_000;
        let liveness = t0.wrapping_sub(self.ring.polled_ns) > 500_000_000;
        let sample = !self.ring.live() || stuck || liveness;
        if sample || self.ring.signalled {
            let t = sys::now_ns();
            self.take_touches(sample);
            self.stats.step(2, sys::now_ns() - t);
        }
        if self.foreground.is_none() && self.shell.dirty {
            self.draw_shell();
        }
    }

    /// MCS priority tiers (docs/8ms-frame-pipeline-rfc.md): the app on screen
    /// runs at 120 with 6 ms of every 8, ahead of the services at 100 but
    /// never starving them; every other app runs round robin at 100. The
    /// app on screen has core 1 and its other processes cores 2 and 3
    /// (cores.rs), so a change of app in front moves both.
    fn set_tiers(&mut self) {
        #[cfg(all(qemu_board, target_arch = "aarch64"))]
        let front = self
            .hotswap
            .pending
            .as_ref()
            .filter(|p| p.want_foreground)
            .map(|p| p.new_slot)
            .or(self.foreground)
            .filter(|_| self.focused);
        #[cfg(not(all(qemu_board, target_arch = "aarch64")))]
        let front = self.foreground.filter(|_| self.focused);
        if front == self.tiered || (!sys::mcs() && sys::cores() == 1) {
            return;
        }
        let before = self.tiered;
        for i in 0..self.apps.len() {
            let (old, new) = (self.tier_with(before, i), self.tier_with(front, i));
            let Some(app) = self.apps[i].as_ref().filter(|_| old != new) else { continue };
            for (k, t) in app.threads.iter().enumerate().filter(|(_, t)| t.alive && (t.sc != 0 || !sys::mcs())) {
                let _ = sys::tcb_schedule(t.tcb, t.sc, 0, sys::tier_thread(new, k));
            }
        }
        self.tiered = front;
    }

    /// The tier app `i`'s threads run in now.
    fn tier_of(&self, i: usize) -> sys::Tier {
        self.tier_with(self.tiered, i)
    }

    /// App `i`'s tier with app `front` in front: front, one of its other
    /// processes (same owner, shield.rs `owner_of`), or the background.
    fn tier_with(&self, front: Option<usize>, i: usize) -> sys::Tier {
        if front == Some(i) {
            return sys::tier_foreground();
        }
        let owner = |j: usize| self.apps.get(j).and_then(|a| a.as_ref()).map(|a| a.owner.as_str());
        match (front.and_then(owner), owner(i)) {
            (Some(f), Some(o)) if f == o => sys::tier_family(i),
            _ => sys::tier_background(i),
        }
    }

    /// Runtime polls (focus, and touch without the interrupt ring): every
    /// 4 ms while apps run and a finger is down or lifted under a second ago,
    /// 8 ms while focused on a polling board without an IRQ ring, 16 ms
    /// otherwise or when touch arrives by interrupt, 50 ms idle.
    /// Every millisecond for a second after a USB install block.
    fn poll_interval(&self, busy: bool) -> u64 {
        // A USB install in progress: its next block within the millisecond.
        if self.usb_install_ns != 0 && self.last_poll.wrapping_sub(self.usb_install_ns) < 1_000_000_000 {
            return 1_000_000;
        }
        #[cfg(all(qemu_board, target_arch = "aarch64"))]
        if self.hotswap.ready && self.hotswap.is_hot(self.last_poll) {
            return 1_000_000;
        }
        if !busy {
            return 50_000_000;
        }
        if self.ring.live() {
            #[cfg(all(qemu_board, target_arch = "aarch64"))]
            if self.hotswap.ready && self.focused {
                return 8_000_000;
            }
            return 16_000_000;
        }
        // Every sample with a finger down moves last_touch_ns (device.rs).
        let touching = self.ring.down || self.last_poll.wrapping_sub(self.last_touch_ns) < 1_000_000_000;
        if touching {
            4_000_000
        } else if self.focused {
            8_000_000
        } else {
            16_000_000
        }
    }

    /// Reports Touch has put in the ring since the last pass (it signalled),
    /// as Display routes them, to the app in front.
    fn drain_touch(&mut self) {
        if self.focused && self.ring.signalled {
            self.take_touches(false);
        }
    }

    /// Every report Display has for this process (`sample`: and the controller's state now), in
    /// order, the poll's and the signal's alike: a full batch is followed by the next in the same
    /// pass (a lift waiting behind six moves once waited for the 200 ms `stuck` sample, and the
    /// swipe read no speed). The ring carries no time: a batch that waited behind a frame is
    /// spread back at the controller's pace (app_motion `report_time`), so the Home gesture reads
    /// the finger's own speed. Once all are taken, Display's word that no finger is down while
    /// the shell holds one means its lift was lost (Display took the touch away): the shell lets
    /// it go (device.rs `touch_lost`).
    fn take_touches(&mut self, sample: bool) {
        // (at most eight batches: drain_reports)
        let mut reports = [(0i32, 0i32, false, false, None); 8 * TOUCH_REPORTS];
        let mut hw_times_ns = [0u64; 8 * TOUCH_REPORTS];
        let mut time_len = 0usize;
        let prev = self.ring.last_ns;
        let now = sys::now_ns();
        let (n, all) = app_motion::drain_reports(TOUCH_REPORTS, &mut reports, |first| {
            let (batch, times, count) = self.ring.take_timed(sample && first, now);
            let copy_n = count.min(hw_times_ns.len() - time_len);
            hw_times_ns[time_len..time_len + copy_n].copy_from_slice(&times[..copy_n]);
            time_len += copy_n;
            (batch, count)
        });
        // the fingers beside the first, for an app that asked for several (violet::enable_multitouch)
        let mt = self.ring.multi.then(|| self.ring.take_slots());
        let mut last_t = 0u64;
        for (k, &(x, y, down, cancel, slot)) in reports[..n].iter().enumerate() {
            if cancel {
                // a lift Display owes for a contact it took away: the contact ends, nothing of it
                // is decided (touch.rs `Report`)
                self.touch_lost("Display took the contact away");
                continue;
            }
            let t_ns = if hw_times_ns[k] != 0 {
                hw_times_ns[k].max(last_t)
            } else {
                app_motion::report_time(prev, now, k, n).max(last_t)
            };
            last_t = t_ns;
            self.touch_with_slot(x, y, down, slot, mt.is_none(), t_ns);
        }
        if let Some((slots, m)) = mt {
            self.touch_slots(&slots[..m], now);
        }
        if !all {
            // (more than eight batches waited: the rest on the next pass, not after the next signal)
            self.ring.signalled = true;
        }
        // (synthetic touches, the agent's `gesture` and `bench press`, never reach Display)
        if all && !self.ring.down && self.gesture.is_none() && self.frames.bench.is_none() {
            self.touch_lost("the lift never came");
        }
    }

    /// Synthetic presses from `bench tap`: a touch down on the app in front,
    /// then, 150 ms later, focus handed back so it drops the press.
    /// Move the agent's finger: down, a sample every 16 ms along the line, then up.
    fn gesture_tick(&mut self, now: u64) {
        let Some(mut g) = self.gesture else { return };
        if !self.focused {
            self.gesture = None;
            return;
        }
        if g.start_ns == 0 {
            g.start_ns = now;
            self.touch(g.from.0, g.from.1, true);
            self.gesture = Some(g);
            return;
        }
        let t = ((now - g.start_ns) / 1_000_000).min(g.ms);
        let at = |a: i32, b: i32| a + ((b - a) as i64 * t as i64 / g.ms.max(1) as i64) as i32;
        let (x, y) = (at(g.from.0, g.to.0), at(g.from.1, g.to.1));
        if t >= g.ms {
            self.touch(g.to.0, g.to.1, true);
            self.touch(g.to.0, g.to.1, false);
            self.gesture = None;
        } else {
            self.touch(x, y, true);
            self.gesture = Some(g);
        }
    }

    fn bench_tick(&mut self, now: u64) {
        let Some(mut b) = self.frames.bench else { return };
        // Never onto system UI, and never under it (trusted_ui.rs).
        if trusted_ui::covers() {
            self.frames.bench = None;
            return;
        }
        if now < b.next_ns {
            return;
        }
        let Some(i) = self.foreground.filter(|_| self.focused) else {
            // `bench press` on the app list taps it like a finger would.
            if b.release && self.focused && self.foreground.is_none() {
                self.synthetic_touch(b.x, b.y, !b.pressed); // not the user, to Violet Shield
                b.pressed = !b.pressed;
                if !b.pressed {
                    b.left -= 1;
                }
                b.next_ns = now + if b.pressed { 120_000_000 } else { 600_000_000 };
                self.frames.bench = (b.left > 0).then_some(b);
                return;
            }
            self.frames.bench = None;
            return;
        };
        let touch = |kind, y| abi::InputEvent { timestamp_us: now / 1000, kind, code: 0, x: b.x, y, value: 0 };
        if b.pressed && b.dy != 0 {
            // A drag: a move every 8 ms, 250 ms in all, then the finger lifts.
            b.step += 1;
            let y = b.y + b.dy * b.step.min(31) / 31;
            if b.step <= 31 {
                self.event(i, touch(abi::EVENT_TOUCH_MOVE, y));
                b.next_ns = now + 8_000_000;
            } else {
                self.event(i, touch(abi::EVENT_TOUCH_UP, y));
                b.pressed = false;
                b.step = 0;
                b.left -= 1;
                b.next_ns = now + 1_500_000_000;
            }
        } else if b.pressed && b.release {
            self.event(i, touch(abi::EVENT_TOUCH_UP, b.y));
            b.pressed = false;
            b.left -= 1;
            b.next_ns = now + 600_000_000;
        } else if b.pressed {
            self.lifecycle(i, abi::LIFECYCLE_FOCUS_GAINED);
            b.pressed = false;
            b.left -= 1;
            b.next_ns = now + 350_000_000;
        } else {
            self.event(i, touch(abi::EVENT_TOUCH_DOWN, b.y));
            b.pressed = true;
            b.next_ns = now + if b.dy != 0 { 8_000_000 } else { 150_000_000 };
        }
        self.frames.bench = (b.left > 0).then_some(b);
    }

    fn run(&mut self) -> ! {
        self.shm_init();
        // Since when the loop has had calls to serve on every pass (cores.rs).
        let mut busy_since = 0u64;
        loop {
            let mut handled = 0;
            let mut queue_empty = false;
            loop {
                // Cap fault batching while shell motion is active or touch arrived so
                // motion/touch deadlines are never starved by background syscalls.
                let limit = if self.shell_moving() || self.ring.signalled { 8 } else { 64 };
                if handled >= limit {
                    break;
                }
                let r = sys::receive(false);
                if r.badge == 0 {
                    queue_empty = true;
                    break;
                }
                if r.badge & sys::NOTIFY_BADGES != 0 {
                    if r.badge & sys::TIMER_BADGE != 0 {
                        sys::timer_disarm(); // an expiry that came while we worked
                    }
                    if r.badge & sys::TOUCH_BADGE != 0 {
                        self.on_wake_badge();
                    }
                    if r.badge & sys::SHM_BADGE != 0 {
                        self.on_shm_badge();
                    }
                    continue;
                }
                let (t, h) = (sys::now_ns(), meter::PROCMGR.count());
                memory::new_call();
                self.handle_fault(r);
                contain::STATE.done();
                self.meter.served(sys::now_ns().wrapping_sub(t), meter::PROCMGR.count() - h);
                handled += 1;
            }
            self.meter.passes += 1;
            // Timers, and signals for threads not in a call (syscall.rs).
            self.signal_pass(queue_empty);
            let now = sys::now_ns();
            if self.stats.since == 0 {
                self.stats.since = now;
            }
            if now.wrapping_sub(self.stats.since) >= 30_000_000_000 && self.apps.iter().any(|a| a.is_some()) {
                let (blocks, free) = heap::HEAP.stats();
                let waiting: usize = self.apps.iter().flatten().map(|a| a.threads.iter().filter(|t| t.wait.is_some()).count()).sum();
                let threads: usize = self.apps.iter().flatten().map(|a| a.threads.iter().filter(|t| t.alive).count()).sum();
                // The loop's account (meter.rs), unless a `loop` command
                // (tools/loop_bench.py) is reading it in windows of its own.
                let account = if now.wrapping_sub(self.stats.meter_asked) > 60_000_000_000 {
                    let r = self.meter.report(now, meter::PROCMGR.take());
                    self.meter = meter::Meter { since: now, current: meter::OTHER, ..Default::default() };
                    r
                } else {
                    String::new()
                };
                log!(
                    "stats: {} slowest poll {} us (ticks {} focus {} touch {} write-back {}), {} threads ({} waiting), heap {} free blocks {} KiB",
                    account.trim_end(), self.stats.slowest_poll / 1000,
                    self.stats.slowest_step[0] / 1000, self.stats.slowest_step[1] / 1000, self.stats.slowest_step[2] / 1000, self.stats.slowest_step[3] / 1000,
                    threads, waiting, blocks, free / 1024
                );
                self.stats = Stats { since: now, meter_asked: self.stats.meter_asked, ..Stats::default() };
                // The eMMC's throughput so far, once the write-back is idle (the
                // request would wait behind it).
                #[cfg(target_os = "none")]
                if !data::busy() {
                    data::log_rate();
                }
                if self.frames.present.count > 0 && self.frames.bench.is_none() {
                    let report = self.frames.report(now);
                    log!("frames: {}", report.trim_end());
                }
            }
            if self.stats.pass_start != 0 {
                self.meter.slowest_pass_ns = self.meter.slowest_pass_ns.max(now.wrapping_sub(self.stats.pass_start));
            }
            self.stats.pass_start = now;
            let rest = sys::now_ns();
            // Poll Runtime often while an app runs or the app list is on screen;
            // otherwise rarely, so an idle Open Runtime costs the other processes little.
            let busy = self.focused || self.apps.iter().any(|a| a.is_some());
            let interval = self.poll_interval(busy);
            if now.wrapping_sub(self.last_poll) >= interval {
                self.last_poll = now;
                self.poll_runtime();
                let took = sys::now_ns().wrapping_sub(now);
                self.stats.slowest_poll = self.stats.slowest_poll.max(took);
                self.meter.slowest_poll_ns = self.meter.slowest_poll_ns.max(took);
            }
            self.power_tick(now);
            self.fp_tick();
            self.drain_touch();
            self.shm_poll();
            // The band, prompts, the passcode pad and the lock screen.
            self.ui_tick(now);
            self.set_tiers();
            self.bench_tick(now);
            self.gesture_tick(now);
            self.beam.tick();
            self.motion_tick(sys::now_ns());
            self.warm_tick(now);
            self.flush_presents();
            self.location.tick(self.foreground.filter(|_| self.focused && !trusted_ui::covers()), now);
            // What the runtime drew itself this pass, through Display (routed through
            // `beam.clear_of()` + `clean_back()` on `fogona_beam`).
            scanout::show_drawn(&mut self.beam, trusted_ui::covers());
            // Launch any deferred cold `open` once frame 0 of `Motion::opening()` is shown.
            self.pending_open_tick();
            // Before the waiters: an app back in front runs again this pass.
            self.lifecycle_tick(now);
            net::linger_tick(now);
            // The write-back's request with Storage: heard as soon as it is
            // answered, so the next piece goes (data.rs), between app calls.
            if data::busy() || data::waiting() || data::wanted() {
                let t = sys::now_ns();
                data::flush(&mut self.fs);
                self.stats.step(3, sys::now_ns().wrapping_sub(t));
                // Runtime's Storage lane makes the request below this loop's
                // priority: while apps keep the loop busy it steps aside once
                // a pass, or the lane (and the sync waiting on it) would
                // wait for the next relief (cores.rs RELIEF_NS).
                if handled > 0 && data::waiting() {
                    sys::relieve();
                }
            }
            self.page_ins();
            let t = sys::now_ns();
            self.meter.rest_ns += t.wrapping_sub(rest);
            self.check_waiters();
            self.meter.wait_ns += sys::now_ns().wrapping_sub(t);
            if now.wrapping_sub(self.last_sentinel) >= 100_000_000 {
                self.last_sentinel = now;
                self.shield_tick(now);
            }
            let poll_now = sys::now_ns();
            self.hotswap_poll(poll_now);
            self.overlay_poll(poll_now);
            if handled == 0 {
                busy_since = 0;
                self.idle(now);
            } else if busy_since == 0 {
                busy_since = now;
            } else if cores::relief_due(sys::cores(), busy_since, now) {
                // An app on another core can keep this loop busy, above the
                // services on their own core: let them run once.
                busy_since = 0;
                let t = sys::now_ns();
                sys::relieve();
                self.meter.reliefs += 1;
                self.meter.relief_ns += sys::now_ns().wrapping_sub(t);
            }
        }
    }

    fn on_wake_badge(&mut self) {
        self.ring.signalled = true;
        if !scanout::ready() && scanout::double_buffered() {
            scanout::ask();
            if scanout::ready() {
                self.clear_motion_retry();
            }
        }
    }

    /// Nothing left to do this pass. With the timer, sleep until the next
    /// Runtime poll, thread deadline or frame, or until an app calls; at
    /// EVENT_PRIORITY the wake-up runs ahead of the polling services. Without
    /// it, yield as before.
    fn idle(&mut self, now: u64) {
        if !sys::timer_ready() {
            return sys::yield_now();
        }
        #[cfg(all(qemu_board, target_arch = "aarch64"))]
        if self.hotswap.ready && self.hotswap_has_request() {
            return;
        }
        let sleep = self.next_wake(now).saturating_sub(sys::now_ns());
        if sleep < 50_000 {
            return;
        }
        sys::timer_arm(sleep);
        let r = sys::receive(true);
        sys::timer_disarm();
        let woke = sys::now_ns();
        self.meter.slept_ns += woke - now;
        self.stats.pass_start = 0; // a pass measures work, not sleep
        if r.badge & sys::TOUCH_BADGE != 0 {
            self.on_wake_badge();
        }
        if r.badge & sys::SHM_BADGE != 0 {
            self.on_shm_badge();
        }
        if r.badge != 0 && r.badge & sys::NOTIFY_BADGES == 0 {
            let (t, h) = (sys::now_ns(), meter::PROCMGR.count());
            memory::new_call();
            self.handle_fault(r);
            contain::STATE.done();
            self.meter.served(sys::now_ns().wrapping_sub(t), meter::PROCMGR.count() - h);
        }
    }

    /// When the loop must run next: the Runtime poll (touch, focus), the
    /// Shield tick, thread deadlines, presents waiting on the panel, frames
    /// for VSync waiters, and a short interval while a thread waits on
    /// something only polling notices (sockets, the audio ring, the
    /// microphone, camera or Bluetooth, directly or through poll/epoll). A
    /// wait on events, pipes or /dev/violet/sys needs no polling: only this
    /// loop changes them, and it checks the waiters after every pass. Frozen
    /// apps wake nothing.
    fn next_wake(&mut self, now: u64) -> u64 {
        let busy = self.focused || self.apps.iter().any(|a| a.is_some());
        let mut wake = self.last_poll + self.poll_interval(busy);
        wake = wake.min(self.last_sentinel + 100_000_000);
        if let Some(b) = self.frames.bench {
            wake = wake.min(b.next_ns);
        }
        if let Some(due) = self.motion_deadline(now) {
            wake = wake.min(due);
        }
        if let Some([_, y0, _, y1]) = scanout::drawn_pending() {
            let wait = if scanout::layered() || scanout::double_buffered() {
                0
            } else if let Some((ry0, ry1)) = sysui::app_rows(y0, y1, trusted_ui::covers()) {
                self.beam.wait_ns(ry0, ry1).max(50_000)
            } else {
                0
            };
            wake = wake.min(now + wait);
        }
        if self.shm.has_pending_cmd() {
            return now;
        }
        if self.pending_open_ready() {
            wake = now;
        }
        let next_frame = self.beam.next_vsync_ns(now);
        for app in self.apps.iter().flatten().filter(|a| a.life.state != lifecycle::State::Frozen) {
            if let Some(([_, y0, _, y1], _, _)) = app.surface.as_ref().and_then(|s| s.pending) {
                // Just as the beam leaves the rows; or soon, while Display
                // still shows the back surface (it wakes this loop too when
                // it gives it back).
                let wait = if scanout::ready() {
                    if scanout::layered() || scanout::double_buffered() {
                        0
                    } else {
                        self.beam.wait_ns(y0, y1).max(50_000)
                    }
                } else {
                    2_000_000
                };
                wake = wake.min(now + wait);
            }
        }
        // Deadlines from the wait set, and the waits looked at every pass
        // (waitset.rs): never a walk over every thread.
        if let Some(d) = self.waits.next_deadline() {
            wake = wake.min(d);
        }
        if self.waits.pending() {
            wake = now; // touches from this pass: look again before sleeping
        }
        for (index, slot) in self.waits.every_pass() {
            let Some(app) = self.apps[index].as_ref().filter(|a| a.life.state != lifecycle::State::Frozen) else { continue };
            let Some(w) = app.threads.get(slot).and_then(|t| t.wait.as_ref()) else { continue };
            match w {
                Wait::Futex { .. } | Wait::Sleep | Wait::Frozen | Wait::Present { .. } | Wait::Signal | Wait::Consent { .. } | Wait::Sync { .. } | Wait::Page => {}
                Wait::Vsync { .. } => wake = wake.min(next_frame.max(now + 500_000)),
                Wait::Yield => wake = now,
                w if !polled(app, w) => {}
                _ => wake = wake.min(now + 2_000_000),
            }
        }
        if let Some(t) = self.signal_wake(now) {
            wake = wake.min(t); // signal timers (syscall.rs)
        }
        if memory::pagein::busy() {
            wake = wake.min(now + 200_000); // a fill (or the bundle check) with Storage: its answer
        }
        if data::wanted() {
            wake = wake.min(now + 100_000); // a sync waits on the write-back's passes
        } else if data::busy() || data::waiting() {
            wake = wake.min(now + 1_000_000); // Storage's next piece or answer to the write-back
        }
        #[cfg(all(qemu_board, target_arch = "aarch64"))]
        if let Some(d) = self.hotswap.next_deadline() {
            wake = wake.min(d);
        }
        if let Some(d) = self.overlay.next_deadline() {
            wake = wake.min(d);
        }
        wake.min(now + 50_000_000)
    }
}

// ---- Background lifecycle and the low-memory killer (policy: lifecycle.rs) ----

/// Whether fd's readiness can change without this loop doing it (a socket,
/// the audio or microphone ring, camera frames, Bluetooth), so a wait on it
/// needs polling. Unknown kinds count as such.
/// The objects a descriptor's readiness depends on, pushed to `out`
/// (waitset.rs); false when it can change without a call of this loop's
/// touching it. A pipe's or socket pair's ends share their buffer's key.
fn file_keys(f: &FileRef, out: &mut Vec<waitset::Key>) -> bool {
    use device::Kind::*;
    let Ok(b) = f.try_borrow() else { return false };
    match &b.kind {
        Pipe { buffer, .. } => out.push(Rc::as_ptr(buffer) as *const u8 as usize as u64),
        Tcp { slot: None, lo: Some(loopback::Lo::Conn(e)), .. } => out.push(e.key()),
        EventFd { .. } | Epoll { .. } | File { .. } | Dir { .. } | Log | Null | Random | Screen | MemFd { .. } => {
            out.push(Rc::as_ptr(f) as *const u8 as usize as u64)
        }
        _ => return false,
    }
    true
}

fn external(app: &App, fd: i32) -> bool {
    use device::Kind::*;
    app.fds.get(fd as usize).and_then(|f| f.as_ref()).is_some_and(|f| {
        !matches!(f.borrow().kind, Events | Sys { .. } | EventFd { .. } | Pipe { .. } | File { .. } | Dir { .. } | Log | Null | Random | Screen)
    })
}

const _: () = assert!(abi::LIFECYCLE_LOW_MEMORY == lifecycle::LIFECYCLE_LOW_MEMORY);

/// Bytes waiting in the pipes `app` writes to, each pipe once: runtime heap
/// it holds (lifecycle.rs `pipe_room`, `heap_victim`).
pub fn pipe_bytes(app: &App) -> usize {
    let mut ends: Vec<(usize, usize)> = app.fds.iter().flatten().filter_map(|f| match &f.borrow().kind {
        device::Kind::Pipe { buffer, write: true, .. } => Some((Rc::as_ptr(buffer) as usize, buffer.borrow().len())),
        _ => None,
    }).collect();
    sort::small(&mut ends);
    ends.dedup_by_key(|e| e.0);
    ends.iter().map(|e| e.1).sum()
}

/// Whether a wait needs the loop's short polling interval.
fn polled(app: &App, w: &Wait) -> bool {
    match w {
        Wait::Read { fd, .. } => external(app, *fd),
        Wait::Poll { fds, .. } => fds.iter().any(|&(fd, _)| external(app, fd)),
        Wait::Epoll { epfd, .. } => app.fds.get(*epfd as usize).and_then(|f| f.as_ref()).map_or(true, |f| match &f.borrow().kind {
            device::Kind::Epoll { interest, .. } => interest.iter().any(|&(fd, _, _)| external(app, fd)),
            _ => true,
        }),
        _ => true,
    }
}

impl Runtime {
    /// A reason to keep running behind: the agent; an audio stream, the
    /// microphone or Bluetooth open; a TCP upload in progress (bytes sent
    /// and not yet reported, or reported in the grace period; guard.rs); or a
    /// TCP connect not yet answered (bounded by its timeout), so the app hears
    /// how it ended and does not keep the slot frozen.
    fn own_facts(&self, i: usize, app: &App, now: u64) -> lifecycle::Facts {
        use device::Kind::*;
        // A wake lock keeps it running behind, but Cached (powerctl.rs `left_ns`).
        let left_ns = powerctl::left_ns(app.pid, app.used_ns, now);
        let sending = self.tx_stats.iter().flatten()
            .any(|t| t.index == i && t.pid == app.pid && (t.pending > 0 || now.wrapping_sub(t.last_ns) < lifecycle::GRACE_NS));
        let reason = app.path == appstore::INSTALLER || sending
            || app.fds.iter().flatten().any(|f| match f.borrow().kind {
                Audio { .. } | Mic { revoked: false, .. } | Hci { .. } | Bluetooth { .. } | Vpn { .. } => true,
                Tcp { slot: Some(s), .. } if self.net.state(s).0 == net::CONNECTING => true,
                // A connection offered or bytes sent to it lately (sockets.rs), so a server's clients do not hang.
                ref k => self.socket_wakes(k, now),
            });
        lifecycle::Facts { front: self.foreground == Some(i), home: self.home == Some(i), reason, shield: app.frozen.is_some(), left_ns }
    }

    /// Its own facts, or for a child process those it takes from the app
    /// that started it (lifecycle::inherit).
    fn life_facts(&self, i: usize, app: &App, now: u64) -> lifecycle::Facts {
        let own = self.own_facts(i, app, now);
        let r = self.root(i);
        match self.apps[r].as_ref() {
            Some(top) if r != i => lifecycle::inherit(own, &self.own_facts(r, top, now)),
            _ => own,
        }
    }

    /// The installed app whose program app `i` runs, if `i` is one of an
    /// installed app's programs (not in the boot image): the Shield's owner,
    /// which every program of a bundle shares, whatever path it was started
    /// by (musl's loader). A browser's GPU, network and render processes may
    /// not trace their parents back to the browser (a helper that started
    /// them exited), but while the app is in front none of them is closed
    /// for memory, or the page in front loses its renderer.
    fn bundle_of(&self, i: usize) -> Option<&str> {
        let a = self.apps[i].as_ref()?;
        (a.new_hash && !a.owner.is_empty()).then_some(a.owner.as_str())
    }

    /// The oldest ancestor of app `i` still running (lifecycle::root_of).
    fn root(&self, i: usize) -> usize {
        let index_of = |pid: u32| (0..MAX_APPS).find(|&p| pid != 0 && self.apps[p].as_ref().is_some_and(|q| q.pid == pid));
        let parent: Vec<Option<usize>> = (0..MAX_APPS).map(|n| self.apps[n].as_ref().and_then(|a| index_of(a.sig.ppid))).collect();
        lifecycle::root_of(&parent, i)
    }

    /// Every app as the killer sees it. Never closed: the app in front, Home,
    /// the agent, a Shield-held app, and the children of the app in front, of
    /// Home and of `caller`'s family.
    fn candidates(&self, caller: Option<usize>) -> Vec<Option<lifecycle::Candidate>> {
        let now = sys::now_ns();
        let family = caller.map(|c| self.root(c));
        let front_bundle = self.foreground.and_then(|f| self.bundle_of(f));
        (0..MAX_APPS)
            .map(|i| {
                let app = self.apps[i].as_ref()?;
                let f = self.life_facts(i, app, now);
                let r = self.root(i);
                let kept = self.foreground == Some(r) || self.home == Some(r) || Some(r) == family
                    || (front_bundle.is_some() && self.bundle_of(i) == front_bundle);
                Some(lifecycle::Candidate {
                    state: lifecycle::next_state(&f, now, self.life.pressure),
                    protected: f.front || f.home || f.shield || kept || app.path == appstore::INSTALLER,
                    core: app.path == wifi::SETTINGS_APP,
                    audio: app.fds.iter().flatten().any(|fd| matches!(fd.borrow().kind, device::Kind::Audio { .. })),
                    used_ns: app.used_ns,
                    heap: pipe_bytes(app),
                })
            })
            .collect()
    }

    /// The app to close for memory, of class up to `max_class` (lifecycle::class).
    fn victim(&self, caller: Option<usize>, max_class: u8) -> Option<usize> {
        lifecycle::pick_victim(&self.candidates(caller), max_class)
    }

    /// The app to close for a page fault by app `i` (lifecycle::fault_victim):
    /// any app behind for the app in front, Home, the agent or their
    /// children; only frozen and cached ones for anyone else.
    fn fault_victim_for(&self, i: usize) -> Option<usize> {
        let r = self.root(i);
        let front_bundle = self.foreground.and_then(|f| self.bundle_of(f));
        let privileged = self.foreground == Some(r) || self.home == Some(r) || self.apps[r].as_ref().is_some_and(|a| a.path == appstore::INSTALLER)
            || (front_bundle.is_some() && self.bundle_of(i) == front_bundle);
        lifecycle::fault_victim(&self.candidates(Some(i)), privileged)
    }

    /// Thread `slot` of an app the lifecycle froze ran into the runtime (a
    /// call or a fault that was queued as it froze): it is suspended with
    /// the others and resumed when the app thaws.
    pub fn hold_thread(&mut self, i: usize, slot: usize) {
        let Some(app) = self.apps[i].as_mut() else { return };
        sys::tcb_suspend(app.threads[slot].tcb);
        if !app.life.parked.contains(&slot) {
            app.life.parked.push(slot);
        }
    }

    /// A call by a thread of a lifecycle-frozen app is not made: the thread
    /// is answered back onto its svc instruction (`again`: r0..r7 as they
    /// were and the FaultIP of the call itself) and held, so it makes the
    /// call again when the app thaws.
    pub fn defer_call(&mut self, i: usize, slot: usize, again: &[u32; 9]) {
        sys::reply(again);
        self.hold_thread(i, slot);
    }

    /// Close app `i` for memory: status 137, logged and kept for `memory`.
    /// Opening it again starts it afresh.
    fn close_for_memory(&mut self, i: usize, reason: &'static str) {
        let Some(app) = self.apps[i].as_mut() else { return };
        app.exit_code = Some(lifecycle::EXIT_CLOSED);
        let pages = app.space.usage().0 + app.surface.as_ref().map_or(0, |s| s.pages.len());
        let (name, state) = (app.name.clone(), app.life.state.name());
        let place = if self.foreground == Some(i) { "in front" } else { "in the background" };
        // Which bound it met, for an app that ran out itself (procmgr.rs
        // `starved`): its page tables (kernel memory), its family's pages
        // against the cap, or the pool.
        #[cfg(target_os = "none")]
        if reason == "out of memory" {
            let (owned, tables) = app.space.usage();
            log!(
                "memory: {} holds {} KiB in {} page tables; its app holds {} of a {} KiB cap; the pool has {} KiB",
                name, owned * sys::PAGE_KIB, tables, app.space.family() * sys::PAGE_KIB,
                self.pool.app_cap() as usize * sys::PAGE_KIB, self.pool.available() * sys::PAGE_KIB
            );
        }
        self.reap(i);
        let prefix = if matches!(reason, "app slot limit" | "the app in front needed its slot") {
            "app slot limit"
        } else {
            "low on app memory"
        };
        log!("{}: closed {} {} ({} KiB free; it was {} with {} KiB: {})", prefix, name, place, self.pool.available() * sys::PAGE_KIB, state, pages * sys::PAGE_KIB, reason);
        self.life.note(lifecycle::Closed { name, reason, kib: pages * sys::PAGE_KIB, at_s: sys::now_ns() / 1_000_000_000 });
        self.shell.dirty = true;
    }

    /// Freeze app `i`: suspend its running threads; the rest are blocked in
    /// a call, whose wait is not served until it thaws.
    fn park(&mut self, i: usize) {
        let Some(app) = self.apps[i].as_mut() else { return };
        let parked: Vec<usize> = (0..app.threads.len()).filter(|&s| app.threads[s].alive && app.threads[s].reply.is_none()).collect();
        for &s in &parked {
            sys::tcb_suspend(app.threads[s].tcb);
        }
        app.life = lifecycle::Life { state: lifecycle::State::Frozen, parked };
        log!("lifecycle: froze {} (pid {}) in the background", app.name, app.pid);
    }

    /// Thaw app `i` into `state`. A Shield freeze that began meanwhile owns
    /// the threads; they stay as the Shield left them.
    fn unpark(&mut self, i: usize, state: lifecycle::State) {
        let Some(app) = self.apps[i].as_mut() else { return };
        let parked = core::mem::take(&mut app.life.parked);
        if app.frozen.is_none() {
            for s in parked {
                if app.threads[s].alive {
                    sys::tcb_resume(app.threads[s].tcb);
                }
            }
        }
        app.life.state = state;
    }

    /// Every pass: the app in front runs at once. Every second: each app's
    /// state, memory pressure, and closing an app when the pool or the heap
    /// is nearly gone.
    fn lifecycle_tick(&mut self, now: u64) {
        use lifecycle::{Pressure, State};
        if let Some(f) = self.foreground {
            match self.apps[f].as_ref().map(|a| a.life.state) {
                Some(State::Frozen) => self.unpark(f, State::Foreground),
                Some(s) if s != State::Foreground => self.apps[f].as_mut().unwrap().life.state = State::Foreground,
                _ => {}
            }
        }
        if now.wrapping_sub(self.life.last_ns) < 1_000_000_000 {
            return;
        }
        self.life.last_ns = now;
        // The page cache kept for apps that ran: within its bound, and none
        // while the process manager's heap (or this one's) runs low.
        if (memory::manager_heap_free() as usize) < sys::MANAGER_HEAP_PAGES * sys::PAGE_KIB / 8 || heap::HEAP.stats().1 < heap::LOW_BYTES {
            memory::pagein::release_all();
        }
        memory::pagein::trim();
        let p = self.update_pressure(now);
        for i in 0..MAX_APPS {
            let Some(app) = self.apps[i].as_ref() else { continue };
            let (cur, next) = (app.life.state, lifecycle::next_state(&self.life_facts(i, app, now), now, p));
            if cur == next {
                continue;
            }
            if next == State::Frozen {
                self.park(i);
            } else if cur == State::Frozen {
                self.unpark(i, next);
            } else {
                self.apps[i].as_mut().unwrap().life.state = next;
            }
        }
        // The pool: a frozen or cached app. The heap: whoever holds the most
        // of it (its pipes) first, in any state but protected (lifecycle::heap_victim).
        if p == Pressure::Critical {
            if let Some(v) = self.victim(None, 1) {
                self.close_for_memory(v, "memory pressure");
            }
        } else if heap::HEAP.stats().1 < heap::LOW_BYTES {
            if let Some(v) = lifecycle::heap_victim(&self.candidates(None)) {
                self.close_for_memory(v, "runtime heap");
            }
        }
    }

    /// The pool's pressure now; on the way out of Normal, background apps
    /// hear LOW_MEMORY once. Also run before an on-demand close, so they hear
    /// it even when one fault drains the pool between two ticks.
    fn update_pressure(&mut self, now: u64) -> lifecycle::Pressure {
        let was = self.life.pressure;
        // Memory short: the page cache no app maps goes first (memory.rs pagein.rs).
        if lifecycle::pressure(self.pool.available(), RESERVE_PAGES, was) != lifecycle::Pressure::Normal {
            memory::pagein::release_all();
        }
        let p = lifecycle::pressure(self.pool.available(), RESERVE_PAGES, was);
        self.life.pressure = p;
        if was == lifecycle::Pressure::Normal && p != lifecycle::Pressure::Normal {
            log!("lifecycle: app memory low ({} KiB free): background apps asked to free memory", self.pool.available() * sys::PAGE_KIB);
            let behind: Vec<usize> = (0..MAX_APPS).filter(|&i| self.apps[i].is_some() && self.foreground != Some(i)).collect();
            for i in behind {
                self.event(i, abi::InputEvent { timestamp_us: now / 1000, kind: abi::EVENT_LIFECYCLE, value: abi::LIFECYCLE_LOW_MEMORY, ..Default::default() });
            }
        }
        p
    }

    /// `memory`: the pool, the heap, the app limit and each app's pages,
    /// screen surface, page tables and state, then pressure and closings (KiB).
    /// `only`: an app without the system capability sees its own entry and
    /// the pressure, not which other apps run, their states or closings.
    pub fn lifecycle_report(&self, only: Option<usize>) -> String {
        let (_, heap_free) = heap::HEAP.stats();
        let running = self.apps.iter().flatten().count();
        let mut out = alloc::format!(
            "free={} total={} apps_pool={} heap_free={} heap={} pm_heap_free={} apps={}/{} refused={}",
            self.pool.available() * sys::PAGE_KIB, self.pool.total * sys::PAGE_KIB, self.pool.app_pages * sys::PAGE_KIB, heap_free / 1024,
            heap::HEAP.total() / 1024, memory::manager_heap_free(), running, self.app_limit, self.pool.refused()
        );
        for (i, a) in self.apps.iter().enumerate() {
            let Some(a) = a.as_ref().filter(|_| only.map_or(true, |o| o == i)) else { continue };
            let (pages, tables) = a.space.usage();
            let surface = a.surface.as_ref().map_or(0, |s| s.pages.len());
            out += &alloc::format!(" {}={}+{}(t{},{})", lifecycle::clean(&a.name), pages * sys::PAGE_KIB, surface * sys::PAGE_KIB, tables, a.life.state.name());
        }
        match only {
            None => self.life.report(&mut out),
            Some(_) => out += [" pressure=normal", " pressure=low", " pressure=critical"][self.life.pressure as usize],
        }
        out
    }
}

#[derive(Default)]
pub struct Stats {
    since: u64,
    /// When the `loop` command last read the meter (device.rs).
    meter_asked: u64,
    /// The slowest step of a Runtime poll: its ticks (Wi-Fi, Bluetooth,
    /// network time, USB requests: a program USB starts is loaded here),
    /// focus, touch; and the slowest write-back pass (data.rs `flush`).
    slowest_step: [u64; 4],
    slowest_poll: u64,
    pass_start: u64,
}

impl Stats {
    fn step(&mut self, i: usize, ns: u64) {
        self.slowest_step[i] = self.slowest_step[i].max(ns);
    }
}

/// Enough heap to report a failed start before the process manager has
/// mapped this process's heap (memory::boot, HEAP_PAGES): 1 KiB, nothing
/// else is allocated before it. Zeroed data counts in the package, and the
/// 32-bit handset's catalog is full.
static mut BOOT_HEAP: [u64; 128] = [0; 128];

/// Recovery's view of the runtime (contain.rs `recover`).
impl contain::Host for Runtime {
    fn slots(&self) -> usize {
        self.untypeds.len().min(MAX_APPS)
    }
    fn present(&self, i: usize) -> bool {
        self.apps.get(i).map_or(false, Option::is_some)
    }
    fn close(&mut self, i: usize) {
        if let Some(app) = self.apps[i].as_mut() {
            log!("runtime fault {}: closed {} (pid {})", contain::STATE.recovered(), app.name, app.pid);
            app.exit_code = Some(134);
        }
        self.reap(i);
    }
    fn revoke(&mut self, i: usize) {
        memory::drop_slot(i);
    }
    fn home(&mut self) -> &mut Option<usize> {
        &mut self.home
    }
    fn front(&mut self) -> &mut Option<usize> {
        &mut self.foreground
    }
    fn home_tried(&self) -> bool {
        self.home_tried
    }
    fn start_home(&mut self) {
        Runtime::start_home(self, false);
    }
    fn show_home(&mut self) {
        Runtime::show_home(self);
    }
}

/// Stop this thread for good: what the supervisor did on every fault before
/// containment, done from inside (SLOT_AUTHORITY is the runtime's own TCB).
fn halt() -> ! {
    loop {
        sys::tcb_suspend(sys::SLOT_AUTHORITY);
        sys::yield_now();
    }
}

pub fn run() -> ! {
    // The first start, or the supervisor's restart after a fault in this
    // process, with memory as the fault left it (contain.rs).
    match contain::STATE.enter() {
        contain::Entry::Cold => {}
        // A fault during boot: nothing here can be trusted, so stay down
        // (suspended, not spinning: the fault may come at EVENT_PRIORITY).
        contain::Entry::Boot => halt(),
        contain::Entry::Warm { runtime, served } => {
            // Set by `settle` below: the runtime, which is never freed or moved.
            let rt = unsafe { &mut *(runtime as *mut Runtime) };
            rt.recover(served);
            rt.hotswap_on_warm_restart();
            rt.overlay_on_warm_restart();
            rt.run()
        }
    }
    let rt = boot();
    if trusted_ui::opened() {
        rt.overlay_load();
        rt.twin_load();
    }
    rt.hotswap_init_boot();
    contain::STATE.settle(rt as *mut Runtime as usize);
    rt.run()
}

/// The runtime, made and moved to the heap for good, so a restart after a
/// fault finds it (contain.rs). In a function of its own: `Runtime` is
/// built on the stack (the app table alone is tens of KiB),
/// and in `run`, which never returns, that copy stayed for the life of the
/// process and left the serve loop too little of its 64 KiB stack.
#[inline(never)]
fn boot() -> &'static mut Runtime {
    Log::init();
    unsafe { heap::HEAP.add(core::ptr::addr_of_mut!(BOOT_HEAP) as usize, 128 * 8) };
    let mut rt = match Runtime::new() {
        Ok(rt) => rt,
        Err(e) => {
            Log::write(alloc::format!("[open] start failed: seL4 error {}\n", e).as_bytes());
            // Suspended, as halt() (written out here: it costs less code).
            loop {
                sys::tcb_suspend(sys::SLOT_AUTHORITY);
            }
        }
    };
    let inventory = request(GET, INVENTORY, 0);
    rt.audio = inventory.op == OK && inventory.value & (1 << AUDIO_COMPONENT) != 0;
    rt.camera = inventory.op == OK && inventory.value & (1 << CAMERA_COMPONENT) != 0;
    rt.fp = inventory.op == OK && inventory.value & (1 << 30) != 0;
    if gpu::probe() {
        log!("gpu: /dev/dri/renderD128 ready");
    }
    log!(
        "ready: {} files in /apps image, {} MiB for apps",
        rt.fs.files(),
        rt.pool.available() / sys::MIB_PAGES
    );
    if sys::timer_selftest() {
        sys::set_own_priority(sys::EVENT_PRIORITY);
        log!("event-driven: the timer works; waiting for events at priority {}", sys::EVENT_PRIORITY);
    } else {
        log!("no timer: polling at priority {}", sys::PRIORITY);
    }
    // The cores online: the kernel's boot core waits for every core it is
    // built for, so all of these started (kernel/sel4/aarch64 KernelMaxNumNodes).
    let n = sys::cores();
    match n {
        1 => log!("scheduling: {}, 1 core", if sys::mcs() { "MCS budgets" } else { "static priorities" }),
        2 => log!("scheduling: {}, 2 cores online (the app in front on core 1, others share both)", if sys::mcs() { "MCS budgets" } else { "static priorities" }),
        _ if cores::BIG_FIRST && n >= 8 => log!("scheduling: {}, {} cores online (this process and the services that wait on it on core 1, the app in front on 4, its other processes on 2-3, Storage, Radio and others on 5-7)", if sys::mcs() { "MCS budgets" } else { "static priorities" }, n),
        _ => log!("scheduling: {}, {} cores online (this process and the services on core 0, the app in front and its other processes on core 1, others on 2-{})", if sys::mcs() { "MCS budgets" } else { "static priorities" }, n, n - 1),
    }
    alloc::boxed::Box::leak(alloc::boxed::Box::new(rt))
}
