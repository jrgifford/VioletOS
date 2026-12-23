//! /data's volume on Storage's disk: where it is (once and for all), the
//! filesystem server on it (vfs.rs), and the disk driver lent to them.
//! Compiled into Storage (storage.rs) and, unchanged, into the host tests
//! over the stand-in driver (tests/block.rs), so the adapter that runs on
//! the device is the one the tests drive.
//!
//! The record. Two copies, in sectors `RECORD` and `RECORD + 1` of the
//! first megabyte (after the flat files of files.rs, inside the small
//! volume's eight header sectors, which the header itself (sectors 0 and 1)
//! does not use, and unused on a disk whose volume is elsewhere): "the data
//! volume is at this place", and once the open apps' old files went into
//! it, "done". It is written before the volume is first formatted, so a
//! format that was cut short is done again in the same place. After "done"
//! it changes only back to "not done", just before an old volume is erased
//! and made again (below), so that a re-make cut short is a first boot
//! again and is finished then. From then on (extent.rs `decide`):
//!   - /data is served from that place only. A boot that cannot reach it
//!     (a failed read of the claimed userdata, a smaller disk) serves
//!     nothing: ENODEV, the phone stays locked, nothing is written.
//!   - That volume is never formatted again and the old files are never
//!     moved in again: a volume that is gone is "DATA LOST", not a new
//!     empty /data (no passcode) or the old slots' stale secrets.
//!   - A volume made in the first megabyte stays there when a larger
//!     extent is offered later (userdata claimed): moving /data is not done.
//! Losing both copies of the record and the volume's header and superblock
//! together brings back the first-boot path; the slots themselves are left
//! readable for an older system image (README, "What is not done").
//!
//! A disk that is there but has no room for a volume, or whose record
//! cannot be read, answers ENODEV too: only a disk that is not there at all
//! answers OFFLINE (which the runtime reads as "nothing was ever kept").
//!
//! The key. The volume is encrypted (volume.rs, crypt/), so nothing is
//! served until the Open Runtime's first UNLOCK (vfsproto.rs) brings random
//! bytes and, if a passcode is set, the passcode secret. Then:
//!   - the device root key: on QEMU the provisioning blob's page
//!     (`set_root`); on the handset two sectors of the first megabyte
//!     (`ROOT_SECTOR`), made from the runtime's random bytes the first time
//!     (`disk_root`). Not hardware-bound: whoever has the disk has that key,
//!     and only the passcode protects the volume from them.
//!   - the key block (crypt::params): with no passcode the root key alone
//!     unwraps the volume key; with one, LOCKED until the lock screen sends
//!     it, each attempt counted on the disk before it is checked.
//!   - fail closed: a key block that does not verify, a header of ours with
//!     no key block, no root key: CLOSED, nothing served, nothing formatted.
//!     The only volumes ever made over something are an earlier build's
//!     unencrypted one (its header says so; it is erased, never mounted)
//!     and, on the handset, one whose root key was made just now (nothing
//!     under the old key can ever be read again). In this order, each step
//!     flushed: the record back to "not done", the old slots zeroed, the
//!     old volume's header and first megabyte zeroed, the new root key
//!     written, the new volume made, the record "done". A cut anywhere
//!     leaves either the old volume (and it is erased again) or nothing
//!     (and it is a first boot), never "DATA LOST".
//! The installed apps' extent goes through the same volume key's APPS
//! cipher (`apps`): unreadable, as /data, until the volume is open.
use super::crypt::{self, PinSecret, RootKey, Throttle, VolumeKey};
use super::violetfs::{crc32, SealEvent};
use super::vfsproto::{self as proto, KeyInfo};
use super::volume::{self, Head};
use super::{legacy, vfs};
use crate::block::extent::{self, Place};
use crate::block::Disk;
use crate::blockdev::BlockDev;

#[path = "credential/mod.rs"]
pub mod credential;
#[path = "credential_store.rs"]
mod credential_store;

#[path = "records.rs"]
mod records;
pub use records::{record, parse, RECORD, ROOT_SECTOR};
use records::{root_sector, parse_root};
/// The record (the first copy that is one: it is written first). `Err`: a
/// copy could not be read.
fn read_record(d: &mut Disk) -> Result<Option<(Place, bool)>, ()> {
    let a = d.read(RECORD)?;
    let b = d.read(RECORD + 1)?;
    Ok(parse(&a).or(parse(&b)))
}
fn write_record(d: &mut Disk, p: Place, done: bool) -> Result<(), ()> {
    for copy in 0..2 {
        d.commit(RECORD + copy, &mut record(p, done))?;
    }
    Ok(())
}

