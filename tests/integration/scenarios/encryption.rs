//! Encryption at rest end to end on the host: the shipped trusted UI rules
//! (sysui.rs) typing into the shipped Storage (mount.rs, volume.rs, crypt/)
//! over a disk that keeps what the phone wrote, across reboots. What the
//! QEMU test adds is the same on the real kernel and a raw disk image
//! (targets/qemu/test_system.py `encrypted_at_rest`).
use crate::storage::{crypt, mount, violetfs, volume};
use crate::testdisk::TestDisk;
use crate::world::*;

/// Where /data's volume is on these phones' 1 MiB disk (extent.rs `small`).
const FIRST: usize = 1120;
const COUNT: usize = 928;
const KEY_BLOCK: usize = FIRST + volume::HEADER as usize;

fn phone() -> World {
    World::boot(Image::new())
}
fn sector(disk: &TestDisk, n: usize) -> Vec<u8> {
    disk.image()[n * 512..][..512].to_vec()
}
fn params(disk: &TestDisk) -> crypt::Params {
    crypt::params(&mut volume::keyed(volume::Part::new(disk.clone(), FIRST as u64, COUNT as u64)), &crate::storage::root_key()).unwrap()
}
/// Settings > Passcode > Set passcode; `code` on the pad, or on the keyboard if it has letters.
fn set_passcode(w: &mut World, code: &str) {
    let settings = w.open_app("settings");
    assert_eq!(w.app(settings).sys("passcode set"), "ok");
    w.settle();
    w.type_code(code);
    w.type_code(code);
    assert_eq!(w.logged("trusted ui: passcode set"), 1, "{}", w.log());
    w.front(None);
}
fn disk_of(w: World) -> (Image, Persisted, TestDisk) {
    let (image, kept) = w.shutdown();
    let disk = kept.disk.clone().unwrap();
    (image, kept, disk)
}

#[test]
fn the_first_boot_makes_an_encrypted_volume_and_the_passcode_opens_it_at_the_next() {
    let mut w = phone();
    assert_eq!(w.logged("/data: volume made"), 1, "{}", w.log());
    assert!(!w.locked() && w.rt.home.is_some(), "no passcode: the root key alone opens it");
    let disk = crate::storage::disk().unwrap();
    // The header names the cipher; the key block follows it.
    let header = sector(&disk, FIRST);
    assert!(header.starts_with(b"VioletOS data volume v1\n") && header[24..28] == 2u32.to_le_bytes());
    assert_eq!(&sector(&disk, KEY_BLOCK)[..8], b"VKB1\x01\0\0\0");
    assert!(!params(&disk).pin_set);
    set_passcode(&mut w, "1357");
    let p = params(&disk);
    assert!(p.pin_set && !p.alnum && p.pin_iterations == 1000 && p.failures == 0);
    let notes = w.open_app("settings");
    w.app(notes).write_file("/data/settings.city", b"city=Lisbon\n").unwrap();

    // Next boot: locked, /data closed, nothing running, nothing of /data in memory.
    let mut w = w.reboot();
    assert!(w.locked() && !crate::open::trusted_ui::opened());
    assert_eq!(w.rt.apps.iter().flatten().count(), 0);
    assert!(w.rt.fs.contents("/data/settings.city").is_none(), "/data is not read before the passcode");
    assert_eq!(crate::storage::diag(), "", "waiting for the passcode is not a fault");
    // A wrong one is counted in the key block, on the disk.
    w.enter("2468");
    assert_eq!(w.logged("trusted ui: wrong passcode"), 1);
    assert_eq!(params(&crate::storage::disk().unwrap()).failures, 1);
    assert!(w.locked() && w.rt.fs.contents("/data/settings.city").is_none());
    // The right one opens the volume: /data comes in, then Home.
    w.enter("1357");
    assert!(!w.locked() && crate::open::trusted_ui::opened());
    assert_eq!(w.rt.fs.contents("/data/settings.city"), Some(&b"city=Lisbon\n"[..]));
    assert!(w.rt.home.is_some());
    assert_eq!(params(&crate::storage::disk().unwrap()).failures, 0);
}

