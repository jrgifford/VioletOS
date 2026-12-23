//! Where /data's volume is (mount.rs, extent.rs `decide`), with the shipped
//! adapter between the filesystem and the disk driver: Storage's own
//! mount.rs over the stand-in driver (tests/block.rs), on QEMU-sized disks
//! and on one playing the handset, whose userdata extent comes and goes.
use crate::block::Disk;
use crate::extent::{self, Place};
use crate::files_tests::{bytes, Store, OPEN};
use crate::mount::{self, Mount, RECORD};
use crate::testdisk::*;
use crate::vfsproto::*;
use std::collections::BTreeMap;

/// QEMU's disk of 16 MiB: the volume goes after the installed apps.
const QEMU: usize = 32768;
/// A handset's claimed userdata, in the stand-in's numbering.
const USERDATA: Place = Place { first: 33000, count: 4096, raw: true };

std::thread_local! {
    /// What the runtime's random bytes are made from: the same every boot
    /// unless a test changes it.
    static ENTROPY_SEED: std::cell::Cell<u8> = const { std::cell::Cell::new(3) };
}

struct Boot {
    m: Box<Mount>,
    d: Disk,
    win: Vec<u8>,
    epoch: u32,
}
impl Boot {
    /// Storage starting on `dev`, its driver offering `offer` (None: as QEMU's does).
    fn new(dev: &TestDisk, offer: Option<Place>) -> (Boot, String) {
        Boot::start(dev, offer, mount::Root::Given(test_root()))
    }
    /// As `new`, with the root key from `root` (`OnDisk`: the handset's).
    fn start(dev: &TestDisk, offer: Option<Place>, root: mount::Root) -> (Boot, String) {
        let mut d = Disk::new(dev.clone());
        if let Some(p) = offer {
            d.offer = p;
        }
        let mut m = Box::new(Mount::new());
        m.set_root(root);
        let mut why = String::from_utf8_lossy(m.open(&mut d)).into_owned();
        let mut b = Boot { m, d, win: vec![0; WINDOW], epoch: 0 };
        if why.is_empty() {
            // The runtime's first request: the volume key, with its random bytes.
            let a = b.unlock(None);
            if a.state != crate::vfsproto::OPEN {
                why = String::from_utf8_lossy(&b.win[REPLY + KEYINFO..REPLY + answer(&b.win).len]).into_owned();
            }
        }
        b.epoch = b.call(HELLO, 0, "", b"").map_or(0, |_| b.epoch_seen());
        (b, why)
    }
    /// UNLOCK, as the runtime sends it (writeback.rs `key_call`).
    fn unlock(&mut self, secret: Option<&[u8; 32]>) -> KeyInfo {
        self.unlock_as(secret,mount::Caller::Display)
    }
    fn unlock_as(&mut self, secret: Option<&[u8;32]>, who:mount::Caller)->KeyInfo {
        let seed = ENTROPY_SEED.with(|s| s.get());
        let mut data: Vec<u8> = (0..ENTROPY).map(|i| (i as u8).wrapping_mul(29).wrapping_add(seed)).collect();
        data.extend_from_slice(secret.map_or(&[][..], |s| &s[..]));
        let r = Req { op: UNLOCK, ..Req::default() };
        let n = encode(&mut self.win, &r, b"", b"", b"", &data).unwrap();
        assert!(self.m.serve(&mut self.d, &mut self.win, n, 0, who));
        let a = answer(&self.win);
        KeyInfo::decode(a.value, &self.win[REPLY..REPLY + a.len])
    }
    fn epoch_seen(&self) -> u32 {
        answer(&self.win).epoch
    }
    fn call(&mut self, op: u32, flags: u32, path: &str, data: &[u8]) -> Result<Vec<u8>, i32> {
        let r = Req { op, flags, offset: 0, len: 0, mode: if op == READ { DATA_MAX as u32 } else { 0o644 }, time: 9, epoch: self.epoch };
        let n = encode(&mut self.win, &r, path.as_bytes(), b"", b"", data).unwrap();
        self.m.serve(&mut self.d, &mut self.win, n, 0, mount::Caller::Runtime);
        let a = answer(&self.win);
        if a.status != 0 {
            return Err(a.status);
        }
        Ok(self.win[REPLY..REPLY + a.len].to_vec())
    }
    fn put(&mut self, path: &str, data: &[u8]) {
        self.call(PUT, FIRST | LAST, path, data).unwrap();
        self.call(COMMIT, 0, "", b"").unwrap();
    }
    fn read(&mut self, path: &str) -> Result<Vec<u8>, i32> {
        self.call(READ, 0, path, b"")
    }
}
pub fn test_root() -> crate::crypt::RootKey {
    crate::crypt::RootKey::new(&core::array::from_fn(|i| 0x40 + i as u8))
}
fn record(dev: &TestDisk) -> Option<(Place, bool)> {
    let image = dev.image();
    let s: [u8; 512] = image[RECORD * 512..RECORD * 512 + 512].try_into().unwrap();
    mount::parse(&s)
}
fn region(dev: &TestDisk, p: Place) -> Vec<u8> {
    dev.image()[p.first as usize * 512..(p.first + p.count) as usize * 512].to_vec()
}
fn old_lock(dev: &TestDisk) {
    let mut s = Store::new(dev);
    s.replace(OPEN, ".lock", b"old passcode").unwrap();
    s.replace(OPEN, ".grants", b"camera=notes").unwrap();
}

