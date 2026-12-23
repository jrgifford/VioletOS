//! The Open Runtime's requests to Storage that are not /data's files: the
//! volume key at boot, the eMMC facts for the log, and the installed apps'
//! extent (appstore.rs `Medium`: its sectors and its directory's tag). The
//! module that includes this one (data.rs on AArch32, which reaches Storage
//! through Runtime and the window itself; datalink.rs on AArch64, which asks
//! the file bridge to) names `Storage` (a writeback `Port`), `app_call`
//! (Runtime's APPSTORE request), `settle` and `WINDOW` (where sectors are).
use super::writeback;
use super::writeback::proto::{KeyInfo, Req, APPS_CHECK, APPS_SEAL, DISK_INFO, ENTROPY, UNLOCK};
use super::writeback::Port;
use super::{app_call, settle, Storage, WINDOW};
use crate::log;
use crate::protocol::*;
use alloc::vec::Vec;

/// The installed apps' extent (appstore.rs `Medium`): its sectors through
/// the same window, moved by Storage (mount.rs `apps`), and the directory's
/// tag (APPS_SEAL, APPS_CHECK) as filesystem requests.
pub struct AppWindow;
const APP_WINDOW_SECTORS: u32 = super::super::appstore::WINDOW_SECTORS;
impl super::super::appstore::Medium for AppWindow {
    fn sectors(&mut self) -> u32 {
        let r = app_call(GET, 0, 0);
        if r.op == OK { r.value } else { 0 }
    }
    fn read(&mut self, first: u32, count: u32, out: &mut Vec<u8>) -> bool {
        let mut at = 0;
        while at < count {
            let n = (count - at).min(APP_WINDOW_SECTORS);
            if app_call(GET, first + at, n).op != OK {
                return false;
            }
            let bytes = unsafe { core::slice::from_raw_parts(WINDOW, n as usize * 512) };
            out.extend_from_slice(bytes);
            at += n;
        }
        true
    }
    fn write(&mut self, first: u32, data: &[u8]) -> bool {
        // The window is free of the background write-back's request first.
        settle();
        for (k, chunk) in data.chunks(APP_WINDOW_SECTORS as usize * 512).enumerate() {
            let n = ((chunk.len() + 511) / 512) as u32;
            unsafe {
                core::ptr::copy_nonoverlapping(chunk.as_ptr(), WINDOW, chunk.len());
                core::ptr::write_bytes(WINDOW.add(chunk.len()), 0, n as usize * 512 - chunk.len());
            }
            let at = first + k as u32 * APP_WINDOW_SECTORS;
            let r = app_call(EXECUTE, at, n);
            if r.op != OK {
                log!("installed apps: writing sectors {}+{} answered {} ({}, {})", at, n, r.op, r.value, r.arg);
                return false;
            }
        }
        true
    }
    fn flush(&mut self) -> bool {
        app_call(EXECUTE, 0, 0).op == OK
    }
    fn seal(&mut self, generation: u32, digest: &[u8; 32]) -> Option<[u8; 32]> {
        let mut d = [0u8; 36];
        d[..4].copy_from_slice(&generation.to_le_bytes());
        d[4..].copy_from_slice(digest);
        let mut port = Storage(0);
        let a = port.call(&Req { op: APPS_SEAL, ..Req::default() }, b"", &d);
        (a.status == 0).then(|| port.data().get(..32).and_then(|t| t.try_into().ok())).flatten()
    }
    fn check(&mut self, generation: u32, digest: &[u8; 32], tag: Option<&[u8; 32]>) -> Option<(u64, u32, bool)> {
        let mut d = [0u8; 68];
        d[..4].copy_from_slice(&generation.to_le_bytes());
        d[4..36].copy_from_slice(digest);
        let n = match tag {
            Some(t) => {
                d[36..].copy_from_slice(t);
                68
            }
            None => 36,
        };
        let mut port = Storage(0);
        let a = port.call(&Req { op: APPS_CHECK, ..Req::default() }, b"", &d[..n]);
        let r = port.data();
        (a.status == 0 && r.len() >= 8).then(|| (a.value, u32::from_le_bytes(r[..4].try_into().unwrap()), r[4] != 0))
    }
}

// ---- the volume key (services/storage/mount.rs) ----

fn info(k: &KeyInfo) -> super::super::sysui::Info {
    use super::super::sysui::State;
    let state = match k.state {
        writeback::proto::OPEN => State::Open,
        writeback::proto::LOCKED => State::Locked,
        writeback::proto::WRONG => State::Wrong,
        writeback::proto::WAIT => State::Wait,
        writeback::proto::UNSURE => State::Unsure,
        _ => State::Closed,
    };
    super::super::sysui::Info { state, pin_set: k.pin_set, alnum: k.alnum, failures: k.failures, iterations: k.iterations, wait: k.wait as u64, salt: k.salt, usb: k.usb }
}
fn closed() -> super::super::sysui::Info {
    super::super::sysui::Info { state: super::super::sysui::State::Closed, ..Default::default() }
}
fn key_call(op: u32, data: &[u8]) -> Option<super::super::sysui::Info> {
    let mut last = Err(0);
    // Tried again while Storage may be starting, as `load` does.
    for _ in 0..3 {
        last = writeback::key_call(&mut Storage(0), op, data);
        if !matches!(last, Err(e) if e != writeback::ENXIO) {
            break;
        }
        super::super::sys::pause();
    }
    match last {
        Ok((k, why)) => {
            if k.formatted {
                log!("/data: volume made");
            } else if k.state == writeback::proto::CLOSED {
                log!("/data: volume closed ({})", core::str::from_utf8(&why).unwrap_or("?"));
            }
            // The metadata check (services/storage/violetfs/seal.rs) when this opened it.
            match k.seal {
                1 => log!("/data: metadata checked against the integrity record"),
                2 => log!("/data: integrity record made (none was there)"),
                3 => log!("/data: integrity record made again: a build without integrity wrote /data since"),
                _ => {}
            }
            Some(info(&k))
        }
        // Storage has no disk at all: nothing was ever kept.
        Err(writeback::ENXIO) => None,
        Err(e) => {
            log!("/data: volume key request failed ({})", e);
            Some(closed())
        }
    }
}