#[test]
fn wrong_passcodes_back_off_in_storage_across_a_reboot() {
    let mut w = phone();
    set_passcode(&mut w, "1357");
    let mut w = w.reboot();
    for n in 1..=5 {
        w.enter("0000");
        assert_eq!(w.logged("trusted ui: wrong passcode"), n);
    }
    // A reboot does not clear it: the count is in the key block.
    let mut w = w.reboot();
    assert_eq!(params(&crate::storage::disk().unwrap()).failures, 5);
    w.enter("1357");
    assert!(w.locked(), "the back-off holds after a reboot");
    // Storage refuses on its own, even a request from Display that skips the
    // lock screen's wait (server.rs `key_call`, through Display's window).
    let secret = crate::open::sysui::kdf::pbkdf2(b"1357", &params(&crate::storage::disk().unwrap()).pin_salt, 1000);
    let mut data = [0u8; 96 + 32];
    data[96..].copy_from_slice(&secret);
    let answer = crate::display::with(|_, b| crate::display::server::key_call(b, crate::display::server::vfsproto::UNLOCK, &data)).unwrap();
    assert_eq!(answer.state, crate::display::trusted::State::Wait);
    assert!(answer.wait > 0 && answer.wait <= 30);
    assert_eq!(params(&crate::storage::disk().unwrap()).failures, 5, "a refused attempt is not counted");
    w.advance_secs(31);
    w.enter("1357");
    assert!(!w.locked());
}

#[test]
fn after_a_reboot_the_back_off_is_waited_once_from_boot() {
    let mut w = phone();
    set_passcode(&mut w, "1357");
    let mut w = w.reboot();
    for _ in 0..5 {
        w.enter("0000");
    }
    // The lock screen and Storage both count the 30 s from boot (Storage
    // from the boot's first UNLOCK), so the first passcode after it opens.
    let mut w = w.reboot();
    w.advance_secs(31);
    w.enter("1357");
    assert!(!w.locked(), "{}", w.log());
}

#[test]
fn changing_the_passcode_rewraps_the_key_and_rewrites_no_data() {
    let mut w = phone();
    set_passcode(&mut w, "1357");
    let disk = crate::storage::disk().unwrap();
    let before = disk.image();
    // Change it to a long one with letters, on the trusted UI's keyboard.
    let settings = w.open_app("settings");
    assert_eq!(w.app(settings).sys("passcode set"), "ok");
    w.settle();
    w.enter("1357");
    w.type_code("Violet-pass.2026");
    w.type_code("Violet-pass.2026");
    assert_eq!(w.logged("trusted ui: passcode set"), 2, "{}", w.log());
    let after = disk.image();
    let (head, keys) = (FIRST * 512, (KEY_BLOCK + volume::KEYS as usize) * 512);
    assert_ne!(after[head..keys], before[head..keys], "the key block is rewritten");
    assert_eq!(after[keys..(FIRST + COUNT) * 512], before[keys..(FIRST + COUNT) * 512], "no sector of the volume is");
    assert!(params(&disk).alnum, "the lock screen will open on the keyboard");
    // The old passcode opens nothing now; the new one opens the volume.
    let mut w = w.reboot();
    assert!(crate::display::with(|d, _| d.ui.pass.keyboard));
    w.type_code("1357");
    assert!(w.locked());
    w.type_code("Violet-pass.2026");
    assert!(!w.locked() && crate::open::trusted_ui::opened());
    // Off: the root key alone opens it at the next boot.
    let settings = w.open_app("settings");
    assert_eq!(w.app(settings).sys("passcode off"), "ok");
    w.settle();
    w.type_code("Violet-pass.2026");
    assert_eq!(w.logged("trusted ui: passcode off"), 1, "{}", w.log());
    let w = w.reboot();
    assert!(!w.locked() && w.rt.home.is_some());
}

