//! The Open Runtime's side of the file bridge (component 29, services/files),
//! on AArch64: what data.rs is on AArch32, as requests (services/files/
//! proto.rs) to the process that runs data.rs and holds /data.
//!
//! This process holds no Storage capability: it maps neither Storage's
//! window nor /data's files, and Runtime takes no Storage request from it.
//! It forwards an app's file calls under /data (vfs.rs), naming the app (its
//! owner and the manifest it runs under), and the bridge applies the
//! policy's path rule to them before it touches /data. The background
//! write-back runs there, one pass per pass of this loop (`flush`); an
//! app's fsync waits as before (Wait::Sync), its answer asked for each pass.
//! What is still this process's goes through the bridge, which relays it to
//! Storage: the volume key at boot (UNLOCK, DISK_INFO) and the installed
//! apps' extent and its tag (volume.rs: SECTORS, APPS_SEAL, APPS_CHECK).
//! Full-system updates (update.rs) are the bridge's own work: it writes the
//! staged pieces it holds into the inactive boot slot (`update`).
//!
//! The names are data.rs's, so mod.rs, syscall.rs, device.rs, power.rs,
//! guard.rs, appstore.rs and update.rs call them as they do on AArch32.
use super::fs::{Stat, S_IFDIR, S_IFMT};
use super::{Files, Who};
use crate::protocol::Message;
use alloc::string::String;
use alloc::vec::Vec;

#[path = "../../services/files/proto.rs"]
pub mod proto;
use proto::*;
#[path = "../../services/storage/writeback.rs"]
pub mod writeback;
use writeback::proto::{encode_raw, Req, REPLY};
use writeback::Reply;

pub const DIR: &str = "/data";

/// How requests travel: the bridge's endpoint and the shared window on the
/// phone, the bridge's own code in memory on a host (tests/integration).
pub trait Link {
    fn call(&mut self, m: Message) -> Message;
    fn window(&mut self) -> &mut [u8];
}

#[cfg(target_os = "none")]
mod wire {
    use super::proto::WINDOW;
    use crate::protocol::Message;
    /// supervisor.c OPEN_SLOT_FILES, sys.rs FILES_WINDOW.
    const SLOT: u32 = 27;
    pub struct Wire;
    impl super::Link for Wire {
        fn call(&mut self, m: Message) -> Message {
            m.call(SLOT)
        }
        fn window(&mut self) -> &mut [u8] {
            unsafe { core::slice::from_raw_parts_mut(super::super::sys::FILES_WINDOW as *mut u8, WINDOW) }
        }
    }
    pub fn with<R>(f: impl FnOnce(&mut dyn super::Link) -> R) -> R {
        f(&mut Wire)
    }
}
#[cfg(target_os = "none")]
use wire::with;

#[cfg(not(target_os = "none"))]
pub mod host {
    use std::cell::RefCell;
    std::thread_local!(static LINK: RefCell<Option<Box<dyn super::Link>>> = RefCell::new(None));
    /// This thread's bridge (each host test has its own phone).
    pub fn set(link: Box<dyn super::Link>) {
        LINK.with(|l| *l.borrow_mut() = Some(link));
        *super::state() = super::FRESH;
    }
    pub fn with<R>(f: impl FnOnce(&mut dyn super::Link) -> R) -> R {
        LINK.with(|l| f(l.borrow_mut().as_mut().expect("no file bridge on this thread").as_mut()))
    }
}
#[cfg(not(target_os = "none"))]
use host::with;

/// What this side keeps (single-threaded, as the Open Runtime is).
struct State {
    /// The write-back's state in the last answer (proto.rs KEPT ...).
    flags: u32,
    /// The bridge's starts in the last answer; a new number is a restart.
    starts: u32,
    /// Restarts seen (EIO answers to the request in flight).
    restarts: u32,
    /// /data was loaded (`load`), so a restarted bridge loads it again.
    loaded: bool,
}
const FRESH: State = State { flags: 0, starts: 0, restarts: 0, loaded: false };
#[cfg(target_os = "none")]
struct Shared(core::cell::UnsafeCell<State>);
#[cfg(target_os = "none")]
unsafe impl core::marker::Sync for Shared {}
#[cfg(target_os = "none")]
static STATE: Shared = Shared(core::cell::UnsafeCell::new(FRESH));
#[cfg(target_os = "none")]
fn state() -> &'static mut State {
    unsafe { &mut *STATE.0.get() }
}
#[cfg(not(target_os = "none"))]
fn state() -> &'static mut State {
    std::thread_local!(static STATE: core::cell::UnsafeCell<State> = const { core::cell::UnsafeCell::new(FRESH) });
    STATE.with(|s| unsafe { &mut *s.get() })
}