/// Open the volume with the root key alone (the first call at boot): a
/// volume with no passcode opens, and a first boot makes one with these
/// random bytes (Storage has no generator: without a seeded one they are
/// zeros, and Storage makes no new volume with them). None: Storage has no
/// disk. The passcode's own requests (UNLOCK with a secret, SETPIN) are
/// Display's, where the passcode is typed; Storage refuses them from here
/// (services/storage/mount.rs `may`).
pub fn unlock(entropy: &mut super::super::entropy::Drbg) -> Option<super::super::sysui::Info> {
    let mut data = [0u8; ENTROPY];
    let _ = entropy.fill(&mut data);
    let r = key_call(UNLOCK, &data);
    wipe(&mut data);
    log_card();
    r
}

/// The eMMC's RPMB and boot partition facts, as the driver read them from
/// EXT_CSD at start (Storage's DISK_INFO; nothing on QEMU).
/// docs/hardware-root-of-trust.md reads this line.
fn log_card() {
    let mut port = Storage(0);
    let a = port.call(&Req { op: DISK_INFO, ..Req::default() }, b"", &[]);
    let c = port.data();
    if a.status != 0 || c.len() < 16 || c.iter().all(|b| *b == 0) {
        return;
    }
    log!(
        "storage: eMMC EXT_CSD rev {}, RPMB {} KiB (RPMB_SIZE_MULT {}), REL_WR_SEC_C {}, WR_REL_PARAM {:#04x}, PARTITION_SUPPORT {:#04x}, PARTITION_CONFIG {:#04x}, BOOT_SIZE_MULT {}, BOOT_WP {:#04x}, BOOT_WP_STATUS {:#04x}, PARTITION_SETTING_COMPLETED {}, USER_WP {:#04x}, PRE_EOL {}, life {}/{}, DMA {}, AES {}",
        c[0], c[1] as u32 * 128, c[1], c[2], c[3], c[4], c[5], c[6], c[7], c[8], c[9], c[10], c[11], c[12], c[13],
        // emmc.rs `dma::state`.
        ["off", "on", "off (check mismatch)", "off (check failed)", "off (runs failed)"].get(c[14] as usize).unwrap_or(&"?"),
        // Storage's XTS: the CPU's AES instructions or the bitsliced code.
        if c[15] == 1 { "instructions" } else { "bitsliced" }
    );
    rate_line(c);
}

/// What the eMMC driver's multi-block runs moved since start and how fast
/// (DISK_INFO's second 16 bytes), when it changed since the last line: the
/// loop asks every stats period while the write-back is idle.
pub fn log_rate() {
    let mut port = Storage(0);
    let a = port.call(&Req { op: DISK_INFO, ..Req::default() }, b"", &[]);
    if a.status == 0 {
        rate_line(port.data());
    }
}
static mut LAST_RATE: [u32; 4] = [0; 4];
fn rate_line(c: &[u8]) {
    if c.len() < 32 {
        return;
    }
    let w = |k: usize| u32::from_le_bytes([c[16 + 4 * k], c[17 + 4 * k], c[18 + 4 * k], c[19 + 4 * k]]);
    let now = [w(0), w(1), w(2), w(3)];
    let last = unsafe { &mut *core::ptr::addr_of_mut!(LAST_RATE) };
    if now == *last || now == [0; 4] {
        return;
    }
    *last = now;
    let kib_s = |sectors: u32, ms: u32| sectors as u64 * 512 * 1000 / 1024 / ms.max(1) as u64;
    // And what checking installed bundles' chunks cost (bundle.rs `hashed`).
    #[cfg(target_os = "none")]
    let (bytes, ns) = super::super::bundle::sealed::hashed();
    #[cfg(not(target_os = "none"))]
    let (bytes, ns) = (0u64, 0u64);
    log!(
        "storage: eMMC runs read {} KiB in {} ms ({} KiB/s), wrote {} KiB in {} ms ({} KiB/s); bundle chunks checked {} KiB in {} ms",
        now[0] / 2, now[1], kib_s(now[0], now[1]), now[2] / 2, now[3], kib_s(now[2], now[3]), bytes / 1024, ns / 1_000_000
    );
}

fn wipe(b: &mut [u8]) {
    for x in b.iter_mut() {
        unsafe { core::ptr::write_volatile(x, 0) };
    }
}


// Narrow credential calls use the existing Storage lane. They never pass a
// file path or a user-selected identity, and the response window is wiped.
#[cfg(target_os = "none")]
pub fn credential_call(op:u32, epoch:u32, payload:&[u8], expected:usize)->Option<(u32,Vec<u8>)> {
    let mut port=Storage(0);
    let answer=port.call(&Req{op,epoch,..Req::default()},b"",payload);
    let bytes=port.data();
    let result=if answer.status==0 && answer.epoch!=0 && (epoch==0||answer.epoch==epoch)
        && answer.value==0 && !answer.more && bytes.len()==expected {
        Some((answer.epoch,Vec::from(bytes)))
    } else { None };
    super::wipe_credential_window();
    result
}