/// The disk as the filesystem sees it: the data extent, through the driver
/// lent for the length of one call (null between calls: every access fails).
#[derive(Clone)]
pub struct Extent(*mut *mut Disk);
impl Extent {
    fn disk(&self) -> Result<&mut Disk, ()> {
        unsafe { (*self.0).as_mut() }.ok_or(())
    }
}
impl BlockDev for Extent {
    fn sectors(&self) -> u64 {
        self.disk().map_or(0, |d| d.data_sectors() as u64)
    }
    // Whole runs go to the driver, which moves them with multi-block commands.
    fn read(&mut self, lba: u64, buf: &mut [u8]) -> Result<(), ()> {
        if buf.len() % 512 != 0 {
            return Err(());
        }
        self.disk()?.data_read_run(lba as usize, buf)
    }
    fn write(&mut self, lba: u64, buf: &[u8]) -> Result<(), ()> {
        if buf.len() % 512 != 0 {
            return Err(());
        }
        self.disk()?.data_write_run(lba as usize, buf)
    }
    fn flush(&mut self) -> Result<(), ()> {
        self.disk()?.flush()
    }
}
/// The open apps' old files, for the one move into the filesystem.
struct Slots(*mut *mut Disk);
impl vfs::Legacy for Slots {
    fn file(&mut self, slot: u32, out: &mut [u8]) -> Result<Option<([u8; 16], usize)>, ()> {
        legacy::file(Extent(self.0).disk()?, slot, out)
    }
}

/// The installed apps' extent, as the APPS cipher sees it (sector numbers
/// within the extent are the tweaks).
struct Apps(*mut *mut Disk);
impl BlockDev for Apps {
    fn sectors(&self) -> u64 {
        Extent(self.0).disk().map_or(0, |d| d.app_sectors() as u64)
    }
    fn read(&mut self, lba: u64, buf: &mut [u8]) -> Result<(), ()> {
        if buf.len() % 512 != 0 {
            return Err(());
        }
        Extent(self.0).disk()?.app_read_run(lba as usize, buf)
    }
    fn write(&mut self, lba: u64, buf: &[u8]) -> Result<(), ()> {
        if buf.len() % 512 != 0 {
            return Err(());
        }
        Extent(self.0).disk()?.app_write_run(lba as usize, buf)
    }
    fn flush(&mut self) -> Result<(), ()> {
        Extent(self.0).disk()?.flush()
    }
}

/// The handset's root key, made from `random` the first time: (key, made
/// now). Two sectors that hold one byte value throughout are "never made";
/// any other content that is not a copy is damage, and nothing is made over
/// it. A key found is put back in a copy that differs; a key made now is
/// not written here: `commit_root` writes it once the old volume (if any)
/// is erased, so a cut before that makes a new one again.
pub fn disk_root(d: &mut Disk, random: &[u8; 32]) -> Result<(RootKey, bool), &'static [u8]> {
    let mut copies = [[0u8; 512]; 2];
    for (k, c) in copies.iter_mut().enumerate() {
        *c = d.read(ROOT_SECTOR + k).map_err(|_| b"DATA ROOT READ" as &[u8])?;
    }
    let found = [parse_root(&copies[0]), parse_root(&copies[1])];
    let key = match found {
        [Some(k), _] | [None, Some(k)] => k,
        [None, None] if copies.iter().all(|c| c.iter().all(|b| *b == c[0])) => {
            if random.iter().all(|b| *b == random[0]) {
                return Err(b"DATA NO ENTROPY");
            }
            return Ok((RootKey::new(random), true));
        }
        _ => return Err(b"DATA ROOT DAMAGED"),
    };
    let mut want = root_sector(key.expose());
    for k in 0..2 {
        if copies[k] != want {
            d.commit(ROOT_SECTOR + k, &mut want).map_err(|_| b"DATA ROOT WRITE" as &[u8])?;
        }
    }
    crypt::wipe(&mut want);
    Ok((key, false))
}
/// Write a root key `disk_root` made: both copies, each flushed.
pub fn commit_root(d: &mut Disk, key: &RootKey) -> Result<(), &'static [u8]> {
    let mut want = root_sector(key.expose());
    let r = (0..2).try_for_each(|k| d.commit(ROOT_SECTOR + k, &mut want.clone()));
    crypt::wipe(&mut want);
    r.map_err(|_| b"DATA ROOT WRITE" as &[u8])
}

