//! The Open Runtime's side of the Bluetooth service (component 23,
//! services/bluetooth/server.rs), on AArch64: what hci.rs and btlink.rs are
//! on AArch32, as requests (services/bluetooth/proto.rs) to the process
//! that runs the HCI multiplexer and the host.
//!
//! This process maps none of the HCI pages Radio shares, cannot read or
//! forge a link key and never sees the pairing prompt's answer: Display
//! hands that to the service. It forwards an app's /dev/violet/hci and /dev/violet/bluetooth
//! calls, naming the app (its pid) as the owner, and the service refuses a
//! request about a client that owner did not open. What it keeps is what
//! forwarding needs: its own handle for each client it opened (the app's
//! file holds that handle), each one's readiness for one pass of its loop,
//! and the controller's state from the last pass. It ticks the service
//! each pass while a client is open or the service asks for another pass,
//! and a few times a second otherwise; a tick's answer brings the service's
//! log lines (logged here, as the host's always were), a HID device's
//! input for the app in front, and the bond store's comings and goings
//! (`Bonds`: /data/.bluetooth-sealed, which this process carries to the
//! file bridge, services/files, under its own name). The service seals the store
//! with a key only Storage and it hold, and loads none it did not seal.
//!
//! The names and signatures are hci.rs's (module `hci`) and btlink.rs's
//! (module `btlink`), so device.rs and syscall.rs call them unchanged.
use crate::protocol::Message;
use alloc::vec::Vec;

#[path = "../../services/bluetooth/proto.rs"]
pub mod proto;
use proto::*;

/// How requests travel: the service's endpoint and the shared window on
/// the phone, the service's own code in memory on a host (tests/integration).
pub trait Link {
    fn call(&mut self, m: Message) -> Message;
    fn window(&mut self) -> &mut [u8];
}

#[cfg(target_os = "none")]
mod wire {
    use super::proto::WINDOW;
    use crate::protocol::Message;
    /// supervisor.c OPEN_SLOT_BT, OPEN_BT_WINDOW.
    const SLOT: u32 = 19;
    const WINDOW_VA: usize = 0x091a_0000;
    pub struct Wire;
    #[cfg(not(no_bluetooth))]
    impl super::Link for Wire {
        fn call(&mut self, m: Message) -> Message {
            m.call(SLOT)
        }
        fn window(&mut self) -> &mut [u8] {
            unsafe { core::slice::from_raw_parts_mut(WINDOW_VA as *mut u8, WINDOW) }
        }
    }
    /// An image built without the Bluetooth service (VIOLET_NO_BLUETOOTH=1,
    /// image/packages/build.py): the supervisor granted no endpoint in SLOT
    /// and mapped no window, so neither is touched. Every request is
    /// answered ENETDOWN here, which callers already take as "the service
    /// does not answer": the controller reads as off and opens fail.
    #[cfg(no_bluetooth)]
    impl super::Link for Wire {
        fn call(&mut self, _: Message) -> Message {
            let _ = (SLOT, WINDOW_VA, WINDOW);
            super::proto::answer(Err(super::proto::ENETDOWN))
        }
        fn window(&mut self) -> &mut [u8] {
            &mut []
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
    /// This thread's service (each host test has its own phone).
    pub fn set(link: Box<dyn super::Link>) {
        LINK.with(|l| *l.borrow_mut() = Some(link));
        super::forget_state();
    }
    pub fn with<R>(f: impl FnOnce(&mut dyn super::Link) -> R) -> R {
        LINK.with(|l| f(l.borrow_mut().as_mut().expect("no Bluetooth service on this thread").as_mut()))
    }
}
#[cfg(not(target_os = "none"))]
use host::with;

/// The bond store's way to /data (the one function the move of the file
/// system out of this process changes).
pub trait Bonds {
    /// The sealed store's bytes (Some(empty) when there is none yet); None while /data is closed.
    fn load(&mut self) -> Option<Vec<u8>>;
    fn save(&mut self, bytes: &[u8]);
}

/// A client this process opened: the service's number for it, the app it
/// was opened for, and the service's start it belongs to.
#[derive(Clone, Copy)]
struct Entry {
    remote: u8,
    pid: u32,
    epoch: u32,
    /// HCI_POLL's or BT_POLL's answer this pass.
    polled: Option<u32>,
}
const HANDLES: usize = 16;

struct State {
    hci: [Option<Entry>; HANDLES],
    bt: [Option<Entry>; HANDLES],
    /// The service's starts seen (an EIO answer: it faulted and started again).
    epoch: u32,
    /// The last tick's words: STATUS's value, bonds, multiplexer clients.
    status: [u32; 3],
    /// The service asked for the next pass; when the last tick was.
    again: bool,
    ticked_ns: u64,
    data: bool,
}
const FRESH: State = State { hci: [None; HANDLES], bt: [None; HANDLES], epoch: 0, status: [0; 3], again: true, ticked_ns: 0, data: false };
#[cfg(target_os = "none")]
struct Shared(core::cell::UnsafeCell<State>);
#[cfg(target_os = "none")]
unsafe impl Sync for Shared {}
#[cfg(target_os = "none")]
static STATE: Shared = Shared(core::cell::UnsafeCell::new(FRESH));
#[cfg(target_os = "none")]
fn state() -> &'static mut State {
    unsafe { &mut *STATE.0.get() }
}
/// On a host, one per thread (each test is a phone).
#[cfg(not(target_os = "none"))]
fn state() -> &'static mut State {
    std::thread_local!(static STATE: core::cell::UnsafeCell<State> = const { core::cell::UnsafeCell::new(FRESH) });
    STATE.with(|s| unsafe { &mut *s.get() })
}
#[cfg(not(target_os = "none"))]
fn forget_state() {
    *state() = FRESH;
}