fn window<R>(f: impl FnOnce(&mut [u8]) -> R) -> R {
    with(|l| f(l.window()))
}
fn raw(m: Message) -> Message {
    let r = with(|l| l.call(m));
    state().flags = r.key;
    r
}
/// One request. When the answer says the bridge has started again since the
/// last one (it faulted, the supervisor started it alone; this request, the
/// one it was serving, is EIO), /data is read into it again before anything
/// else is asked: what was not yet written back when it faulted is lost,
/// what fsync said was stored is not.
fn call(m: Message) -> Message {
    let r = raw(m);
    // An error: what the bridge logged about it (it has no log page).
    if r.op != 0 && m.op != NOTES {
        let n = raw(request(NOTES, 0, 0, &[])).value as usize;
        if n > 0 {
            window(|win| {
                for line in String::from_utf8_lossy(&win[..n.min(win.len())]).lines() {
                    crate::log!("files: {}", line);
                }
            });
        }
    }
    let s = state();
    if r.arg != s.starts {
        let first = s.starts == 0;
        s.starts = r.arg;
        if !first {
            s.restarts = s.restarts.wrapping_add(1);
            let again = if s.loaded { Some(raw(request(LOAD, 0, 0, &[]))) } else { None };
            note_restart(s.restarts, again.map(|a| (a.value, word(&a, 0) as i32)));
        }
    }
    r
}
#[cfg(target_os = "none")]
fn note_restart(n: u32, again: Option<(u32, i32)>) {
    match again {
        Some((files, status)) => crate::log!("files: the file bridge faulted and was started again ({} since boot): that request failed (EIO); /data read again: {} saved files, status {}", n, files, status),
        None => crate::log!("files: the file bridge faulted and was started again ({} since boot): that request failed (EIO)", n),
    }
}
#[cfg(not(target_os = "none"))]
fn note_restart(n: u32, again: Option<(u32, i32)>) {
    crate::log!("files: the file bridge faulted and was started again ({} since boot): that request failed (EIO); /data read again: {:?}", n, again);
}
/// The bridge's start count in its last answer (0 before any answer).
pub fn starts() -> u32 {
    state().starts
}
/// Times the bridge was started again after a fault.
pub fn restarts() -> u32 {
    state().restarts
}
/// Emulator test images only: make the bridge fault on a request (proto.rs
/// PROBE_FAULT). What that request got.
#[cfg(any(files_fault_probe, not(target_os = "none")))]
pub fn probe_fault() -> i32 {
    call(request(PROBE_FAULT, 0, 0, &[])).op as i32
}

/// A request about `path` (and `path2`) for `who`, with `data`.
fn about(op: u32, who: &Who, path: &str, path2: &str, data: &[u8], value: u32, w: &[u32]) -> Message {
    let p = Paths { owner: &who.owner, origin: who.origin, manifest: &who.manifest, path, path2 };
    match window(|win| put(win, &p, data)) {
        Some(n) => call(request(op, value, n as u32, w)),
        None => proto::answer(Err(ENAMETOOLONG)),
    }
}
fn lo(v: u64) -> u32 {
    v as u32
}
fn hi(v: u64) -> u32 {
    (v >> 32) as u32
}
fn wide(m: &Message, i: usize) -> u64 {
    word(m, i) as u64 | (word(m, i + 1) as u64) << 32
}

// ---- files under /data (vfs.rs) ----