/// The label of the Bluetooth service's sealing key (services/bluetooth/
/// server.rs: its bond store, which travels through the Open Runtime).
pub const BLUETOOTH_SEAL: &[u8] = b"violet bluetooth seal v1";

/// Where the device root key comes from.
pub enum Root {
    /// None this boot (QEMU with no blob): the volume stays closed.
    Missing,
    /// Handed over by the platform (QEMU's provisioning blob).
    Given(RootKey),
    /// Kept on this disk (the handset, `disk_root`).
    OnDisk,
    /// Fogona: old encrypted developer images used the loader blob.
    OnDiskOrLegacy(RootKey),
}

/// Keep it where it does not move (a static; a Box in the tests): the
/// filesystem's device points at `lent`.
pub struct Mount {
    pub vfs: vfs::Vfs<Extent>,
    lent: *mut Disk,
    /// Where /data is this boot and whether it may still be made there
    /// (`place`); None once refused.
    place: Option<(Place, bool)>,
    root: Root,
    preserve_plain_volume: bool,
    /// The volume key, once the volume is open.
    key: Option<VolumeKey>,
    credential: credential_store::StorageVault,
    throttle: Throttle,
}

/// What a key request answers: the state, the lock screen's info, and for
/// CLOSED why (Storage's diagnostic).
pub struct Answer {
    pub info: KeyInfo,
    why: [u8; 24],
    why_len: usize,
}
impl Answer {
    pub fn why(&self) -> &[u8] {
        &self.why[..self.why_len]
    }
}
fn answer(state: u64, p: Option<crypt::Params>, text: &[u8]) -> Answer {
    let mut why = [0u8; 24];
    let why_len = text.len().min(24);
    why[..why_len].copy_from_slice(&text[..why_len]);
    let mut info = KeyInfo { state, ..KeyInfo::default() };
    if let Some(p) = p {
        info.pin_set = p.pin_set;
        info.alnum = p.alnum;
        info.failures = p.failures;
        info.iterations = p.pin_iterations;
        info.salt = p.pin_salt;
        info.usb = p.usb && state == proto::OPEN;
    }
    Answer { info, why, why_len }
}
fn closed(why: &[u8]) -> Answer {
    answer(proto::CLOSED, None, why)
}

/// What an installed-apps request could not do.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AppsError {
    Denied,
    Offline,
}

/// Who sent a request to the filesystem server (storage.rs, by badge).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Caller {
    /// The Open Runtime, through Runtime's worker and the 64 KiB window.
    Runtime,
    /// Display, the trusted UI (system/compositor/server.rs), through its own page.
    Display,
    /// The isolated Fingerprint service (services/fingerprint/), restricted to `.fp.db`.
    Fingerprint,
}

pub fn may(who: Caller, r: &proto::Req, data: usize) -> bool {
    use credential::wire::*;
    if matches!(r.op, VAULT_WRAP | VAULT_UNWRAP | VAULT_EPOCH | VAULT_REWRAP | VAULT_VALIDATE) { return who == Caller::Runtime; }
    if r.op == VAULT_LOCK { return who == Caller::Display; }
    let key = matches!(r.op, proto::UNLOCK | proto::SETPIN | proto::USB_ACCESS);
    let apps = r.op == proto::APPS_SEAL || r.op == proto::APPS_CHECK || r.op == proto::DISK_INFO;
    match who {
        Caller::Display => key,
        Caller::Runtime => !key || (r.op == proto::UNLOCK && data == proto::ENTROPY) || apps,
        Caller::Fingerprint => matches!(
            r.op,
            proto::HELLO | proto::STAT | proto::READ | proto::PUT | proto::WRITE | proto::RENAME | proto::REMOVE | proto::COMMIT
        ),
    }
}

/// The app store directory's tag: over its generation and digest, under
/// the volume's integrity key.
fn apps_mac(fs: &super::violetfs::Fs<volume::Stack<Extent>>, generation: u32, digest: &[u8]) -> Option<[u8; 32]> {
    fs.mac(crate::blockdev::MAC_APPS, &[b"VioletOS app store v1", &generation.to_le_bytes(), digest])
}