/// A tick at least this often while nothing is open (the bond store, a
/// bonded keyboard's return): the service asks for every pass it needs.
const IDLE_TICK_NS: u64 = 250_000_000;

fn call(m: Message) -> Message {
    let r = with(|l| l.call(m));
    // The service faulted on this request and the supervisor started it
    // again (services/bluetooth/process.rs): its clients are gone, and so
    // are the handles this process holds for them.
    if r.op == EIO as u32 {
        let s = state();
        s.epoch = s.epoch.wrapping_add(1);
        s.status = [0; 3];
        s.again = true;
        crate::log!("bluetooth: the Bluetooth service faulted and was started again ({} since boot): that request failed (EIO); open Bluetooth devices end, the host reads its bonds again", s.epoch);
    }
    r
}
fn put(bytes: &[u8]) -> u32 {
    with(|l| {
        let w = l.window();
        let n = bytes.len().min(w.len());
        w[..n].copy_from_slice(&bytes[..n]);
        n as u32
    })
}
fn get(n: usize) -> Vec<u8> {
    with(|l| {
        let w = l.window();
        w[..n.min(w.len())].to_vec()
    })
}
/// The live entry behind handle `c` (one of the service's current start).
fn live(table: &[Option<Entry>; HANDLES], c: u8) -> Option<Entry> {
    table.get(c as usize).copied().flatten().filter(|e| e.epoch == state().epoch)
}
fn stale(table: &[Option<Entry>; HANDLES], c: u8) -> bool {
    table.get(c as usize).copied().flatten().is_some_and(|e| e.epoch != state().epoch)
}
fn opened(table: &mut [Option<Entry>; HANDLES], remote: u8, pid: u32) -> Option<u8> {
    let epoch = state().epoch;
    let i = table.iter().position(|e| e.is_none())?;
    table[i] = Some(Entry { remote, pid, epoch, polled: None });
    Some(i as u8)
}

/// What the service said in the last pass: its STATUS value, bonds, clients.
fn status() -> [u32; 3] {
    state().status
}

/// /dev/violet/hci: hci.rs's calls, forwarded.
pub mod hci {
    use super::proto::*;
    use super::{call, get, live, opened, put, stale, state};
    use alloc::vec::Vec;

    pub mod mux {
        /// Why a write was refused (the multiplexer's `Refusal`).
        #[derive(Debug, PartialEq, Clone, Copy)]
        pub enum Refusal {
            Invalid,
            Denied,
            Full,
        }
    }
    use mux::Refusal;