#[test]
fn the_rule_for_where_data_is() {
    let small = extent::small(2048);
    let qemu = Place { first: 28672, count: 4096, raw: false };
    assert_eq!(extent::small(2047), extent::NOWHERE);
    assert_eq!(extent::decide(None, qemu, small), Ok((qemu, true)));
    assert_eq!(extent::decide(None, extent::NOWHERE, extent::NOWHERE), Err(&b"DATA NO ROOM"[..]));
    assert_eq!(extent::decide(Some((qemu, false)), qemu, small), Ok((qemu, true)), "made, not yet filled");
    assert_eq!(extent::decide(Some((qemu, true)), qemu, small), Ok((qemu, false)), "never formatted or filled again");
    // Made in the first megabyte; userdata claimed since: it stays.
    assert_eq!(extent::decide(Some((small, true)), USERDATA, small), Ok((small, false)));
    // Made on userdata; this boot could not read the claim: nothing, not the small one.
    assert_eq!(extent::decide(Some((USERDATA, true)), small, small), Err(&b"DATA PLACE GONE"[..]));
    assert_eq!(extent::decide(Some((USERDATA, false)), small, small), Err(&b"DATA PLACE GONE"[..]));
    // A QEMU disk made smaller.
    assert_eq!(extent::decide(Some((qemu, true)), small, small), Err(&b"DATA PLACE GONE"[..]));
    // Record and header round trip; anything else is no record.
    let s = mount::record(USERDATA, true);
    assert_eq!(mount::parse(&s), Some((USERDATA, true)));
    let mut torn = s;
    torn[30] ^= 1;
    assert_eq!(mount::parse(&torn), None);
    assert_eq!(mount::parse(&[0; 512]), None);
}

#[test]
fn the_first_boot_places_the_volume_moves_the_old_files_in_and_says_so() {
    let dev = TestDisk::from_image(vec![0; QEMU * 512]);
    old_lock(&dev);
    let (mut b, why) = Boot::new(&dev, None);
    assert_eq!(why, "");
    let qemu = Place { first: extent::QEMU_FIRST as u32, count: extent::QEMU_SECTORS as u32, raw: false };
    assert_eq!(record(&dev), Some((qemu, true)));
    assert_eq!(b.read(".lock"), Ok(b"old passcode".to_vec()));
    // The volume is where extent.rs says and nowhere else: through the shipped adapter.
    let header = &dev.image()[extent::QEMU_FIRST * 512..extent::QEMU_FIRST * 512 + 24];
    assert_eq!(header, b"VioletOS data volume v1\n");
    b.put(".lock", b"new passcode");
    drop(b);
    let (mut b, why) = Boot::new(&dev, None);
    assert_eq!((why.as_str(), b.read(".lock")), ("", Ok(b"new passcode".to_vec())));
}

#[test]
fn a_volume_on_userdata_is_never_replaced_by_the_small_one() {
    let dev = TestDisk::from_image(vec![0; (USERDATA.first + USERDATA.count) as usize * 512]);
    old_lock(&dev);
    let (mut b, why) = Boot::new(&dev, Some(USERDATA));
    assert_eq!(why, "");
    b.put(".lock", b"new passcode");
    b.call(REMOVE, 0, ".grants", b"").unwrap();
    b.call(COMMIT, 0, "", b"").unwrap();
    drop(b);
    // A boot whose read of the claim failed offers the first megabyte.
    let small = extent::small(2048);
    let before = region(&dev, small);
    let (mut b, why) = Boot::new(&dev, Some(small));
    assert_eq!(why, "DATA PLACE GONE");
    assert_eq!(b.read(".lock"), Err(ENODEV), "not served: the runtime keeps the phone locked");
    assert_eq!(b.call(PUT, FIRST | LAST, "x", b"y"), Err(ENODEV));
    assert_eq!(region(&dev, small), before, "the small extent is neither formatted nor filled");
    drop(b);
    // The next boot that reads the claim has everything as it was.
    let (mut b, why) = Boot::new(&dev, Some(USERDATA));
    assert_eq!(why, "");
    assert_eq!(b.read(".lock"), Ok(b"new passcode".to_vec()));
    assert_eq!(b.read(".grants"), Err(ENOENT), "a revoked grant stays revoked");
}

#[test]
fn a_volume_made_before_userdata_was_claimed_stays_where_it_is() {
    let dev = TestDisk::from_image(vec![0; (USERDATA.first + USERDATA.count) as usize * 512]);
    old_lock(&dev);
    let small = extent::small(2048);
    let (mut b, why) = Boot::new(&dev, Some(small));
    assert_eq!(why, "");
    b.put(".lock", b"set on the small volume");
    drop(b);
    let (mut b, why) = Boot::new(&dev, Some(USERDATA));
    assert_eq!(why, "");
    assert_eq!(b.read(".lock"), Ok(b"set on the small volume".to_vec()), "not the old slots again");
    assert!(region(&dev, USERDATA).iter().all(|&x| x == 0), "userdata is not touched");
}

#[test]
fn a_volume_that_is_gone_is_lost_not_made_again_from_the_old_slots() {
    let dev = TestDisk::from_image(vec![0; QEMU * 512]);
    old_lock(&dev);
    let (mut b, _) = Boot::new(&dev, None);
    b.put(".lock", b"new passcode");
    drop(b);
    // Header and superblocks gone (wear, or someone with the medium).
    let at = extent::QEMU_FIRST * 512;
    dev.0.borrow_mut().image[at..at + 64 * 512].fill(0);
    let damaged = dev.image();
    let (mut b, why) = Boot::new(&dev, None);
    assert_eq!(why, "DATA LOST");
    assert_eq!(b.read(".lock"), Err(ENODEV), "neither the old passcode nor none");
    assert_eq!(dev.image(), damaged, "nothing is formatted over it");
}

