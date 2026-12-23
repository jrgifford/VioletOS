//! The Open Runtime as the host can build it.
//!
//! Every module in `shipped!` below is the phone's own source, pulled in by
//! path and compiled unchanged. What is written here is only what joins
//! them where the phone's join cannot be built for a host:
//!
//!   - runtime/open/mod.rs, syscall.rs, device.rs, sockets.rs, net.rs,
//!     trusted_ui.rs, data.rs and guard.rs reach
//!     memory at fixed 32-bit addresses (the pool at 0x2000_0000, the
//!     framebuffer, the shared pages) or seL4 directly, so they are not
//!     here. `Runtime` below is the stand-in for mod.rs's: it has the fields
//!     the shipped `impl Runtime` blocks use (manifest.rs is one, built
//!     unchanged against it).
//!   - `front.rs` is the stand-in for syscall.rs's dispatch: the same Linux
//!     system call numbers, calling the same shipped decisions in the same
//!     order. Its glue is copied from the shipped files, and it is the part
//!     a host test cannot vouch for: targets/qemu/test_system.py runs the
//!     real dispatch.
//!
//! When a file moves out of that list (its fixed addresses go behind a
//! function), add it to `shipped!` and delete its stand-in.
pub use crate::kernel::{pool, sys};
use crate::kernel::clock;
use alloc::string::String;
use alloc::vec::Vec;

/// runtime/open/mod.rs
pub const MAX_APPS: usize = 12;
pub const HOME_APP: &str = "/apps/home";
pub const SETTINGS_APP: &str = "/apps/settings";
pub const INSTALLER: &str = "/apps/agent";