    /// The controller is on (as the service said in the last pass).
    pub fn up() -> bool {
        super::status()[0] & UP != 0
    }
    /// Whether any app has /dev/violet/hci open.
    pub fn is_open() -> bool {
        (0..super::HANDLES as u8).any(|c| live(&state().hci, c).is_some())
    }
    /// A client for process `pid` of app `app` (`system`: a core app of the
    /// boot image), or None when the multiplexer has no place for it.
    pub fn open(pid: u32, app: &[u8], system: bool) -> Option<u8> {
        let n = put(&app[..app.len().min(32)]);
        let r = call(request(HCI_OPEN, pid, system as u32, n));
        let c = result(&r).ok()?;
        let h = opened(&mut state().hci, c as u8, pid);
        if h.is_none() {
            call(request(HCI_CLOSE, pid, c, 0));
        }
        h
    }
    pub fn close(c: u8) {
        if let Some(e) = live(&state().hci, c) {
            call(request(HCI_CLOSE, e.pid, e.remote as u32, 0));
        }
        if let Some(slot) = state().hci.get_mut(c as usize) {
            *slot = None;
        }
    }
    /// The service's tick does the multiplexer's clean-up (btlink::tick).
    pub fn tick() {}
    fn poll(c: u8) -> u32 {
        let Some(e) = live(&state().hci, c) else { return 0 };
        if let Some(v) = e.polled {
            return v;
        }
        let v = result(&call(request(HCI_POLL, e.pid, e.remote as u32, 0))).unwrap_or(0);
        if let Some(Some(slot)) = state().hci.get_mut(c as usize) {
            slot.polled = Some(v);
        }
        v
    }
    fn unpolled(c: u8) {
        if let Some(Some(slot)) = state().hci.get_mut(c as usize) {
            slot.polled = None;
        }
    }
    /// Readable; also once the service has started again (the read then ends the file).
    pub fn readable(c: u8) -> bool {
        stale(&state().hci, c) || poll(c) & READABLE != 0
    }
    pub fn writable(c: u8) -> bool {
        poll(c) & WRITABLE != 0
    }
    /// One packet for client `c`, cut to `max` bytes, if one is waiting.
    /// After the service started again: an empty one (the end of the file).
    pub fn take(c: u8, max: usize) -> Option<Vec<u8>> {
        if stale(&state().hci, c) {
            return Some(Vec::new());
        }
        let e = live(&state().hci, c)?;
        unpolled(c);
        let r = call(request(HCI_TAKE, e.pid, e.remote as u32, max.min(WINDOW) as u32));
        result(&r).ok().map(|n| get(n as usize))
    }
    /// One packet from client `c`.
    pub fn send(c: u8, p: &[u8]) -> Result<(), Refusal> {
        let e = live(&state().hci, c).ok_or(Refusal::Invalid)?;
        if p.len() > WINDOW {
            return Err(Refusal::Invalid);
        }
        unpolled(c);
        let n = put(p);
        match result(&call(request(HCI_SEND, e.pid, e.remote as u32, n))) {
            Ok(_) => Ok(()),
            Err(EAGAIN) => Err(Refusal::Full),
            Err(EPERM) => Err(Refusal::Denied),
            Err(_) => Err(Refusal::Invalid),
        }
    }
}

/// /dev/violet/bluetooth and the host's pass: btlink.rs's calls, forwarded.
pub mod btlink {
    use super::proto::*;
    use super::{call, get, live, opened, put, stale, state, Bonds};
    use alloc::vec::Vec;