#[test]
fn a_disk_with_no_room_or_no_record_answers_enodev_not_offline() {
    // Room for the old slots (.lock among them) but not for a volume.
    let dev = TestDisk::from_image(vec![0; 1500 * 512]);
    old_lock(&dev);
    let (mut b, why) = Boot::new(&dev, None);
    assert_eq!(why, "DATA NO ROOM");
    assert_eq!(b.read(".lock"), Err(ENODEV));
    // The record cannot be read: nothing is placed or formatted.
    let dev = TestDisk::from_image(vec![0; QEMU * 512]);
    dev.fail_at(Some(0));
    let (_, why) = Boot::new(&dev, None);
    assert_eq!(why, "DATA PLACE READ");
    // A QEMU disk made smaller: its volume is out of reach.
    let dev = TestDisk::from_image(vec![0; QEMU * 512]);
    drop(Boot::new(&dev, None));
    let small = TestDisk::from_image(dev.image()[..4096 * 512].to_vec());
    let (_, why) = Boot::new(&small, None);
    assert_eq!(why, "DATA PLACE GONE");
}

#[test]
fn a_cut_during_the_first_boot_leaves_the_old_files_or_nothing_yet() {
    let dev = TestDisk::from_image(vec![0; QEMU * 512]);
    old_lock(&dev);
    dev.record();
    drop(Boot::new(&dev, None));
    let s = dev.0.borrow();
    let want = BTreeMap::from([(".lock", b"old passcode".to_vec()), (".grants", b"camera=notes".to_vec())]);
    let images = sweep_par(&s.base, &s.log, |cut, image| {
        let dev = TestDisk::from_image(image);
        let (mut b, why) = Boot::new(&dev, None);
        assert_eq!(why, "", "cut {cut}");
        for (name, data) in &want {
            assert_eq!(b.read(name).as_ref(), Ok(data), "cut {cut}");
        }
        assert!(record(&dev).is_some_and(|(_, done)| done), "cut {cut}");
    });
    assert!(images > 20, "{images}");
}

#[test]
fn the_old_slots_are_read_a_slot_at_a_time_as_files_rs_has_them() {
    let dev = TestDisk::from_image(vec![0; 2048 * 512]);
    let mut s = Store::new(&dev);
    let mut want = BTreeMap::new();
    for k in 0..32u8 {
        let name = format!("f{k}");
        let data = bytes(k, 4096 - k as usize * 100);
        // Some twice, so that the newer bank is the other one.
        if k % 3 == 0 {
            s.replace(OPEN, &name, b"first").unwrap();
        }
        s.replace(OPEN, &name, &data).unwrap();
        want.insert(name, data);
    }
    assert_eq!(s.list(OPEN).unwrap(), want, "files.rs itself");
    let mut d = Disk::new(dev.clone());
    let mut got = BTreeMap::new();
    let mut out = [0u8; 4096];
    for slot in 0..crate::legacy::SLOTS {
        let (name, len) = crate::legacy::file(&mut d, slot, &mut out).unwrap().unwrap();
        let n = name.iter().position(|&c| c == 0).unwrap_or(16);
        got.insert(String::from_utf8(name[..n].to_vec()).unwrap(), out[..len].to_vec());
    }
    assert_eq!(got, want);
    assert!(d.reads <= 32 * 10, "{} sector reads for 32 full slots", d.reads);
    // A page that does not match its checksum: the slot cannot be read.
    let image = dev.image();
    let at = (0..2048).find(|s| image[s * 512..(s + 1) * 512] == want["f5"][..512]).unwrap();
    dev.0.borrow_mut().image[at * 512] ^= 1;
    let mut d = Disk::new(dev.clone());
    let failed = (0..32).filter(|&k| crate::legacy::file(&mut d, k, &mut out).is_err()).count();
    assert_eq!(failed, 1, "the slot holding that page");
}

#[test]
fn files_and_installed_apps_are_ciphertext_on_the_disk_and_closed_until_unlocked() {
    let dev = TestDisk::new(QEMU);
    let marker = b"PLAINTEXT-MARKER-in-a-file-0123456789";
    let (mut b, why) = Boot::new(&dev, None);
    assert_eq!(why, "");
    b.put("notes", marker);
    // An installed app's sector through the APPS cipher.
    let mut win = vec![0u8; 128 * 512];
    win[..marker.len()].copy_from_slice(marker);
    assert_eq!(b.m.apps(&mut b.d, true, 9, 1, &mut win), Ok(1));
    assert_eq!(b.m.apps(&mut b.d, true, 0, 0, &mut win), Ok(0), "flush");
    let image = dev.image();
    assert!(!image.windows(16).any(|w| w == &marker[..16]), "neither the file nor the app is on the disk in the clear");
    assert!(!image.windows(5).any(|w| w == b"notes"), "nor the file's name");
    let mut back = vec![0u8; 128 * 512];
    assert_eq!(b.m.apps(&mut b.d, false, 9, 1, &mut back), Ok(1));
    assert_eq!(&back[..marker.len()], &marker[..]);
    // A new boot before the UNLOCK: nothing is served, the apps are not readable.
    let mut d = Disk::new(dev.clone());
    let mut m = Box::new(Mount::new());
    m.set_root(mount::Root::Given(test_root()));
    assert!(m.open(&mut d).is_empty());
    assert_eq!(m.apps(&mut d, false, 9, 1, &mut back), Err(mount::AppsError::Offline));
    assert_eq!(m.apps(&mut d, false, 0, 0, &mut back), Ok(extent::QEMU_APP_SECTORS as u32), "its size is no secret");
    let mut c = Boot { m, d, win: vec![0; WINDOW], epoch: 0 };
    assert_eq!(c.call(HELLO, 0, "", b""), Err(ENODEV));
    assert_eq!(c.unlock(None).state, crate::vfsproto::OPEN);
    c.epoch = c.call(HELLO, 0, "", b"").map(|_| c.epoch_seen()).unwrap();
    assert_eq!(c.read("notes"), Ok(marker.to_vec()));
    // Another root key: closed, and the disk as it was.
    let image = dev.image();
    let mut d = Disk::new(dev.clone());
    let mut m = Box::new(Mount::new());
    m.set_root(mount::Root::Given(crate::crypt::RootKey::new(&[9; 32])));
    m.open(&mut d);
    let mut e = Boot { m, d, win: vec![0; WINDOW], epoch: 0 };
    assert_eq!(e.unlock(None).state, crate::vfsproto::CLOSED);
    assert_eq!(e.call(HELLO, 0, "", b""), Err(ENODEV));
    assert_eq!(dev.image(), image);
}