/// The bridge answered that `path` does not exist (ENOENT), as opposed to
/// any other failure (EIO after a fault in the bridge, say).
pub fn absent(who: &Who, path: &str) -> bool {
    about(STAT, who, path, "", &[], 0, &[]).op == ENOENT as u32
}
pub fn stat(who: &Who, path: &str) -> Option<Stat> {
    let r = about(STAT, who, path, "", &[], 0, &[]);
    (r.op == 0).then(|| Stat { mode: word(&r, 0), size: wide(&r, 1), mtime: word(&r, 3), inode: wide(&r, 4) })
}
/// At most `len` bytes from `offset`: None if it is not a file the app may read.
pub fn read_at(who: &Who, path: &str, offset: u64, len: usize) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let want = (len - out.len()).min(DATA_MAX);
        let at = offset.saturating_add(out.len() as u64);
        let r = about(READ, who, path, "", &[], 0, &[lo(at), hi(at)]);
        let r = about_read(r, want, &mut out)?;
        if r == 0 || out.len() >= len {
            return Some(out);
        }
    }
}
fn about_read(r: Message, want: usize, out: &mut Vec<u8>) -> Option<usize> {
    if r.op != 0 {
        return None;
    }
    let n = (r.value as usize).min(want).min(DATA_MAX);
    window(|win| out.extend_from_slice(&win[..n]));
    Some(n)
}
/// The whole file.
pub fn read(who: &Who, path: &str) -> Option<Vec<u8>> {
    let size = stat(who, path).filter(|s| s.mode & S_IFMT != S_IFDIR)?.size;
    read_at(who, path, 0, usize::try_from(size).ok()?)
}
pub fn create(who: &Who, path: &str, create: bool, truncate: bool, now: u32) -> bool {
    about(CREATE, who, path, "", &[], create as u32 | (truncate as u32) << 1, &[now]).op == 0
}
pub fn write_at(who: &Who, path: &str, at: u64, append: bool, data: &[u8], now: u32) -> Result<u64, i32> {
    let mut end = at;
    let mut first = true;
    for piece in data.chunks(DATA_MAX) {
        // After the first piece each goes where the last ended (an append included).
        let (offset, appending) = if first { (at, append) } else { (end, false) };
        first = false;
        let r = about(WRITE, who, path, "", piece, 0, &[lo(offset), hi(offset), now, appending as u32]);
        end = result(&r).map(|v| v as u64 | (word(&r, 0) as u64) << 32)?;
    }
    if data.is_empty() {
        let r = about(WRITE, who, path, "", &[], 0, &[lo(at), hi(at), now, append as u32]);
        end = result(&r).map(|v| v as u64 | (word(&r, 0) as u64) << 32)?;
    }
    Ok(end)
}
pub fn resize(who: &Who, path: &str, len: u64, now: u32) -> Result<(), i32> {
    result(&about(RESIZE, who, path, "", &[], 0, &[lo(len), hi(len), now])).map(|_| ())
}
pub fn mkdir(who: &Who, path: &str) -> Result<(), i32> {
    result(&about(MKDIR, who, path, "", &[], 0, &[])).map(|_| ())
}
pub fn unlink(who: &Who, path: &str, dir: bool) -> Result<(), i32> {
    result(&about(UNLINK, who, path, "", &[], dir as u32, &[])).map(|_| ())
}
pub fn rename(who: &Who, from: &str, to: &str) -> Result<(), i32> {
    result(&about(RENAME, who, from, to, &[], 0, &[])).map(|_| ())
}
/// The names in a folder the app may see (none if it may not see the folder).
pub fn list(who: &Who, path: &str) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    let mut from = 0;
    loop {
        let r = about(LIST, who, path, "", &[], from, &[]);
        if r.op != 0 {
            return out;
        }
        let n = (word(&r, 0) as usize).min(DATA_MAX);
        window(|win| out.extend(names(&win[..n]).map(|(name, dir)| (String::from(name), dir))));
        if r.value == 0 || r.value <= from {
            return out;
        }
        from = r.value;
    }
}
/// Unlike the ordinary UI listing, an installer erasure may not interpret
/// a failed or truncated listing as an empty namespace.
pub fn list_checked(who: &Who, path: &str) -> Option<Vec<(String, bool)>> {
    let mut out = Vec::new();
    let mut from = 0;
    loop {
        let r = about(LIST, who, path, "", &[], from, &[]);
        if r.op != 0 { return None; }
        let n = word(&r, 0) as usize;
        if n > DATA_MAX { return None; }
        let page = window(|win| {
            let mut at = 0;
            let mut page = Vec::new();
            while at < n {
                let dir = *win.get(at)?;
                let len = *win.get(at + 1)? as usize;
                if dir > 1 || len == 0 || at + 2 + len > n { return None; }
                let name = core::str::from_utf8(&win[at + 2..at + 2 + len]).ok()?;
                if name == "." || name == ".." || name.contains('/') || name.contains('\0') { return None; }
                page.push((String::from(name), dir != 0));
                at += 2 + len;
            }
            Some(page)
        })?;
        out.extend(page);
        if r.value == 0 { return Some(out); }
        if r.value <= from || n == 0 { return None; }
        from = r.value;
    }
}