    /// /data is read (mod.rs at boot, or `open_data` after the passcode).
    pub fn data_ready() {
        state().data = true;
    }
    /// The host is ready, and how many bonds it keeps (the last pass's word).
    pub fn status() -> (bool, usize) {
        let s = super::status();
        (s[0] & READY != 0, s[1] as usize)
    }
    /// A client for process `pid` of app `app` (`system`: it holds the system
    /// capability). None before the bond store is read, or when the host has
    /// no place for it.
    pub fn open(pid: u32, system: bool, app: &[u8]) -> Option<u8> {
        let n = put(&app[..app.len().min(32)]);
        let c = result(&call(request(BT_OPEN, pid, system as u32, n))).ok()?;
        let h = opened(&mut state().bt, c as u8, pid);
        if h.is_none() {
            call(request(BT_CLOSE, pid, c, 0));
        }
        h
    }
    pub fn close(c: u8) {
        if let Some(e) = live(&state().bt, c) {
            call(request(BT_CLOSE, e.pid, e.remote as u32, 0));
        }
        if let Some(slot) = state().bt.get_mut(c as usize) {
            *slot = None;
        }
    }
    pub fn readable(c: u8) -> bool {
        if stale(&state().bt, c) {
            return true;
        }
        let Some(e) = live(&state().bt, c) else { return false };
        if let Some(v) = e.polled {
            return v & READABLE != 0;
        }
        let v = result(&call(request(BT_POLL, e.pid, e.remote as u32, 0))).unwrap_or(0);
        if let Some(Some(slot)) = state().bt.get_mut(c as usize) {
            slot.polled = Some(v);
        }
        v & READABLE != 0
    }
    /// The next line for client `c`, newline ended, cut to `max` bytes.
    /// After the service started again: an empty one (the end of the file).
    pub fn read(c: u8, max: usize) -> Option<Vec<u8>> {
        if stale(&state().bt, c) {
            return Some(Vec::new());
        }
        let e = live(&state().bt, c)?;
        if let Some(Some(slot)) = state().bt.get_mut(c as usize) {
            slot.polled = None;
        }
        let n = result(&call(request(BT_READ, e.pid, e.remote as u32, max.min(WINDOW) as u32))).ok()?;
        Some(get(n as usize))
    }
    /// Command lines from client `c` (a write larger than the window goes
    /// in pieces, cut at line ends).
    pub fn write(c: u8, data: &[u8]) {
        let Some(e) = live(&state().bt, c) else { return };
        let mut rest = data;
        while !rest.is_empty() {
            let mut n = rest.len().min(WINDOW);
            if n < rest.len() {
                n = rest[..n].iter().rposition(|&b| b == b'\n').map_or(n, |i| i + 1);
            }
            let sent = put(&rest[..n]);
            call(request(BT_WRITE, e.pid, e.remote as u32, sent));
            rest = &rest[n..];
        }
        if let Some(Some(slot)) = state().bt.get_mut(c as usize) {
            slot.polled = None;
        }
    }
    /// A line from the Mac (sysui.rs lets only USB give `bt`): the service's
    /// own client for the cable; its answers come back as "bt-usb: ..." lines.
    pub fn usb(line: &str) -> bool {
        let n = put(line.as_bytes());
        let ok = result(&call(request(USB, 0, 0, n))) == Ok(1);
        state().again = true;
        ok
    }

    /// One tick of the service: its log lines go to this process's log,
    /// HID input comes back as events (timestamp_us, kind, code, x, y,
    /// value) for the app in front, and the bond store goes through `bonds`.
    /// Done each pass while a client is open or the service asked for the
    /// next pass, and every IDLE_TICK_NS otherwise.
    pub fn pass(bonds: &mut dyn Bonds, data_open: bool, now_ns: u64) -> Vec<(u64, u16, u16, i32, i32, i32)> {
        let s = state();
        let open = (0..super::HANDLES as u8).any(|c| live(&s.hci, c).is_some() || live(&s.bt, c).is_some());
        if !open && !s.again && now_ns.wrapping_sub(s.ticked_ns) < super::IDLE_TICK_NS {
            return Vec::new();
        }
        s.ticked_ns = now_ns;
        for e in s.hci.iter_mut().chain(s.bt.iter_mut()).flatten() {
            e.polled = None;
        }
        let r = call(request(TICK, 0, (data_open as u32) * DATA_OPEN, 0));
        let Ok(v) = result(&r) else {
            state().again = true;
            return Vec::new();
        };
        let st = state();
        st.status = [word(&r, 0), word(&r, 1), word(&r, 2)];
        st.again = v & AGAIN != 0;
        let mut events = Vec::new();
        let records = get(r.arg as usize);
        let mut at = 0;
        while at + 3 <= records.len() {
            let (kind, n) = (records[at], u16::from_le_bytes([records[at + 1], records[at + 2]]) as usize);
            let Some(body) = records.get(at + 3..at + 3 + n) else { break };
            match kind {
                LOG => crate::log!("{}", alloc::string::String::from_utf8_lossy(body)),
                INPUT => events.extend(event_of(body)),
                _ => {}
            }
            at += 3 + n;
        }
        if v & WANT_STORE != 0 && data_open {
            if let Some(b) = bonds.load() {
                let n = put(&b[..b.len().min(WINDOW)]);
                call(request(STORE_GIVE, 0, 0, n));
                state().again = true;
            }
        }
        if v & SAVE_STORE != 0 {
            if let Ok(n) = result(&call(request(STORE_TAKE, 0, 0, 0))) {
                bonds.save(&get(n as usize));
            }
        }
        events
    }