#[test]
fn a_passcode_set_through_storage_is_needed_counted_and_changed_without_rewriting_data() {
    let dev = TestDisk::new(QEMU);
    let (mut b, _) = Boot::new(&dev, None);
    b.put("notes", b"kept");
    let secret = |n: u8| [n; 32];
    let setpin = |b: &mut Boot, old: Option<[u8; 32]>, new: Option<[u8; 32]>| -> KeyInfo {
        let mut data = vec![7u8; ENTROPY];
        let flags = old.map_or(0, |_| KEY_OLD) | new.map_or(0, |_| KEY_NEW | KEY_ALNUM);
        data.extend_from_slice(&flags.to_le_bytes());
        data.extend_from_slice(&1000u32.to_le_bytes());
        data.extend_from_slice(&[3; 16]);
        data.extend_from_slice(&old.unwrap_or([0; 32]));
        data.extend_from_slice(&new.unwrap_or([0; 32]));
        let r = Req { op: SETPIN, ..Req::default() };
        let n = encode(&mut b.win, &r, b"", b"", b"", &data).unwrap();
        b.m.serve(&mut b.d, &mut b.win, n, 0, mount::Caller::Display);
        let a = answer(&b.win);
        KeyInfo::decode(a.value, &b.win[REPLY..REPLY + a.len])
    };
    let k = setpin(&mut b, None, Some(secret(1)));
    assert!(k.state == crate::vfsproto::OPEN && k.pin_set && k.alnum && k.iterations == 1000 && k.salt == [3; 16]);
    assert!(!b.win[REPLY + KEYINFO..].windows(32).any(|w| w == secret(1)), "the secret is not left in the window");
    let data = |dev: &TestDisk| dev.image()[(QEMU - 4096 + 16) * 512..].to_vec();
    // The next boot: locked; the wrong secret counted; the right one opens it.
    let (mut c, why) = Boot::new(&dev, None);
    assert_eq!(why, "");
    assert_eq!(c.call(HELLO, 0, "", b""), Err(ENODEV), "nothing served while locked");
    assert_eq!(c.unlock(None).state, crate::vfsproto::LOCKED);
    let w = c.unlock(Some(&secret(2)));
    assert_eq!((w.state, w.failures), (crate::vfsproto::WRONG, 1));
    assert_eq!(c.unlock(Some(&secret(1))).state, crate::vfsproto::OPEN);
    c.epoch = c.call(HELLO, 0, "", b"").map(|_| c.epoch_seen()).unwrap();
    assert_eq!(c.read("notes"), Ok(b"kept".to_vec()));
    // Open: the lock screen's check is counted the same way.
    assert_eq!(c.unlock(Some(&secret(2))).state, crate::vfsproto::WRONG);
    assert_eq!(c.unlock(Some(&secret(1))).state, crate::vfsproto::OPEN);
    // Changed: the old one no longer opens it; no data sector was rewritten.
    let before = data(&dev);
    assert_eq!(setpin(&mut c, Some(secret(2)), Some(secret(4))).state, crate::vfsproto::WRONG);
    assert_eq!(setpin(&mut c, Some(secret(1)), Some(secret(4))).state, crate::vfsproto::OPEN);
    assert_eq!(data(&dev), before);
    let (mut e, _) = Boot::new(&dev, None);
    assert_eq!(e.unlock(Some(&secret(1))).state, crate::vfsproto::WRONG);
    assert_eq!(e.unlock(Some(&secret(4))).state, crate::vfsproto::OPEN);
}