impl Mount {
    pub const fn new() -> Self {
        Self::with_plain_volume_policy(cfg!(preserve_plain_volume))
    }
    pub const fn with_plain_volume_policy(preserve_plain_volume: bool) -> Self {
        Mount { vfs: vfs::Vfs::new(), lent: core::ptr::null_mut(), place: None, root: Root::Missing, preserve_plain_volume, key: None, credential: credential_store::StorageVault::new(), throttle: Throttle::new() }
    }
    pub fn set_root(&mut self, root: Root) {
        self.credential.detach();
        self.root = root;
    }
    /// Why /data is not served, for Storage's diagnostic: empty while it is,
    /// or while it waits for the runtime's UNLOCK or the passcode.
    pub fn diag(&self) -> &[u8] {
        match self.vfs.diag() {
            b"DATA LOCKED" => b"",
            why => why,
        }
    }
    /// The volume is open (its key is known).
    pub fn is_open(&self) -> bool {
        self.key.is_some()
    }
    /// A key for another component's own sealing, HMAC(device root key,
    /// `label`), once the volume is open (the root key is known then, on
    /// the handset too); None before. storage.rs hands BLUETOOTH_SEAL's to
    /// the Bluetooth service.
    pub fn derived(&self, label: &[u8]) -> Option<[u8; 32]> {
        match &self.root {
            Root::Given(k) if self.is_open() => Some(crypt::hmac(k.expose(), &[label])),
            _ => None,
        }
    }
    fn lend<T>(&mut self, d: &mut Disk, work: impl FnOnce(&mut Self, *mut *mut Disk) -> T) -> T {
        self.lent = d;
        let at = core::ptr::addr_of_mut!(self.lent);
        let r = work(self, at);
        self.lent = core::ptr::null_mut();
        r
    }
    /// At startup: find or place the volume. Nothing is served until the
    /// runtime's UNLOCK (`key`). Returns what is wrong for the diagnostic,
    /// empty when the volume is waiting for its key.
    pub fn open(&mut self, d: &mut Disk) -> &[u8] {
        match place(d) {
            Err(why) => self.vfs.refuse(why),
            Ok((p, fresh)) => {
                d.use_data(p);
                self.place = Some((p, fresh));
                self.vfs.refuse(b"DATA LOCKED");
                return b"";
            }
        }
        self.vfs.diag()
    }
    /// Answer the request `who` sent in the first `len` bytes of `win`, in
    /// `win`. False: `who` may not send it (`may`), and nothing was done.
    /// `now`: seconds since boot (the passcode's back-off).
    ///
    /// The window is shared with the caller, which can change it while this
    /// runs (the Open Runtime has threads of its own). So the request is
    /// decoded once, `may` judges that copy, and a key request's data is
    /// copied out before it is used; nothing is read from the window again.
    /// A file request is decoded again by vfs.rs, which serves no key request
    /// (one rewritten into one in between is refused there, EINVAL).
    pub fn serve(&mut self, d: &mut Disk, win: &mut [u8], len: usize, now: u64, who: Caller) -> bool {
        let Some((r, parts)) = proto::decode(win, len) else {
            if who != Caller::Runtime {
                return false;
            }
            self.lend(d, |m, _| m.vfs.serve(win, len));
            return true;
        };
        let (a, b) = parts[3];
        if !may(who, &r, b - a) {
            return false;
        }
        if matches!(r.op, credential::wire::VAULT_WRAP | credential::wire::VAULT_UNWRAP | credential::wire::VAULT_LOCK | credential::wire::VAULT_EPOCH | credential::wire::VAULT_REWRAP | credential::wire::VAULT_VALIDATE) {
            let badge = match who {
                Caller::Runtime => credential_store::Badge::Runtime,
                Caller::Display => credential_store::Badge::Display,
                Caller::Fingerprint => credential_store::Badge::Fingerprint,
            };
            let key = if self.vfs.credential_ready() { self.key.as_ref() } else { None };
            return credential_store::serve(win, len, self.vfs.epoch, badge, key, &mut self.credential);
        }
        if who == Caller::Fingerprint {
            let path = &win[parts[0].0..parts[0].1];
            let path2 = &win[parts[1].0..parts[1].1];
            let caller_who = &win[parts[2].0..parts[2].1];
            let ok_path = match r.op {
                proto::HELLO | proto::COMMIT => path.is_empty() && path2.is_empty(),
                proto::STAT | proto::READ | proto::PUT => path == b".fp.db" && path2.is_empty(),
                proto::WRITE => path == b".fp.db.tmp" && path2.is_empty(),
                proto::RENAME => path == b".fp.db.tmp" && path2 == b".fp.db",
                proto::REMOVE => (path == b".fp.db" || path == b".fp.db.tmp") && path2.is_empty(),
                _ => false,
            };
            if !ok_path || !caller_who.is_empty() {
                return false;
            }
            self.lend(d, |m, _| m.vfs.serve(win, len));
            return true;
        }
        if r.op == proto::DISK_INFO {
            win[proto::REPLY..proto::REPLY + 16].copy_from_slice(&d.card_info());
            win[proto::REPLY + 16..proto::REPLY + 32].copy_from_slice(&d.rate());
            proto::reply(win, 0, 0, 0, 32, false);
            return true;
        }
        if r.op == proto::APPS_SEAL || r.op == proto::APPS_CHECK {
            let mut data = [0u8; proto::APPS_DATA + 32];
            let n = (b - a).min(data.len());
            data[..n].copy_from_slice(&win[a..a + n]);
            // The record's write goes through the filesystem's device: the disk is lent for it.
            self.lend(d, |m, _| m.apps_tag(r.op, &data[..n], win));
            return true;
        }
        if !matches!(r.op, proto::UNLOCK | proto::SETPIN | proto::USB_ACCESS) {
            self.lend(d, |m, _| m.vfs.serve(win, len));
            return true;
        }
        let a = if r.op == proto::USB_ACCESS {
            let byte = if b - a == 1 { win[a] } else { 2 };
            match byte {
                0 | 1 => self.usb_access(d, byte == 1),
                _ => closed(b"DATA BAD REQUEST"),
            }
        } else if b - a < proto::ENTROPY {
            closed(b"DATA BAD REQUEST")
        } else {
            let mut data = [0u8; proto::SETPIN_LEN];
            let n = (b - a).min(data.len());
            data[..n].copy_from_slice(&win[a..a + n]);
            let a = if r.op == proto::UNLOCK { self.unlock(d, &data[..n], now) } else { self.set_pin(d, &data[..n], now) };
            crypt::wipe(&mut data);
            a
        };
        // A fresh Display-originated successful unlock independently opens
        // credential access. Runtime's boot UNLOCK can never do so.
        if who == Caller::Display && r.op == proto::UNLOCK {
            let exact = parts[..3].iter().all(|(start,end)| start==end)
                && ((b - parts[3].0 == proto::ENTROPY && !a.info.pin_set)
                    || b - parts[3].0 == proto::ENTROPY + 32);
            if exact && a.info.state == proto::OPEN {
                let _ = self.credential.display_verified_unlock(credential_store::Badge::Display, self.key.as_ref());
            } else {
                let _ = self.credential.display_lock(credential_store::Badge::Display);
            }
        }
        // The request's secrets are gone from the window too.
        win[..len].fill(0);
        a.info.encode(&mut win[proto::REPLY..proto::REPLY + proto::KEYINFO]);
        let why = a.why();
        win[proto::REPLY + proto::KEYINFO..][..why.len()].copy_from_slice(why);
        proto::reply(win, 0, 0, a.info.state, proto::KEYINFO + why.len(), false);
        true
    }