macro_rules! shipped {
    ($($name:ident = $path:literal;)*) => { $( #[path = $path] pub mod $name; )* };
}
shipped! {
    abi = "../../../runtime/open/abi.rs";
    shm_ring = "../../../runtime/open/shm_ring.rs";
    app_motion = "../../../runtime/open/app_motion.rs";
    // How an opening or closing is drawn over Home (scenarios/closing.rs).
    motion_draw = "../../../runtime/open/motion_draw.rs";
    // The serve loop's cost report (the `loop` command).
    meter = "../../../runtime/open/meter.rs";
    // Which waiting threads a pass looks at.
    waitset = "../../../runtime/open/waitset.rs";
    // Sorting the short lists.
    sort = "../../../runtime/open/sort.rs";
    policy = "../../../runtime/open/policy.rs";
    manifest = "../../../runtime/open/manifest.rs";
    fs = "../../../runtime/open/fs.rs";
    // What the system calls do to a file by path (the file bridge runs it too).
    fileops = "../../../runtime/open/fileops.rs";
    shield = "../../../runtime/open/shield.rs";
    scorer_model = "../../../runtime/open/scorer_model.rs";
    scorer = "../../../runtime/open/scorer.rs";
    sysui = "../../../runtime/open/sysui.rs";
    mic_policy = "../../../runtime/open/mic_policy.rs";
    snapshot = "../../../runtime/open/snapshot.rs";
    lifecycle = "../../../runtime/open/lifecycle.rs";
    signal = "../../../runtime/open/signal.rs";
    vma = "../../../runtime/open/vma.rs";
    elf = "../../../runtime/open/elf.rs";
    entropy = "../../../runtime/open/entropy.rs";
    procmgr = "../../../system/procmgr/procmgr.rs";
    // The process manager's requests (component 27) and the Open Runtime's side of them.
    proto = "../../../system/procmgr/proto.rs";
    server = "../../../system/procmgr/server.rs";
    memory = "../../../runtime/open/memory.rs";
    // What a fault in the Open Runtime closes, and what it gives back (mod.rs `recover`).
    contain = "../../../runtime/open/contain.rs";
    // Whether a message on the fault endpoint can be the kernel's (mod.rs `handle_fault`).
    sender = "../../../runtime/open/sender.rs";
    loopback = "../../../runtime/open/loopback.rs";
    sockaddr = "../../../runtime/open/sockaddr.rs";
    slots = "../../../runtime/open/slots.rs";
    names = "../../../runtime/open/names.rs";
    sntp = "../../../runtime/open/sntp.rs";
    inflate = "../../../runtime/open/inflate.rs";
    hcimux = "../../../runtime/open/hcimux.rs";
    // The Bluetooth host (services/bluetooth) and the runtime's side of it.
    bluetooth = "../../../runtime/open/bluetooth.rs";
    frames = "../../../runtime/open/frames.rs";
    // The two screen surfaces: which one the runtime draws into (scenarios/swap.rs).
    flip = "../../../runtime/open/flip.rs";
    powerctl = "../../../runtime/open/powerctl.rs";
    wifi = "../../../runtime/open/wifi.rs";
    // The installed apps' directory and its integrity checks, over a
    // `Medium` (scenarios/integrity.rs gives it the shipped Storage). The
    // World below keeps its own stand-in `Store` for the policy's tests.
    appstore = "../../../runtime/open/appstore.rs";
    bundle = "../../../runtime/open/bundle.rs";
    // The `update` commands (its steps into the slot are the file bridge's, as on AArch64).
    update = "../../../runtime/open/update.rs";
    cmsg = "../../../runtime/open/cmsg.rs";
    // runtime/open/mod.rs includes it the same way: the AArch64 call translation.
    arch = "../../../runtime/arch/mod.rs";
}

/// The files the shipped code names (runtime/open/vfs.rs): here the
/// in-memory file system itself, /data included (the AArch32 form; the
/// file bridge's is tested in tests/integration/filebridge).
pub type Files = fs::Fs;

/// What server.rs and proto.rs name beside them.
pub use arch::signal64;
pub use arch::vdso64;
use vma::{Layout, Vma};

/// The Storage calls used by the shipped Runtime modules. The Open host keeps
/// /data in memory; the separate file bridge tests exercise real writeback.
pub mod data {
    pub use crate::filebridge::{bridge::proto, data::update};
    use std::cell::Cell;

    std::thread_local! { static FAIL_NEXT_SYNC: Cell<bool> = const { Cell::new(false) }; }

    pub fn sync(_: &mut super::Files) -> bool {
        FAIL_NEXT_SYNC.with(|fail| !fail.replace(false))
    }

    pub(super) fn fail_next_sync() {
        FAIL_NEXT_SYNC.with(|fail| fail.set(true));
    }
}
pub mod front;
pub mod life;
pub mod syscall;
pub mod trusted_ui;

use crate::protocol::*;
use policy::Cap;
use shield::{ShieldPolicy, Subject};

/// A request to Runtime, waiting for its ticket (runtime/open/mod.rs).
pub fn request(op: u32, key: u32, value: u32) -> Message {
    request_with(op, key, value, 0)
}
pub fn request_with(op: u32, key: u32, value: u32, arg: u32) -> Message {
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

/// SHA-256 for the shipped code that takes one as a function (the phone
/// links BearSSL's; this is Storage's own, services/storage/sha256.rs).
pub fn sha256(data: &[u8]) -> [u8; 32] {
    let mut h = crate::storage::slotwrite::sha256::Sha256::new();
    h.update(data);
    h.finish()
}

/// An app Violet Agent installed (appstore.rs `Entry`, the fields the policy reads).
#[derive(Clone, Default)]
pub struct Entry {
    pub name: String,
    pub package: bool,
    /// A read-only VBDL1 bundle mounted at /apps/NAME/... (fs.rs `mount_bundle`).
    pub bundle: bool,
    pub manifest: String,
}
#[derive(Default)]
pub struct Store {
    pub entries: Vec<Entry>,
    /// The bytes of the mounted bundles' files, by path: what the phone
    /// reads from Storage through the app store's window (data.rs `AppWindow`).
    pub bundled: Vec<(String, Vec<u8>)>,
}

/// An open file description (device.rs `OpenFile`, what the front needs).
#[derive(Clone)]
pub enum File {
    Regular { path: String, flags: u32, pos: usize },
    Dir { path: String, entries: Vec<(String, bool)> },
    Device { node: String, answer: Vec<u8>, revoked: bool },
    Socket { kind: front::Sock },
}

pub struct App {
    pub pid: u32,
    pub ppid: u32,
    pub name: String,
    pub path: String,
    pub owner: String,
    pub digest: [u8; 32],
    /// Not part of the boot image (written or pushed since boot).
    pub new_hash: bool,
    pub cwd: String,
    pub space: procmgr::Space,
    pub fds: Vec<Option<File>>,
    pub exit_code: Option<i32>,
    /// When it last left the front (or started).
    pub left_ns: u64,
    pub used_ns: u64,
    /// Audio, the microphone or Bluetooth open (lifecycle.rs `Facts::reason`).
    pub reason: bool,
    pub life: lifecycle::Life,
    pub sig: signal::Proc<()>,
    pub thread: signal::Thread<()>,
    /// Signals delivered to handlers, in order: (signal, handler address).
    pub delivered: Vec<(u32, u32)>,
    /// LIFECYCLE_LOW_MEMORY events the app was sent.
    pub low_memory: u32,
    /// Scratch memory in the app for the arguments of scripted calls.
    pub scratch: u32,
    /// AT_RANDOM, the entry point and the first stack pointer, as loaded.
    pub random: [u8; 16],
    pub entry: u32,
    pub sp: u32,
    /// Last color this app presented into its own Surface (World::present).
    pub frame_color: Option<u32>,
}

/// The stand-in for runtime/open/mod.rs `Runtime`.
pub struct Runtime {
    pub k: pool::Kernel,
    pub pool: pool::Pool,
    pub fs: fs::Fs,
    pub store: Store,
    pub apps: [Option<App>; MAX_APPS],
    pub book: manifest::Book,
    pub focused: bool,
    pub foreground: Option<usize>,
    pub home: Option<usize>,
    pub next_pid: u32,
    pub entropy: entropy::Drbg,
    pub shield: ShieldPolicy,
    pub last_touch_ns: u64,
    pub life: lifecycle::Book,
    /// Launch reserve in pool pages (mod.rs RESERVE_PAGES, scaled to this pool).
    pub reserve: usize,
    /// Radio's socket slots and the resolver's table (net.rs keeps them on the phone).
    pub slots: slots::Table,
    pub names: names::Names,
    pub screen_access: snapshot::ScreenAccess,
    pub pipes: loopback::Budget,
}

impl Runtime {
    // This host runtime has no Radio service or outstanding location request.
    fn cancel_location(&mut self) {}

    /// Recompute `app.reason` from open, non-revoked hardware descriptors.
    pub fn refresh_reason(&mut self, i: usize) {
        if let Some(app) = self.apps[i].as_mut() {
            app.reason = app.fds.iter().flatten().any(|f| {
                matches!(f, File::Device { node, revoked: false, .. } if matches!(node.as_str(), "mic" | "camera" | "hci" | "bluetooth" | "audio"))
            });
        }
    }

    /// device.rs `revoke_mic`: mark open mic descriptors for `owner` revoked and
    /// drop their background execution reason immediately.
    pub fn revoke_mic(&mut self, owner: &str) {
        for i in 0..MAX_APPS {
            let matches_owner = self.apps[i].as_ref().is_some_and(|a| a.owner == owner);
            if !matches_owner {
                continue;
            }
            if let Some(app) = self.apps[i].as_mut() {
                for f in app.fds.iter_mut().flatten() {
                    if let File::Device { node, revoked, .. } = f {
                        if node == "mic" {
                            *revoked = true;
                        }
                    }
                }
            }
            self.refresh_reason(i);
        }
    }

    /// Who app `i` is to the Shield (guard.rs `subject`, as written there).
    pub fn subject(&self, i: usize) -> Subject {
        let app = self.apps[i].as_ref().unwrap();
        let shown = self.focused && self.foreground == Some(i);
        let front = shield::in_front(shown, app.pid, self.shield.pushed, self.last_touch_ns);
        Subject::derive(app.pid, &app.path, &app.owner, app.digest[..4].try_into().unwrap(), !app.new_hash, front)
    }
    /// The app a program about to start from `path` belongs to (guard.rs).
    pub fn shield_owner(&self, path: &str, digest: &[u8; 32], caller: Option<usize>) -> String {
        let parent = caller.filter(|&c| self.apps[c].is_some()).map(|c| self.subject(c)).filter(|s| s.role & shield::ROLE_CORE == 0);
        shield::owner_of(path, parent.as_ref().map(|s| s.name()), digest[..4].try_into().unwrap())
    }
    pub fn index_of(&self, pid: u32) -> Option<usize> {
        self.apps.iter().position(|a| a.as_ref().is_some_and(|a| a.pid == pid))
    }
    pub fn now(&self) -> u64 {
        clock::now_ns()
    }
}

#[test]
fn protected_data_erase_requires_durable_sync_and_preserves_other_names() {
    use crate::world::{Image, World};
    let mut world = World::boot(Image::new());
    let fs = &mut world.rt.fs;
    fs.mkdir("/data/migproof.cache").unwrap();
    fs.mkdir("/data/migproof.cache/sub").unwrap();
    for name in ["/data/migproof", "/data/migproof.cache/sub/message", "/data/migproof-other", "/data/.settings"] {
        fs.writable(name, true, true, 0).unwrap().extend_from_slice(b"fixture");
    }

    data::fail_next_sync();
    assert!(!world.rt.erase_protected_data("migproof"));
    assert!(world.rt.erase_protected_data("migproof"));
    assert!(world.rt.fs.stat("/data/migproof").is_none());
    assert!(world.rt.fs.stat("/data/migproof.cache").is_none());
    for name in ["/data/migproof-other", "/data/.settings"] {
        assert_eq!(world.rt.fs.contents(name), Some(&b"fixture"[..]));
    }
}