#[test]
fn the_passcodes_requests_are_judged_on_the_request_served() {
    // storage.rs serves the Open Runtime from a window it can rewrite at any
    // time: Mount::serve decodes once and judges that (mount.rs `may`).
    let dev = TestDisk::new(QEMU);
    let (mut b, _) = Boot::new(&dev, None);
    let send = |b: &mut Boot, op: u32, data: &[u8], who: mount::Caller| -> (bool, Vec<u8>) {
        let r = Req { op, ..Req::default() };
        let n = encode(&mut b.win, &r, b"", b"", b"", data).unwrap();
        let before = b.win.clone();
        let served = b.m.serve(&mut b.d, &mut b.win, n, 0, who);
        assert!(served || b.win == before, "a refused request is not answered");
        (served, b.win.clone())
    };
    let mut with_secret = vec![1u8; ENTROPY];
    with_secret.extend_from_slice(&[5; 32]);
    let setpin = vec![2u8; SETPIN_LEN];
    // The Open Runtime: the boot's UNLOCK, and files; never a secret or SETPIN.
    assert!(send(&mut b, UNLOCK, &vec![1u8; ENTROPY], mount::Caller::Runtime).0);
    assert!(!send(&mut b, UNLOCK, &with_secret, mount::Caller::Runtime).0);
    assert!(!send(&mut b, SETPIN, &setpin, mount::Caller::Runtime).0);
    assert!(send(&mut b, HELLO, b"", mount::Caller::Runtime).0);
    // Display: the key block's requests and nothing else, not even a malformed one.
    assert!(send(&mut b, UNLOCK, &with_secret, mount::Caller::Display).0);
    assert!(!send(&mut b, HELLO, b"", mount::Caller::Display).0);
    assert!(!b.m.serve(&mut b.d, &mut b.win, 3, 0, mount::Caller::Display));
    // A file request rewritten into a key request after it was judged reaches
    // the filesystem, which serves none (EINVAL), and the key block is untouched.
    for op in [UNLOCK, SETPIN] {
        let r = Req { op, epoch: b.epoch, ..Req::default() };
        let n = encode(&mut b.win, &r, b"", b"", b"", &setpin).unwrap();
        b.m.vfs.serve(&mut b.win, n);
        assert_eq!(answer(&b.win).status, EINVAL);
    }
}

#[test]
fn usb_access_is_displays_to_change_and_only_over_an_open_volume() {
    let dev = TestDisk::new(QEMU);
    let (mut b, _) = Boot::new(&dev, None);
    let ask = |b: &mut Boot, data: &[u8], who: mount::Caller| -> Option<KeyInfo> {
        let r = Req { op: USB_ACCESS, ..Req::default() };
        let n = encode(&mut b.win, &r, b"", b"", b"", data).unwrap();
        b.m.serve(&mut b.d, &mut b.win, n, 0, who).then(|| {
            let a = answer(&b.win);
            KeyInfo::decode(a.value, &b.win[REPLY..REPLY + a.len])
        })
    };
    let open = crate::vfsproto::OPEN;
    assert!(!b.unlock(None).usb, "a new phone is off");
    // The Open Runtime (and the file bridge, which speaks through it) and Fingerprint: never.
    let image = dev.image();
    for who in [mount::Caller::Runtime, mount::Caller::Fingerprint] {
        assert_eq!(ask(&mut b, &[1], who), None, "{who:?}");
        assert_eq!(ask(&mut b, &[1u8; ENTROPY], who), None, "{who:?}");
    }
    // Display, but nothing other than one byte of 0 or 1.
    for bad in [&[][..], &[2], &[1, 0], &[1; 4]] {
        assert_eq!(ask(&mut b, bad, mount::Caller::Display).unwrap().state, CLOSED);
    }
    assert_eq!(dev.image(), image, "nothing was written");
    let k = ask(&mut b, &[1], mount::Caller::Display).unwrap();
    assert!(k.state == open && k.usb);
    // The next start says it again, once the volume is open.
    let (mut c, _) = Boot::new(&dev, None);
    assert!(c.unlock(None).usb);
    // With a passcode: not before the right one, and not in its answer to a wrong one.
    let mut data = vec![7u8; ENTROPY];
    data.extend_from_slice(&KEY_NEW.to_le_bytes());
    data.extend_from_slice(&1000u32.to_le_bytes());
    data.extend_from_slice(&[3; 16]);
    data.extend_from_slice(&[0; 32]);
    data.extend_from_slice(&[5; 32]);
    let n = encode(&mut c.win, &Req { op: SETPIN, ..Req::default() }, b"", b"", b"", &data).unwrap();
    assert!(c.m.serve(&mut c.d, &mut c.win, n, 0, mount::Caller::Display));
    let (mut e, _) = Boot::new(&dev, None);
    let k = e.unlock(None);
    assert!(k.state == LOCKED && !k.usb);
    let image = dev.image();
    let k = ask(&mut e, &[1], mount::Caller::Display).unwrap();
    assert!(k.state == CLOSED && !k.usb, "the volume is not open");
    assert_eq!(dev.image(), image);
    let k = e.unlock(Some(&[6; 32]));
    assert!(k.state == WRONG && !k.usb);
    assert!(e.unlock(Some(&[5; 32])).usb);
    // Off: kept, and it does not count as a passcode attempt.
    let k = ask(&mut e, &[0], mount::Caller::Display).unwrap();
    assert!(k.state == open && !k.usb && k.failures == 0);
    let (mut f, _) = Boot::new(&dev, None);
    assert!(!f.unlock(Some(&[5; 32])).usb);
    // A disk that fails: not OPEN, so nobody is told it was kept.
    dev.clone().fail_at(Some(0));
    assert_eq!(ask(&mut f, &[1], mount::Caller::Display).unwrap().state, UNSURE);
}