    /// The device root key, the first time from where `root` says.
    /// (key, made just now).
    fn root_key(&mut self, d: &mut Disk, random: &[u8; 32]) -> Result<(RootKey, bool), &'static [u8]> {
        match &self.root {
            Root::Missing => Err(b"DATA NO ROOT KEY"),
            Root::Given(k) => Ok((RootKey::new(k.expose()), false)),
            Root::OnDisk | Root::OnDiskOrLegacy(_) => {
                // A key made now is kept once it is on the disk (unlock_lent).
                let (k, made) = disk_root(d, random)?;
                if made {
                    if let Root::OnDiskOrLegacy(legacy) = &self.root {
                        let legacy = RootKey::new(legacy.expose());
                        let encrypted = self.lend(d, |_, at| volume::head(&mut Extent(at)))?;
                        if matches!(encrypted, Head::Ours(_)) {
                            // A missing on-disk key must never trigger a reformat.
                            let authenticated = self.lend(d, |_, at| crypt::params(&mut volume::keyed(Extent(at)), &legacy).is_ok());
                            if !authenticated { return Err(b"DATA ROOT LOST"); }
                            self.root = Root::Given(RootKey::new(legacy.expose()));
                            return Ok((legacy, false));
                        }
                    }
                } else {
                    self.root = Root::Given(RootKey::new(k.expose()));
                }
                Ok((k, made))
            }
        }
    }

    /// UNLOCK: open the volume, or check a passcode once it is open.
    fn unlock(&mut self, d: &mut Disk, data: &[u8], now: u64) -> Answer {
        let random: &[u8; proto::ENTROPY] = data[..proto::ENTROPY].try_into().unwrap();
        let secret = data.get(proto::ENTROPY..proto::ENTROPY + 32).map(|s| PinSecret::new(s.try_into().unwrap()));
        let a = match self.root_key(d, random[48..80].try_into().unwrap()) {
            Ok((root, new_root)) => self.lend(d, |m, at| m.unlock_lent(at, &root, new_root, random, secret.as_ref(), now)),
            Err(why) => closed(why),
        };
        if a.info.state == proto::CLOSED && self.key.is_none() {
            // Storage's diagnostic says why /data is not served.
            self.vfs.refuse(a.why());
        }
        a
    }
    fn unlock_lent(&mut self, at: *mut *mut Disk, root: &RootKey, new_root: bool, random: &[u8; proto::ENTROPY], secret: Option<&PinSecret>, now: u64) -> Answer {
        let mut keyed = volume::keyed(Extent(at));
        if let Some(open) = self.key.as_ref() {
            // The lock screen's check: counted on the disk, then compared.
            return match crypt::unlock(&mut keyed, root, secret, &mut self.throttle, now) {
                Ok(k) if crypt::same(k.expose(), open.expose()) => answer(proto::OPEN, crypt::params(&mut keyed, root).ok(), b""),
                Ok(_) => closed(b"DATA KEY CHANGED"),
                Err(e) => self.refused(e, &mut keyed, root),
            };
        }
        let Some((p, mut fresh)) = self.place else { return closed(self.vfs.diag()) };
        let mut raw = Extent(at);
        let head = match volume::head(&mut raw) {
            Ok(h) => h,
            Err(why) => return closed(why),
        };
        // Fogona bring-up images used this same volume for saved networks and files.
        if self.preserve_plain_volume && head == Head::Plain {
            return closed(b"DATA NEEDS MIGRATION");
        }
        let params = crypt::params(&mut keyed, root);
        let present = head != Head::None || params != Err(crypt::Error::Blank);
        let mut made = false;
        let key = if head == Head::Plain || (new_root && present) {
            // An earlier build's plaintext volume, or one under a root key
            // that is gone: erased, never mounted, and made again empty.
            // First the record goes back to "not done", so a re-make that
            // is cut short (power, watchdog, a failed write) is a first boot
            // next time and is simply done again; then the old files'
            // slots, then the volume (a cut before its header is gone sees
            // it again and starts over), then a new root key, then the new
            // volume, and "done" once it is mounted.
            if !fresh && raw.disk().and_then(|d| write_record(d, p, false)).is_err() {
                return closed(b"DATA PLACE WRITE");
            }
            fresh = true;
            self.place = Some((p, true));
            if raw.disk().and_then(|d| legacy::erase(d)).is_err() || volume::erase(&mut raw).is_err() {
                return closed(b"DATA ERASE");
            }
            if let Err(why) = self.keep_root(&mut raw, root, new_root) {
                return closed(why);
            }
            made = true;
            let mut e: [u8; 48] = random[..48].try_into().unwrap();
            crypt::format(&mut keyed, root, &mut e)
        } else {
            match (head, params) {
                (_, Ok(kb)) => {
                    if kb.pin_set && secret.is_none() {
                        // The delay the stored count asks starts now, as
                        // the lock screen's does: the first passcode it
                        // sends after it is not held a second time.
                        self.throttle.prime(kb.failures, now);
                        return answer(proto::LOCKED, Some(kb), b"");
                    }
                    crypt::unlock(&mut keyed, root, secret, &mut self.throttle, now)
                }
                (Head::Ours(_), Err(crypt::Error::Io)) => return closed(b"DATA KEY READ"),
                (Head::Ours(_), Err(_)) => return closed(b"DATA KEY"),
                // Nothing made here yet (or making it was cut short): the
                // first boot.
                (_, Err(crypt::Error::Io)) => return closed(b"DATA KEY READ"),
                (_, Err(_)) if fresh => {
                    if let Err(why) = self.keep_root(&mut raw, root, new_root) {
                        return closed(why);
                    }
                    made = true;
                    let mut e: [u8; 48] = random[..48].try_into().unwrap();
                    crypt::format(&mut keyed, root, &mut e)
                }
                (_, Err(_)) => return closed(b"DATA LOST"),
            }
        };
        let key = match key {
            Ok(k) => k,
            Err(crypt::Error::Invalid) => return closed(b"DATA NO ENTROPY"),
            Err(e) => return self.refused(e, &mut keyed, root),
        };
        let mut old = Slots(at);
        let legacy: Option<&mut dyn vfs::Legacy> = if fresh { Some(&mut old) } else { None };
        if !self.vfs.attach(Extent(at), key.expose(), legacy, made) {
            return closed(self.vfs.diag());
        }
        // The old files are in: they never go into another volume.
        // (If this write fails the next boot finds them moved anyway.)
        if fresh {
            if let Ok(d) = raw.disk() {
                let _ = write_record(d, p, true);
            }
            self.place = Some((p, false));
        }
        self.key = Some(key);
        let mut a = answer(proto::OPEN, crypt::params(&mut keyed, root).ok(), b"");
        a.info.formatted = made;
        a.info.seal = match self.vfs.fs().seal.event {
            SealEvent::Off => 0,
            SealEvent::Checked => 1,
            SealEvent::First => 2,
            SealEvent::Reanchored => 3,
        };
        a
    }
    /// A root key made this boot goes on the disk before anything is made
    /// under it; from then on it is the one in use.
    fn keep_root(&mut self, raw: &mut Extent, root: &RootKey, new_root: bool) -> Result<(), &'static [u8]> {
        if new_root {
            commit_root(raw.disk().map_err(|_| b"DATA ROOT WRITE" as &[u8])?, root)?;
            self.root = Root::Given(RootKey::new(root.expose()));
        }
        Ok(())
    }
    /// The answer to a passcode that was not taken.
    fn refused(&mut self, e: crypt::Error, keyed: &mut volume::Part<Extent>, root: &RootKey) -> Answer {
        let p = crypt::params(keyed, root).ok();
        match e {
            crypt::Error::WrongPin { failures } => {
                let mut a = answer(proto::WRONG, p, b"");
                a.info.failures = failures;
                a.info.wait = crypt::backoff_secs(failures) as u32;
                a
            }
            crypt::Error::Wait { secs } => {
                let mut a = answer(proto::WAIT, p, b"");
                a.info.wait = secs.min(u32::MAX as u64) as u32;
                a
            }
            crypt::Error::PinNeeded => answer(proto::LOCKED, p, b""),
            crypt::Error::Io => closed(b"DATA KEY READ"),
            _ => closed(b"DATA KEY"),
        }
    }

    /// SETPIN: set, change or remove the passcode of the open volume.
    fn set_pin(&mut self, d: &mut Disk, data: &[u8], now: u64) -> Answer {
        if self.key.is_none() || data.len() != proto::SETPIN_LEN {
            return closed(b"DATA NOT OPEN");
        }
        let random: &[u8; proto::ENTROPY] = data[..proto::ENTROPY].try_into().unwrap();
        let (root, _) = match self.root_key(d, random[48..80].try_into().unwrap()) {
            Ok(r) => r,
            Err(why) => return closed(why),
        };
        let rest = &data[proto::ENTROPY..];
        let flags = proto::le32(rest, 0);
        let iterations = proto::le32(rest, 4);
        let salt: [u8; 16] = rest[8..24].try_into().unwrap();
        let old = (flags & proto::KEY_OLD != 0).then(|| PinSecret::new(rest[24..56].try_into().unwrap()));
        let new = (flags & proto::KEY_NEW != 0).then(|| PinSecret::new(rest[56..88].try_into().unwrap()));
        let kek_salt: [u8; 16] = random[80..96].try_into().unwrap();
        self.lend(d, |m, at| {
            let mut keyed = volume::keyed(Extent(at));
            let pin = new.as_ref().map(|secret| crypt::NewPin { secret, salt, iterations, alnum: flags & proto::KEY_ALNUM != 0 });
            match crypt::set_pin(&mut keyed, &root, old.as_ref(), pin.as_ref(), &kek_salt, &mut m.throttle, now) {
                Ok(()) => answer(proto::OPEN, crypt::params(&mut keyed, &root).ok(), b""),
                Err(crypt::Error::Io) => answer(proto::UNSURE, crypt::params(&mut keyed, &root).ok(), b"DATA KEY WRITE"),
                Err(crypt::Error::Invalid) => closed(b"DATA PIN INVALID"),
                Err(e) => m.refused(e, &mut keyed, &root),
            }
        })
    }

    /// USB_ACCESS: kept in the key block, which needs the volume open.
    fn usb_access(&mut self, d: &mut Disk, on: bool) -> Answer {
        let Root::Given(root) = &self.root else { return closed(b"DATA NOT OPEN") };
        if self.key.is_none() {
            return closed(b"DATA NOT OPEN");
        }
        let root = RootKey::new(root.expose());
        self.lend(d, |_, at| {
            let mut keyed = volume::keyed(Extent(at));
            let kept = crypt::set_access(&mut keyed, &root, on);
            let p = crypt::params(&mut keyed, &root).ok();
            match kept {
                Ok(()) if p.is_some() => answer(proto::OPEN, p, b""),
                _ => answer(proto::UNSURE, p, b"DATA KEY WRITE"),
            }
        })
    }

    /// APPS_SEAL and APPS_CHECK (vfsproto.rs): the installed apps'
    /// directory tag and its generation in /data's integrity record. The
    /// answer goes into `win`.
    fn apps_tag(&mut self, op: u32, data: &[u8], win: &mut [u8]) {
        let fail = |win: &mut [u8], e: i32| proto::reply(win, e, 0, 0, 0, false);
        // The digest alone (a seal, an untagged copy) or with its tag.
        if !self.vfs.ready() || (data.len() != proto::APPS_DATA && data.len() != proto::APPS_DATA + 32) {
            return fail(win, if self.vfs.ready() { proto::EINVAL } else { proto::ENODEV });
        }
        let generation = proto::le32(data, 0);
        let digest = &data[4..36];
        let fs = self.vfs.fs();
        let Some(a) = fs.anchor() else { return fail(win, proto::ENODEV) };
        if op == proto::APPS_SEAL {
            if (a.apps_on && generation <= a.apps_gen) || data.len() != proto::APPS_DATA {
                return fail(win, proto::EINVAL);
            }
            let Some(tag) = apps_mac(fs, generation, digest) else { return fail(win, proto::ENODEV) };
            win[proto::REPLY..proto::REPLY + 32].copy_from_slice(&tag);
            return proto::reply(win, 0, 0, 0, 32, false);
        }
        let verdict = match data.get(36..68) {
            None if !a.apps_on => proto::APPS_FIRST,
            None if generation > a.apps_gen => proto::APPS_NEWER,
            None => proto::APPS_STALE,
            Some(tag) => match apps_mac(fs, generation, digest) {
                Some(want) if crypt::same(&want, tag) => {
                    if a.apps_on && generation < a.apps_gen {
                        proto::APPS_STALE
                    } else if !a.apps_on || generation > a.apps_gen {
                        // Its write was cut before it was checked, or this is
                        // the check that follows it: the record moves up.
                        if fs.seal_apps(generation).is_err() {
                            return fail(win, proto::EIO);
                        }
                        proto::APPS_OK
                    } else {
                        proto::APPS_OK
                    }
                }
                _ => proto::APPS_BAD,
            },
        };
        let now = fs.anchor().unwrap_or(a);
        proto::put32(win, proto::REPLY, now.apps_gen);
        proto::put32(win, proto::REPLY + 4, now.apps_on as u32);
        proto::reply(win, 0, 0, verdict, 8, false);
    }

    /// Read or write `count` sectors of the installed apps' extent at
    /// `first` through `win`, under the volume key's APPS cipher. A count
    /// of 0 asks the size (read) or flushes (write). Nothing is read or
    /// written while the volume is not open.
    pub fn apps(&mut self, d: &mut Disk, write: bool, first: usize, count: usize, win: &mut [u8]) -> Result<u32, AppsError> {
        if count == 0 {
            return if !write {
                Ok(d.app_sectors() as u32)
            } else {
                d.flush().map(|_| 0).map_err(|_| AppsError::Offline)
            };
        }
        if count * 512 > win.len() || first.checked_add(count).map_or(true, |end| end > d.app_sectors()) {
            return Err(AppsError::Denied);
        }
        let Some(key) = self.key.as_ref().map(|k| VolumeKey::new(k.expose())) else { return Err(AppsError::Offline) };
        self.lend(d, |_, at| {
            let Some(mut dev) = crypt::open_extent(Apps(at), key.expose(), crypt::APPS) else { return Err(AppsError::Denied) };
            let buf = &mut win[..count * 512];
            let r = if write { dev.write(first as u64, buf) } else { dev.read(first as u64, buf) };
            r.map(|_| count as u32).map_err(|_| AppsError::Offline)
        })
    }
}
/// Where /data is this boot, and whether it may be made and filled there.
fn place(d: &mut Disk) -> Result<(Place, bool), &'static [u8]> {
    let small = extent::small(d.sectors);
    let known = if small.count == 0 { None } else { read_record(d).map_err(|_| b"DATA PLACE READ" as &[u8])? };
    let (p, fresh) = extent::decide(known, d.data_offer(), small)?;
    if known.is_none() {
        write_record(d, p, false).map_err(|_| b"DATA PLACE WRITE" as &[u8])?;
    }
    Ok((p, fresh))
}