    /// The service's first answer (mod.rs's boot line): the controller on,
    /// or None when it does not answer.
    pub fn boot() -> Option<bool> {
        let r = call(request(STATUS, 0, 0, 0));
        let v = result(&r).ok()?;
        state().status = [v, word(&r, 0), word(&r, 1)];
        Some(v & UP != 0)
    }

    /// Emulator test images only (cfg bt_fault_probe): the service faults
    /// on a request, the supervisor starts it alone again; that request's
    /// answer (EIO), and whether the next is answered.
    #[cfg(bt_fault_probe)]
    pub fn probe_fault() -> (i32, bool) {
        let got = result(&call(request(PROBE_FAULT, 0, 0, 0))).err().unwrap_or(0);
        (got, boot().is_some())
    }

    /// One pass of the runtime's loop (mod.rs `poll_runtime`): the service's
    /// tick, with /data/.bluetooth as the bond store, and a HID device's
    /// input for the app on screen, never under system UI (the lock screen,
    /// the passcode pad, a prompt): there it is dropped.
    #[cfg(target_os = "none")]
    pub fn tick(rt: &mut super::super::Runtime) {
        use super::super::{abi, sys, trusted_ui, vfs};
        // /data is the file bridge's on AArch64 (vfs.rs): `with` and
        // `replace` carry the store there under the runtime's own name. The
        // bridge can fail a call (EIO for the one in flight when it faults),
        // so "no store yet" is only a clean ENOENT: on any other failure the
        // service is not answered and asks again on a later pass. A store
        // the service handed over (STORE_TAKE, its copy gone) that could not
        // be written is kept here and written again each pass until it is.
        static mut UNSAVED: Option<Vec<u8>> = None;
        fn unsaved() -> &'static mut Option<Vec<u8>> {
            unsafe { &mut *core::ptr::addr_of_mut!(UNSAVED) }
        }
        struct Files<'a>(&'a mut vfs::Files);
        impl Files<'_> {
            fn write(&mut self, bytes: &[u8]) -> bool {
                let now = (sys::now_ns() / 1_000_000_000) as u32;
                self.0.replace(BONDS_FILE, bytes, now)
            }
        }
        impl Bonds for Files<'_> {
            fn load(&mut self) -> Option<Vec<u8>> {
                if let Some(pending) = unsaved().as_ref() {
                    return Some(pending.clone());
                }
                match self.0.with(BONDS_FILE, |b| b.to_vec()) {
                    Some(b) => Some(b),
                    None if self.0.absent(BONDS_FILE) => Some(Vec::new()),
                    None => None,
                }
            }
            fn save(&mut self, bytes: &[u8]) {
                if !self.write(bytes) {
                    *unsaved() = Some(bytes.to_vec());
                } else {
                    *unsaved() = None;
                }
            }
        }
        let data = state().data && trusted_ui::opened();
        if data {
            if let Some(pending) = unsaved().take() {
                let mut files = Files(&mut rt.fs);
                if !files.write(&pending) {
                    *unsaved() = Some(pending);
                }
            }
        }
        let events = pass(&mut Files(&mut rt.fs), data, sys::now_ns());
        if events.is_empty() {
            return;
        }
        let covered = trusted_ui::covers();
        if let Some(f) = (rt.focused && !covered).then_some(rt.foreground).flatten() {
            for (timestamp_us, kind, code, x, y, value) in events {
                rt.event(f, abi::InputEvent { timestamp_us, kind, code, x, y, value });
            }
        }
    }

    /// The bond store's file, as the service sealed it (services/bluetooth/
    /// server.rs `seal`). Not the in-runtime host's /data/.bluetooth
    /// (bluetooth.rs BONDS_FILE: AArch32, and older images), which the
    /// service never loads: an image of either kind keeps its own bonds.
    pub const BONDS_FILE: &str = "/data/.bluetooth-sealed";
}