/// Does the volume hold exactly `data` for the runtime's own file `path`?
pub fn stored(path: &str, data: &[u8]) -> bool {
    data.len() <= DATA_MAX && about(STORED, &Who::RUNTIME, path, "", data, 0, &[]).value == 1
}

// ---- the write-back: data.rs's names ----

/// Read /data into the bridge (data.rs `load`). True if all of it was read
/// (or Storage has no data volume): only then does a missing file mean it
/// is not stored, which the passcode depends on (trusted_ui.rs `boot`).
pub fn load(_fs: &mut Files) -> bool {
    let r = call(request(LOAD, 0, 0, &[]));
    let status = if r.op == 0 { word(&r, 0) as i32 } else { r.op as i32 };
    state().loaded = true;
    crate::log!("/data: {} saved files, status {}", r.value, status);
    status == 0 || status == writeback::ENXIO
}
/// Write back every changed file now, however long it takes (the runtime's
/// own saves). True if all of them are on the volume and committed.
pub fn sync(_fs: &mut Files) -> bool {
    call(request(SYNC, 0, 0, &[])).value == 1
}
pub enum Sync {
    Now(i32),
    Later(u32),
}
/// fsync and fdatasync of `scope`, or sync (None), for app slot `app`
/// (data.rs `fsync`; the bridge runs that one).
pub fn fsync(_fs: &mut Files, who: &Who, scope: Option<&str>, app: usize, now_ns: u64) -> Sync {
    if scope.is_some_and(|s| s != DIR && !s.starts_with("/data/")) {
        return Sync::Now(0); // nothing outside /data is ever stored (as data.rs)
    }
    let r = about(FSYNC, who, scope.unwrap_or(""), "", &[], 0, &[lo(now_ns), hi(now_ns), app as u32]);
    match r.op {
        0 if r.value == 1 => Sync::Later(word(&r, 0)),
        0 => Sync::Now(word(&r, 0) as i32),
        e => Sync::Now(e as i32),
    }
}
/// The answer to the sync `id` of app slot `app`, once the write-back has it.
pub fn answer(id: u32, app: usize) -> Option<i32> {
    let r = call(request(ANSWER, id, app as u32, &[]));
    match r.op {
        0 if r.value == 1 => Some(word(&r, 0) as i32),
        0 => None,
        e => Some(e as i32),
    }
}
pub fn wanted() -> bool {
    state().flags & WANTED != 0
}
pub fn kept() -> bool {
    state().flags & KEPT != 0
}
pub fn busy() -> bool {
    state().flags & BUSY != 0
}
pub fn waiting() -> bool {
    state().flags & WAITING != 0
}
/// One pass of the background write-back, in the bridge: one request handed
/// to Runtime's Storage lane there, or one answer heard (data.rs `flush`).
pub fn flush(_fs: &mut Files) {
    call(request(PASS, 0, 0, &[]));
}
/// Nothing to wait for here: the bridge waits for its own write-back's
/// request before it uses Storage's window for anything else.
pub fn settle() {}

// ---- what is still this process's, relayed to Storage (volume.rs) ----