/// An earlier build's unencrypted volume at `p` (cipher 1, a filesystem in
/// the clear after the header), with `marker` in its first megabyte, the
/// record saying it is done, and the old slots' files still there.
fn plaintext_volume(dev: &TestDisk, p: Place, marker: &[u8]) {
    old_lock(dev);
    let mut h = [0u8; 512];
    h[..24].copy_from_slice(b"VioletOS data volume v1\n");
    h[24..28].copy_from_slice(&1u32.to_le_bytes());
    h[28..36].copy_from_slice(&((p.count as u64 - 8) / 8 * 8).to_le_bytes());
    let sum = crate::violetfs::crc32(&h[..508]);
    h[508..].copy_from_slice(&sum.to_le_bytes());
    let mut s = dev.0.borrow_mut();
    let first = p.first as usize * 512;
    s.image[first..first + 512].copy_from_slice(&h);
    s.image[first + 512..first + 1024].copy_from_slice(&h);
    s.image[first + 40 * 512..][..marker.len()].copy_from_slice(marker);
    for copy in 0..2 {
        s.image[(RECORD + copy) * 512..][..512].copy_from_slice(&mount::record(p, true));
    }
}
/// After a boot that made /data over an old volume: a file kept across a
/// reboot, the record done at `p`, the old secrets gone, and the volume
/// still at `p` on the boot after (whatever the driver offers).
fn remade_and_kept(dev: &TestDisk, offer: Option<Place>, p: Place, root: fn() -> mount::Root, what: &str) {
    let (mut b, why) = Boot::start(dev, offer, root());
    assert_eq!(why, "", "{what}");
    assert_eq!(record(dev), Some((p, true)), "{what}");
    assert_eq!(b.read(".lock"), Err(ENOENT), "{what}: the old slots' passcode record is not moved in");
    b.put("kept", b"after the re-make");
    drop(b);
    let (mut b, why) = Boot::start(dev, offer, root());
    assert_eq!(why, "", "{what}: the next boot");
    assert_eq!(b.read("kept"), Ok(b"after the re-make".to_vec()), "{what}");
    assert_eq!(record(dev), Some((p, true)), "{what}");
}

/// The operations of a boot recorded on `dev` at which to cut it: every one
/// next to a flush (where one step of making the volume ends and the next
/// begins), the first and last few, and every seventh in the long runs of
/// writes between (the slots' and the old volume's erase, the format).
fn cut_points(dev: &TestDisk) -> Vec<usize> {
    let s = dev.0.borrow();
    let flush = |k: usize| matches!(s.log.get(k), Some(Op::Flush));
    let n = s.log.len();
    (0..n).filter(|&k| k < 16 || k + 16 >= n || k % 7 == 0 || (k.saturating_sub(3)..k + 4).any(flush)).collect()
}

/// A handset's userdata extent, small enough to cut a boot at every
/// operation in a test: the erase still covers the whole ERASE sectors.
const PART: Place = Place { first: 2048, count: 2560, raw: true };

#[test]
fn preserving_a_plaintext_volume_refuses_unlock_without_changing_any_sector() {
    let dev = TestDisk::from_image(vec![0; (PART.first + PART.count) as usize * 512]);
    let place = Place { raw: false, ..PART };
    plaintext_volume(&dev, place, b"saved network");
    let before = dev.image();
    let mut d = Disk::new(dev.clone());
    d.offer = place;
    let mut m = Box::new(Mount::with_plain_volume_policy(true));
    m.set_root(mount::Root::Given(test_root()));
    assert!(m.open(&mut d).is_empty());
    let mut b = Boot { m, d, win: vec![0; WINDOW], epoch: 0 };
    assert_eq!(b.unlock(None).state, CLOSED);
    assert_eq!(&b.win[REPLY + KEYINFO..REPLY + answer(&b.win).len], b"DATA NEEDS MIGRATION");
    assert!(dev.image() == before);
}

#[test]
fn an_earlier_plaintext_volume_is_made_again_from_any_cut_and_never_mounted() {
    let marker = b"OLD-PLAINTEXT-VOLUME-MARKER";
    let given = || mount::Root::Given(test_root());
    let on_disk = || mount::Root::OnDisk;
    let small = extent::small(2048);
    // (what, offer, place, root): a place after the first megabyte as
    // QEMU's (a smaller one, so every cut is tried); the handset's userdata with
    // its root key never made (the phone this image first boots on); and
    // the first megabyte's volume on a handset that claimed userdata since,
    // where the record sits inside the volume's extent.
    for (what, offer, p, root) in [
        ("qemu", Some(Place { first: 2048, count: 2560, raw: false }), Place { first: 2048, count: 2560, raw: false }, given as fn() -> mount::Root),
        ("handset userdata", Some(PART), PART, on_disk as fn() -> mount::Root),
        ("first megabyte, userdata offered", Some(PART), small, on_disk as fn() -> mount::Root),
    ] {
        let dev = TestDisk::from_image(vec![0; (PART.first + PART.count) as usize * 512]);
        plaintext_volume(&dev, p, marker);
        let base = dev.image();
        // A clean boot: erased, made again, the marker gone, kept.
        let clean = TestDisk::from_image(base.clone());
        clean.record();
        let (b, why) = Boot::start(&clean, offer, root());
        assert_eq!(why, "", "{what}");
        let (ops, cuts) = (clean.log_len(), cut_points(&clean));
        drop(b);
        let image = clean.image();
        let at = p.first as usize * 512;
        assert!(!image[at..at + p.count as usize * 512].windows(marker.len()).any(|w| w == marker), "{what}: the old volume's start is erased");
        assert!(!image.windows(12).any(|w| w == b"old passcode"), "{what}: the old slots are erased");
        remade_and_kept(&clean, offer, p, root, what);
        // Cut that boot anywhere: the next boot makes it again.
        let workers = std::thread::available_parallelism().map_or(4, |n| n.get()).min(16).min(cuts.len()).max(1);
        let chunk = (cuts.len() + workers - 1) / workers;
        std::thread::scope(|s| {
            for part in cuts.chunks(chunk) {
                let base_ref = &base;
                s.spawn(move || {
                    for &cut in part {
                        let d = TestDisk::from_image(base_ref.clone());
                        d.fail_at(Some(cut));
                        drop(Boot::start(&d, offer, root()));
                        d.fail_at(None);
                        let (mut b, why) = Boot::start(&d, offer, root());
                        assert_eq!(why, "", "{what}: cut at {cut} of {ops}");
                        assert_eq!(b.read(".lock"), Err(ENOENT), "{what}: cut at {cut}");
                        if cut % 97 == 0 {
                            drop(b);
                            remade_and_kept(&d, offer, p, root, what);
                        }
                    }
                });
            }
        });
    }
}