#[test]
fn a_volume_that_does_not_open_stays_closed_and_is_not_touched() {
    let mut w = phone();
    set_passcode(&mut w, "1357");
    let (image, kept, disk) = disk_of(w);
    // Both copies of the key block damaged: never formatted, never opened.
    for copy in 0..2 {
        disk.0.borrow_mut().image[(KEY_BLOCK + copy) * 512 + 70] ^= 1;
    }
    let damaged = disk.image();
    let mut w = World::boot_with(image.clone(), kept.clone(), 5);
    assert!(w.locked() && !crate::open::trusted_ui::opened());
    assert_eq!(w.logged("/data: volume closed (DATA KEY)"), 1, "{}", w.log());
    assert_eq!(crate::storage::diag(), "DATA KEY");
    w.enter("1357");
    assert!(w.locked() && w.rt.apps.iter().flatten().count() == 0, "no passcode opens it");
    assert!(w.rt.fs.contents("/data/settings.city").is_none());
    assert_eq!(disk.image(), damaged, "nothing was written over it");
    drop(w);
    // Another phone's root key, or none at all: the same.
    for (root, why) in [(RootFrom::Other, "DATA KEY"), (RootFrom::Missing, "DATA NO ROOT KEY")] {
        let fresh = TestDisk::from_image(damaged.clone());
        for copy in 0..2 {
            fresh.0.borrow_mut().image[(KEY_BLOCK + copy) * 512 + 70] ^= 1;
        }
        let intact = fresh.image();
        let w = World::boot_with(image.clone(), Persisted { disk: Some(fresh.clone()), root: Some(root), ..kept.clone() }, 6);
        assert!(w.locked() && w.rt.apps.iter().flatten().count() == 0);
        assert_eq!(crate::storage::diag(), why);
        assert_eq!(fresh.image(), intact);
    }
}

/// An earlier build's volume: header cipher 1, VioletFS in the clear after
/// it, the place record done, and an old open-app slot (files.rs) in the clear.
fn plaintext_disk() -> TestDisk {
    let disk = TestDisk::new(crate::storage::SECTORS);
    let mut fs = violetfs::Fs::new(volume::Part::new(disk.clone(), FIRST as u64 + 8, COUNT as u64 - 8));
    fs.format(62, 16).unwrap();
    let ino = fs.create(violetfs::ROOT, b"networks", violetfs::S_FILE | 0o600, 0).unwrap();
    fs.write(ino, 0, b"PLAINTEXT-WIFI-KEY-violet-home").unwrap();
    fs.commit().unwrap();
    let mut h = [0u8; 512];
    h[..24].copy_from_slice(b"VioletOS data volume v1\n");
    h[24..28].copy_from_slice(&1u32.to_le_bytes());
    h[28..36].copy_from_slice(&((COUNT as u64 - 8) / 8 * 8).to_le_bytes());
    let sum = violetfs::crc32(&h[..508]);
    h[508..].copy_from_slice(&sum.to_le_bytes());
    let place = crate::extent::Place { first: FIRST as u32, count: COUNT as u32, raw: false };
    let mut image = disk.0.borrow_mut();
    image.image[FIRST * 512..][..512].copy_from_slice(&h);
    image.image[(FIRST + 1) * 512..][..512].copy_from_slice(&h);
    for copy in 0..2 {
        image.image[(mount::RECORD + copy) * 512..][..512].copy_from_slice(&mount::record(place, true));
    }
    // An old copy of the same file in the open apps' first slot (legacy.rs `base`).
    image.image[(32 + 28 * 2 * 9 + 1) * 512..][..30].copy_from_slice(b"PLAINTEXT-WIFI-KEY-violet-home");
    drop(image);
    disk
}

#[test]
fn an_earlier_plaintext_volume_is_erased_and_made_again_encrypted_never_mounted() {
    let disk = plaintext_disk();
    let marker = b"PLAINTEXT-WIFI-KEY-violet-home";
    assert!(disk.image().windows(marker.len()).filter(|w| w == marker).count() == 2);
    let mut w = World::boot_with(Image::new(), Persisted { disk: Some(disk.clone()), ..Persisted::default() }, 7);
    assert_eq!(w.logged("/data: volume made"), 1, "{}", w.log());
    assert!(!w.locked() && w.rt.home.is_some(), "a new, empty /data with no passcode");
    assert!(w.rt.fs.contents("/data/networks").is_none(), "nothing of the old volume is read, in the clear or through the cipher");
    assert!(!disk.image().windows(marker.len()).any(|w| w == marker), "the old plaintext is gone from the volume and the slots");
    assert_eq!(sector(&disk, FIRST)[24..28], 2u32.to_le_bytes());
    // Wi-Fi saved on the new volume (Settings' networks, the runtime's file) survives a reboot.
    let settings = w.open_app("settings");
    w.app(settings).write_file("/data/settings.wifi", b"VIOLET HOME\n").unwrap();
    let w = w.reboot();
    assert_eq!(w.logged("/data: volume made"), 0, "made once");
    assert_eq!(w.rt.fs.contents("/data/settings.wifi"), Some(&b"VIOLET HOME\n"[..]));
}