/// Where sectors and Storage's answers are: the window shared with the bridge.
#[cfg(target_os = "none")]
pub const WINDOW: *mut u8 = super::sys::FILES_WINDOW as *mut u8;

/// Storage's answer to a request the bridge relays (proto.rs RELAY).
pub struct Storage(pub usize);
impl writeback::Port for Storage {
    fn call(&mut self, r: &Req, path: &[u8], data: &[u8]) -> Reply {
        self.0 = 0;
        let n = window(|win| unsafe { encode_raw(win.as_mut_ptr(), r, path, data) });
        let a = call(request(RELAY, 0, n as u32, &[]));
        if a.op != 0 {
            return Reply { status: a.op as i32, epoch: 0, value: 0, more: false };
        }
        self.0 = (word(&a, 5) as usize).min(WINDOW_BYTES - REPLY);
        Reply { status: word(&a, 0) as i32, epoch: word(&a, 1), value: wide(&a, 2), more: word(&a, 4) != 0 }
    }
    fn data(&self) -> &[u8] {
        let n = self.0;
        // The window outlives the answer it holds until the next request.
        window(|win| unsafe { core::slice::from_raw_parts(win.as_ptr().add(REPLY), n) })
    }
}
const WINDOW_BYTES: usize = proto::WINDOW;
/// One request to Storage through Runtime (APPSTORE: the installed apps'
/// extent; never the inactive boot slot), which the bridge makes, with the
/// sectors through the window both ways: Runtime's answer.
pub fn app_call(op: u32, first: u32, count: u32) -> Message {
    let r = call(request(SECTORS, first, count, &[op]));
    if r.op != 0 {
        return Message::error(crate::protocol::OFFLINE);
    }
    let mut m = Message::new(word(&r, 0), 0, word(&r, 1));
    m.arg = word(&r, 2);
    m
}

/// Sectors [first, first + count) of the installed apps' extent asked of
/// Storage, not waited for (proto.rs SECTORS_SEND: the bridge sends the
/// request and returns; runtime/open/pagein.rs): `app_take` has them. False
/// while an earlier one is not taken, or if the bridge refused.
pub fn app_send(first: u32, count: u32) -> bool {
    let r = call(request(SECTORS_SEND, first, count, &[]));
    r.op == 0 && r.value == 1
}
/// The answer to `app_send` (SECTORS_TAKE): None while Storage reads;
/// Some(true) with the sectors in `out`; Some(false) if the read failed,
/// none was asked, or the bridge started again since.
pub fn app_take(out: &mut Vec<u8>) -> Option<bool> {
    let r = call(request(SECTORS_TAKE, 0, 0, &[]));
    match (r.op, r.value) {
        (0, 0) => None,
        (0, 1) => {
            let n = (word(&r, 0) as usize).min(WINDOW_BYTES);
            out.clear();
            window(|win| out.extend_from_slice(&win[..n]));
            Some(true)
        }
        _ => Some(false),
    }
}

/// A full-system update's step (proto.rs UPDATE: `step`, the staging file
/// `path` for UPDATE_WRITE, words `w`), which the bridge does itself:
/// Runtime's answer and the bridge's value (the sectors written), or Err
/// with the bridge's refusal (ENOENT: nothing staged; EINVAL: a bad piece
/// or number).
pub fn update(step: u32, path: &str, w: &[u32]) -> Result<(Message, u32), i32> {
    let r = about(UPDATE, &Who::RUNTIME, path, "", &[], step, w);
    if r.op != 0 {
        return Err(r.op as i32);
    }
    let mut m = Message::new(word(&r, 0), 0, word(&r, 1));
    m.arg = word(&r, 2);
    Ok((m, r.value))
}

#[cfg(target_os = "none")]
#[path = "volume.rs"]
mod volume;
#[cfg(target_os = "none")]
pub use volume::{log_rate, unlock, AppWindow};

#[cfg(target_os = "none")]
pub fn wipe_credential_window() { window(|win| { for b in win { unsafe { core::ptr::write_volatile(b,0) } } }); }
#[cfg(target_os = "none")]
pub use volume::credential_call;