#[test]
fn a_volume_under_a_lost_root_key_is_made_again_from_any_cut() {
    // The handset's root key sectors blank under a volume of ours (both
    // copies lost): nothing under the old key can be read; a new key and
    // an empty volume, and a cut anywhere in that is made good next boot.
    // Every boot after the first brings other random bytes, as the
    // runtime's do.
    let dev = TestDisk::from_image(vec![0; (PART.first + PART.count) as usize * 512]);
    let (mut b, why) = Boot::start(&dev, Some(PART), mount::Root::OnDisk);
    assert_eq!(why, "");
    b.put("old", b"under the lost key");
    drop(b);
    dev.0.borrow_mut().image[mount::ROOT_SECTOR * 512..(mount::ROOT_SECTOR + 2) * 512].fill(0);
    let base = dev.image();
    let clean = TestDisk::from_image(base.clone());
    clean.record();
    ENTROPY_SEED.with(|s| s.set(5));
    drop(Boot::start(&clean, Some(PART), mount::Root::OnDisk));
    let (ops, cuts) = (clean.log_len(), cut_points(&clean));
    let workers = std::thread::available_parallelism().map_or(4, |n| n.get()).min(16).min(cuts.len()).max(1);
    let chunk = (cuts.len() + workers - 1) / workers;
    std::thread::scope(|s| {
        for part in cuts.chunks(chunk) {
            let base_ref = &base;
            s.spawn(move || {
                for &cut in part {
                    let d = TestDisk::from_image(base_ref.clone());
                    d.fail_at(Some(cut));
                    ENTROPY_SEED.with(|s| s.set(5));
                    drop(Boot::start(&d, Some(PART), mount::Root::OnDisk));
                    d.fail_at(None);
                    ENTROPY_SEED.with(|s| s.set(7));
                    let (mut b, why) = Boot::start(&d, Some(PART), mount::Root::OnDisk);
                    assert_eq!(why, "", "cut at {cut} of {ops}");
                    assert_eq!(b.read("old"), Err(ENOENT), "cut at {cut}");
                    assert!(d.image()[mount::ROOT_SECTOR * 512..].starts_with(b"VioletOS root key v1\n"), "cut at {cut}: a key kept");
                    assert_eq!(record(&d), Some((PART, true)), "cut at {cut}");
                }
            });
        }
    });
}

#[test]
fn a_large_file_reaches_the_driver_in_multi_block_runs_and_reads_back() {
    let dev = TestDisk::from_image(vec![0; QEMU * 512]);
    let (mut b, why) = Boot::new(&dev, None);
    assert_eq!(why, "");
    let n = (DATA_MAX / 4096) * 4096;
    let body: Vec<u8> = (0..n).map(|i| (i * 7 + i / 4096) as u8).collect();
    b.d.runs.clear();
    b.put("big", &body);
    // A contiguous write fills the configured ciphertext batch at the driver.
    let longest = *b.d.runs.iter().max().unwrap();
    assert_eq!(longest, crate::crypt::DATA_BATCH / 512, "runs {:?}", b.d.runs);
    assert!(longest >= 8, "a whole filesystem block should travel together");
    assert_eq!(b.read("big"), Ok(body.clone()));
    // DISK_INFO: the card's 16 bytes and the driver's rate (zeros off the handset).
    let info = b.call(DISK_INFO, 0, "", b"").unwrap();
    assert_eq!(info, vec![0; 32]);
    drop(b);
    let (mut b, why) = Boot::new(&dev, None);
    assert_eq!((why.as_str(), b.read("big")), ("", Ok(body)));
}

#[test]
fn fogona_chooses_the_disk_key_and_only_accepts_an_authenticated_legacy_key() {
    let old = || mount::Root::Given(test_root());
    let fogona = || mount::Root::OnDiskOrLegacy(test_root());
    let dev = TestDisk::new(QEMU);
    let (mut b, why) = Boot::start(&dev, None, old());
    assert_eq!(why,"");
    b.put("networks",b"original");
    drop(b);
    let (mut b, why) = Boot::start(&dev,None,fogona());
    assert_eq!(why,"");
    assert_eq!(b.read("networks"),Ok(b"original".to_vec()));
    drop(b);
    let dev = TestDisk::new(QEMU);
    let (mut b, why) = Boot::start(&dev,None,fogona());
    assert_eq!(why,"");
    b.put("networks",b"new key");
    drop(b);
    let (mut b, why) = Boot::start(&dev,None,fogona());
    assert_eq!(why,"");
    assert_eq!(b.read("networks"),Ok(b"new key".to_vec()));
    drop(b);
    dev.0.borrow_mut().image[mount::ROOT_SECTOR*512..(mount::ROOT_SECTOR+2)*512].fill(0);
    let original = dev.image();
    let (_,why) = Boot::start(&dev,None,fogona());
    assert_eq!(why,"DATA ROOT LOST");
    assert!(dev.image() == original);
}