#[test]
fn the_handsets_root_key_is_made_once_on_the_disk_and_a_lost_one_makes_a_new_volume() {
    let kept = Persisted { root: Some(RootFrom::Disk), ..Persisted::default() };
    let mut w = World::boot_with(Image::new(), kept, 8);
    assert_eq!(w.logged("/data: volume made"), 1, "{}", w.log());
    let disk = crate::storage::disk().unwrap();
    let root = sector(&disk, mount::ROOT_SECTOR);
    assert!(root.starts_with(b"VioletOS root key v1\n") && sector(&disk, mount::ROOT_SECTOR + 1) == root);
    set_passcode(&mut w, "1357");
    // Kept: the next boot finds the same key and the passcode.
    let mut w = w.reboot();
    assert!(w.locked() && sector(&disk, mount::ROOT_SECTOR) == root);
    w.enter("1357");
    assert!(!w.locked());
    // Not hardware-bound: whoever reads these two sectors has the root key;
    // only the passcode stands between them and the volume.
    let (image, kept, disk) = disk_of(w);
    // A damaged root key is not replaced: closed.
    let bad = TestDisk::from_image(disk.image());
    bad.0.borrow_mut().image[mount::ROOT_SECTOR * 512 + 40] ^= 1;
    bad.0.borrow_mut().image[(mount::ROOT_SECTOR + 1) * 512 + 40] ^= 1;
    let w2 = World::boot_with(image.clone(), Persisted { disk: Some(bad), ..kept.clone() }, 9);
    assert!(w2.locked());
    assert_eq!(crate::storage::diag(), "DATA ROOT DAMAGED");
    drop(w2);
    // Both sectors erased (the first megabyte wiped): a new key, and so a new
    // empty volume: nothing under the old key can be read again.
    let wiped = TestDisk::from_image(disk.image());
    wiped.0.borrow_mut().image[mount::ROOT_SECTOR * 512..(mount::ROOT_SECTOR + 2) * 512].fill(0);
    let w3 = World::boot_with(image, Persisted { disk: Some(wiped.clone()), dirs: vec![], data: vec![], ..kept }, 10);
    assert_eq!(w3.logged("/data: volume made"), 1, "{}", w3.log());
    assert!(!w3.locked() && sector(&wiped, mount::ROOT_SECTOR) != root);
}

#[test]
fn credential_vault_display_gate_and_storage_latch_follow_trusted_ui() {
    use crate::open::trusted_ui;
    use crate::protocol::{Message,EXECUTE,SCREEN_VAULT_QUERY,OK};
    use crate::storage::{Port,writeback::{Port as _,proto::Req},mount::credential::wire::VAULT_EPOCH};
    fn display_allows(pid:u32)->bool {
        trusted_ui::call(Message::new(EXECUTE,SCREEN_VAULT_QUERY,0).with_arg(pid)).op==OK
    }
    fn storage_allows()->bool {
        let r=Port.call(&Req{op:VAULT_EPOCH,..Req::default()},b"",b"");
        r.status==0 && r.epoch!=0
    }
    let mut w=phone();
    w.install("vaultfixture","caps: mic\n");
    let app=w.open_app("vaultfixture");
    w.present(app,0xff334455);
    let pid=w.rt.apps[app].as_ref().unwrap().pid;
    assert!(display_allows(pid));
    assert!(storage_allows());
    assert!(!display_allows(pid+1));
    w.front(None);
    assert!(!display_allows(pid));
    w.front(Some(app));
    assert!(display_allows(pid));
    assert_eq!(w.app(app).sys("consent mic"),"pending");
    w.settle();
    assert!(!display_allows(pid),"trusted consent overlay blocks the credential query");
    w.answer_prompt(false);
    assert!(display_allows(pid));
    set_passcode(&mut w,"1357");
    w.front(Some(app));
    assert!(display_allows(pid));
    let home=w.rt.home.unwrap();
    assert_eq!(w.app(home).sys("lock"),"ok");
    w.settle();
    assert!(w.locked());
    assert!(!display_allows(pid));
    assert!(!storage_allows(),"Display's independent lock closed Storage's vault latch");
    w.enter("1357");
    w.front(Some(app));
    assert!(!w.locked());
    assert!(display_allows(pid));
    assert!(storage_allows(),"successful verified PIN reopens the same Storage vault latch");
}