#[test]
fn live_mount_credential_wire_checks_badges_and_reboot() {
    use mount::credential::{Origin,binding::Binding,wire::*};
    use mount::Caller;
    fn call(b:&mut Boot,op:u32,epoch:u32,who:Caller,binding:Option<&Binding>,value:&[u8])->Option<Result<Vec<u8>,i32>> {
        let n=match binding {Some(binding)=>encode_request(&mut b.win,epoch,op,binding,value).unwrap(),None=>encode_empty(&mut b.win,op).unwrap()};
        if !b.m.serve(&mut b.d,&mut b.win,n,0,who){return None;}
        let a=answer(&b.win);
        Some(if a.status!=0{Err(a.status)}else{Ok(b.win[REPLY..REPLY+a.len].to_vec())})
    }
    let dev=TestDisk::from_image(vec![0;QEMU*512]);
    let (mut b,why)=Boot::new(&dev,None);
    assert_eq!(why,"");
    let binding=Binding::from_runtime("vaultproof",&[0x42;32],Origin::Installed,"fixture").unwrap();
    let other_owner=Binding::from_runtime("vaultother",&[0x42;32],Origin::Installed,"fixture").unwrap();
    let other_digest=Binding::from_runtime("vaultproof",&[0x43;32],Origin::Installed,"fixture").unwrap();
    let other_slot=Binding::from_runtime("vaultproof",&[0x42;32],Origin::Installed,"other").unwrap();
    let key=[0x53;32];
    let epoch=b.epoch;
    assert_ne!(epoch,0);
    assert_eq!(call(&mut b,VAULT_EPOCH,0,Caller::Runtime,None,&[]),Some(Ok(vec![])));
    let sealed=call(&mut b,VAULT_WRAP,epoch,Caller::Runtime,Some(&binding),&key).unwrap().unwrap();
    assert_eq!(sealed.len(),165);
    assert!(!b.win.windows(key.len()).any(|w|w==key));
    assert_eq!(call(&mut b,VAULT_UNWRAP,epoch,Caller::Runtime,Some(&binding),&sealed),Some(Ok(key.to_vec())));
    let mut request = binding.digest().to_vec();
    request.extend_from_slice(&sealed);
    let replacement = call(&mut b, VAULT_REWRAP, epoch, Caller::Runtime, Some(&other_digest), &request).unwrap().unwrap();
    assert_ne!(replacement, sealed);
    assert!(!b.win.windows(key.len()).any(|w| w == key));
    assert_eq!(call(&mut b, VAULT_REWRAP, epoch, Caller::Runtime, Some(&other_digest), &request), Some(Ok(replacement.clone())));
    assert_eq!(call(&mut b, VAULT_VALIDATE, epoch, Caller::Runtime, Some(&other_digest), &replacement), Some(Ok(vec![])));
    assert!(!b.win.windows(key.len()).any(|w| w == key));
    assert_eq!(call(&mut b, VAULT_UNWRAP, epoch, Caller::Runtime, Some(&other_digest), &replacement), Some(Ok(key.to_vec())));
    assert_eq!(call(&mut b, VAULT_UNWRAP, epoch, Caller::Runtime, Some(&binding), &replacement), Some(Err(-13)));
    assert_eq!(call(&mut b, VAULT_REWRAP, epoch, Caller::Runtime, Some(&other_owner), &request), Some(Err(-22)));
    assert_eq!(call(&mut b, VAULT_REWRAP, epoch, Caller::Display, Some(&other_digest), &request), None);
    assert_eq!(call(&mut b, VAULT_REWRAP, epoch, Caller::Fingerprint, Some(&other_digest), &request), None);
    for different in [&other_owner,&other_digest,&other_slot] {
        assert_eq!(call(&mut b,VAULT_UNWRAP,epoch,Caller::Runtime,Some(different),&sealed),Some(Err(-13)));
    }
    assert_eq!(call(&mut b,VAULT_UNWRAP,epoch.wrapping_add(1),Caller::Runtime,Some(&binding),&sealed),Some(Err(-13)));
    assert_eq!(call(&mut b,VAULT_UNWRAP,epoch,Caller::Display,Some(&binding),&sealed),None);
    assert_eq!(call(&mut b,VAULT_UNWRAP,epoch,Caller::Fingerprint,Some(&binding),&sealed),None);
    assert_eq!(call(&mut b,VAULT_LOCK,0,Caller::Runtime,None,&[]),None);
    assert_eq!(call(&mut b,VAULT_LOCK,0,Caller::Display,None,&[]),Some(Ok(vec![])));
    assert_eq!(call(&mut b,VAULT_EPOCH,0,Caller::Runtime,None,&[]),Some(Err(-13)));
    assert_eq!(call(&mut b, VAULT_REWRAP, epoch, Caller::Runtime, Some(&other_digest), &request), Some(Err(-13)));
    assert_eq!(b.unlock_as(None,Caller::Runtime).state,crate::vfsproto::OPEN);
    assert_eq!(call(&mut b,VAULT_UNWRAP,epoch,Caller::Runtime,Some(&binding),&sealed),Some(Err(-13)));
    assert_eq!(b.unlock(None).state,crate::vfsproto::OPEN);
    assert_eq!(call(&mut b,VAULT_UNWRAP,epoch,Caller::Runtime,Some(&binding),&sealed),Some(Ok(key.to_vec())));
    let mut damaged=sealed.clone();damaged[8]=if damaged[8]==b'a'{b'b'}else{b'a'};
    assert_eq!(call(&mut b,VAULT_UNWRAP,epoch,Caller::Runtime,Some(&binding),&damaged),Some(Err(-13)));
    b.put("vaultproof.vlt",&sealed);
    drop(b);
    let (mut b,why)=Boot::new(&dev,None);
    assert_eq!(why,"");
    let epoch=b.epoch;
    let saved=b.read("vaultproof.vlt").unwrap();
    assert_eq!(saved,sealed);
    assert_eq!(call(&mut b,VAULT_UNWRAP,epoch,Caller::Runtime,Some(&binding),&saved),Some(Ok(key.to_vec())));
}
