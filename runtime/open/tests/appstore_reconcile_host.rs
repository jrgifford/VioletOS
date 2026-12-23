//! Host unit tests for Phase 2 Open Runtime app reconciliation & in-place updates
//! (`runtime/open/{appstore.rs, fs.rs}`):
//! 1. `Store::load` reconciles superseded `APPSTORE` entries (single ELF and VBDL1 bundle)
//!    when a built-in image app arrives at `/apps/<name>` via OTA without shadowing or
//!    stripping `/apps/.home`.
//! 2. `Store::remove` un-shadows built-in `/apps/<name>` via `Fs::unshadow` without hiding it.
//! 3. `Store::update_app`, `push_bundle_finish_verified`, and `abort_bundle_upload` enforce
//!    collision, alignment, and full-stream SHA-256 verification invariants.
#![allow(dead_code, unused_imports, unused_macros)]
extern crate alloc;

#[macro_export]
macro_rules! log {
    ($($arg:tt)*) => {{
        let _ = core::format_args!($($arg)*);
    }};
}

mod syscall {
    pub const ENOENT: i32 = -2;
    pub const EEXIST: i32 = -17;
    pub const ENOTDIR: i32 = -20;
    pub const EISDIR: i32 = -21;
    pub const ENOTEMPTY: i32 = -39;
}

mod sys {
    pub fn now_ns() -> u64 {
        0
    }
}

mod memory {
    pub mod pagein {
        pub fn forget(_prefix: &str) {}
    }
}

#[path = "../../../system/sentinel/common.rs"]
mod wire;

mod policy {
    pub use super::wire::{envelope, image_manifest, owns_data, shared_by_image, split_manifest, STAGED};
}

#[path = "../sort.rs"]
mod sort;
#[path = "../inflate.rs"]
mod inflate;
#[path = "../fs.rs"]
mod fs;
#[path = "../bundle.rs"]
mod bundle;
#[path = "../appstore.rs"]
mod appstore;

pub fn sha256(data: &[u8]) -> [u8; 32] {
    let mut h = bundle::Sha256::new();
    h.update(data);
    h.finish()
}

/// New-format CPIO archive containing minimal directories & image files.
fn build_cpio(files: &[(&str, &[u8], u32)]) -> Vec<u8> {
    let mut out = Vec::new();
    let push_entry = |out: &mut Vec<u8>, ino: u32, name: &str, mode: u32, data: &[u8]| {
        let namesize = name.len() + 1;
        let hdr = format!(
            "070701{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}",
            ino,
            mode,
            0u32,
            0u32,
            1u32,
            0u32,
            data.len() as u32,
            0u32,
            0u32,
            0u32,
            0u32,
            namesize as u32,
            0u32,
        );
        out.extend_from_slice(hdr.as_bytes());
        out.extend_from_slice(name.as_bytes());
        out.push(0);
        while out.len() % 4 != 0 {
            out.push(0);
        }
        out.extend_from_slice(data);
        while out.len() % 4 != 0 {
            out.push(0);
        }
    };
    for (idx, &(path, data, mode)) in files.iter().enumerate() {
        push_entry(&mut out, (idx + 1) as u32, path, mode, data);
    }
    push_entry(&mut out, (files.len() + 1) as u32, "TRAILER!!!", 0, &[]);
    while out.len() % 512 != 0 {
        out.push(0);
    }
    out
}

fn leaked_cpio(files: &[(&str, &[u8], u32)]) -> &'static [u8] {
    Box::leak(build_cpio(files).into_boxed_slice())
}

struct HostMedium {
    sectors: Vec<[u8; 512]>,
    sealed_gen: Option<u32>,
    sealed_digest: [u8; 32],
    sealed_tag: [u8; 32],
    write_budget: Option<usize>,
    refuse_check: bool,
    fail_read: Option<u32>,
}

impl HostMedium {
    fn new(sector_count: usize) -> Self {
        Self {
            sectors: vec![[0u8; 512]; sector_count],
            sealed_gen: None,
            sealed_digest: [0u8; 32],
            sealed_tag: [0u8; 32],
            write_budget: None,
            refuse_check: false,
            fail_read: None,
        }
    }

    fn tag_for(generation: u32, digest: &[u8; 32]) -> [u8; 32] {
        let mut h = bundle::Sha256::new();
        h.update(b"TEST_SEAL_KEY");
        h.update(&generation.to_le_bytes());
        h.update(digest);
        h.finish()
    }
}

impl appstore::Medium for HostMedium {
    fn sectors(&mut self) -> u32 {
        self.sectors.len() as u32
    }
    fn read(&mut self, first: u32, count: u32, out: &mut Vec<u8>) -> bool {
        let Some(end) = first.checked_add(count) else { return false };
        if end as usize > self.sectors.len() || self.fail_read.is_some_and(|at| (first..end).contains(&at)) {
            return false;
        }
        for s in &self.sectors[first as usize..end as usize] {
            out.extend_from_slice(s);
        }
        true
    }
    fn write(&mut self, first: u32, data: &[u8]) -> bool {
        if let Some(left) = &mut self.write_budget {
            if *left == 0 { return false; }
            *left -= 1;
        }
        for (i, chunk) in data.chunks(512).enumerate() {
            let Some(sec) = self.sectors.get_mut(first as usize + i) else { return false };
            sec.fill(0);
            sec[..chunk.len()].copy_from_slice(chunk);
        }
        true
    }
    fn flush(&mut self) -> bool {
        true
    }
    fn seal(&mut self, generation: u32, digest: &[u8; 32]) -> Option<[u8; 32]> {
        if self.sealed_gen.is_some_and(|g| generation <= g) { return None; }
        Some(Self::tag_for(generation, digest))
    }
    fn check(&mut self, generation: u32, digest: &[u8; 32], tag: Option<&[u8; 32]>) -> Option<(u64, u32, bool)> {
        if self.refuse_check { return None; }
        let verdict = match tag {
            Some(tag) if tag != &Self::tag_for(generation, digest) => appstore::CHECK_BAD,
            _ if self.sealed_gen.is_some_and(|g| generation < g) => appstore::CHECK_STALE,
            Some(tag) => {
                self.sealed_gen = Some(generation);
                self.sealed_digest = *digest;
                self.sealed_tag = *tag;
                appstore::CHECK_OK
            },
            None if self.sealed_gen.is_none() => appstore::CHECK_FIRST,
            None if self.sealed_gen.is_some_and(|g| generation < g) => appstore::CHECK_STALE,
            None => appstore::CHECK_NEWER,
        };
        Some((verdict, self.sealed_gen.unwrap_or(0), self.sealed_gen.is_some()))
    }
}

fn hex_lower(digest: &[u8; 32]) -> String {
    let mut s = String::with_capacity(64);
    for b in digest {
        use core::fmt::Write;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

#[test]
fn ota_reconciles_superseded_elf_and_preserves_builtin_and_home_titles() {
    let mut medium = HostMedium::new(2048);

    // Boot 1 (trimmed image without notes): user installs `notes` from Store.
    let img_v1 = leaked_cpio(&[
        ("apps", &[], 0o040755),
        ("apps/.home", b"store\tStore\n", 0o100644),
        ("apps/.manifests", b"@store\ncaps: net\n", 0o100644),
    ]);
    let mut fs1 = fs::Fs::new(img_v1);
    let mut store1 = appstore::Store::load(&mut fs1, &mut medium);
    let old_notes = b"\x7fELF old-store-notes".to_vec();
    let d1 = sha256(&old_notes);
    *fs1.writable(&format!("/tmp/get-{}", hex_lower(&d1)), true, true, 0).unwrap() = old_notes.clone();
    assert_eq!(store1.add_app(&mut fs1, &mut medium, "notes", "Notes", &hex_lower(&d1), 1), Ok(true));
    assert_eq!(fs1.contents("/apps/notes"), Some(old_notes.as_slice()));

    // Boot 2 (OTA restores built-in `notes`): Store::load must drop APPSTORE's `notes`,
    // avoid shadowing built-in `/apps/notes`, and keep `/apps/.home` clean with `notes\tNotes`.
    let builtin_notes = b"\x7fELF builtin-ota-notes";
    let img_v2 = leaked_cpio(&[
        ("apps", &[], 0o040755),
        ("apps/notes", builtin_notes, 0o100755),
        ("apps/.home", b"notes\tNotes\nstore\tStore\n", 0o100644),
        ("apps/.manifests", b"@notes\ncaps:\n@store\ncaps: net\n", 0o100644),
    ]);
    let mut fs2 = fs::Fs::new(img_v2);
    let store2 = appstore::Store::load(&mut fs2, &mut medium);
    assert!(store2.entries.is_empty(), "superseded entry should be reclaimed: {:?}", store2.list());
    assert_eq!(fs2.contents("/apps/notes"), Some(&builtin_notes[..]));
    assert!(!fs2.from_layer("/apps/notes"));
    assert_eq!(fs2.contents("/apps/.home"), Some(&b"notes\tNotes\nstore\tStore\n"[..]));

    // Subsequent boot after reclamation stays sealed and clean.
    let mut fs3 = fs::Fs::new(img_v2);
    let store3 = appstore::Store::load(&mut fs3, &mut medium);
    assert!(store3.entries.is_empty());
    assert_eq!(fs3.contents("/apps/notes"), Some(&builtin_notes[..]));
}

#[test]
fn ota_reconciles_superseded_bundle_without_mounting_or_pending_verification() {
    let mut medium = HostMedium::new(4096);
    let img_v1 = leaked_cpio(&[
        ("apps", &[], 0o040755),
        ("apps/.home", b"store\tStore\n", 0o100644),
        ("apps/.manifests", b"@store\ncaps: net\n", 0o100644),
    ]);
    let mut fs1 = fs::Fs::new(img_v1);
    let mut store1 = appstore::Store::load(&mut fs1, &mut medium);
    let raw_bundle = bundle::encode("bin/ladybird", "net\n", &[
        ("bin/ladybird", 0o755, b"\x7fELF store-ladybird"),
        ("lib/libweb.so", 0o644, &[0x5a; 4096]),
    ])
    .unwrap();
    let digest = sha256(&raw_bundle);
    assert_eq!(store1.push_bundle_chunk(&mut fs1, &mut medium, "ladybird", "Browser", 0, &raw_bundle, 1), Ok(false));
    assert_eq!(
        store1.push_bundle_finish_verified(&mut fs1, &mut medium, "ladybird", raw_bundle.len() as u32, digest, 1),
        Ok(())
    );
    assert_eq!(fs1.resolve_app_entry("/apps/ladybird"), Some("/apps/ladybird/bin/ladybird"));

    // OTA introduces built-in `/apps/ladybird`.
    let builtin = b"\x7fELF builtin-ladybird";
    let img_v2 = leaked_cpio(&[
        ("apps", &[], 0o040755),
        ("apps/ladybird", builtin, 0o100755),
        ("apps/.home", b"ladybird\tLadybird\nstore\tStore\n", 0o100644),
        ("apps/.manifests", b"@ladybird\ncaps: net\n@store\ncaps: net\n", 0o100644),
    ]);
    let mut fs2 = fs::Fs::new(img_v2);
    let store2 = appstore::Store::load(&mut fs2, &mut medium);
    assert!(store2.entries.is_empty());
    assert!(!store2.verifying());
    assert!(fs2.bundle_file("/apps/ladybird/bin/ladybird").is_none());
    assert_eq!(fs2.contents("/apps/ladybird"), Some(&builtin[..]));
    assert_eq!(fs2.contents("/apps/.home"), Some(&b"ladybird\tLadybird\nstore\tStore\n"[..]));
}

#[test]
fn deleting_a_bundle_from_full_store_frees_a_durable_slot() {
    let image = leaked_cpio(&[("apps", &[], 0o040755), ("apps/.home", b"", 0o100644)]);
    let mut medium = HostMedium::new(4096);
    let mut fs = fs::Fs::new(image);
    let mut store = appstore::Store::load(&mut fs, &mut medium);
    let notes = bundle::encode("notes", "", &[("notes", 0o755, b"\x7fELF notes")]).unwrap();
    let digest = sha256(&notes);
    assert_eq!(store.push_bundle_chunk(&mut fs, &mut medium, "notes", "Notes", 0, &notes, 1), Ok(false));
    assert_eq!(store.push_bundle_finish_verified(&mut fs, &mut medium, "notes", notes.len() as u32, digest, 1), Ok(()));
    let program = b"\x7fELF game".to_vec();
    let hash = hex_lower(&sha256(&program));
    let staged = format!("/tmp/get-{hash}");
    for n in 0..30 {
        *fs.writable(&staged, true, true, 0).unwrap() = program.clone();
        assert_eq!(store.add_app(&mut fs, &mut medium, &format!("game{n}"), "Game", &hash, 1), Ok(true));
    }
    assert_eq!(store.entries.len(), 31);
    *fs.writable(&staged, true, true, 0).unwrap() = program.clone();
    assert_eq!(store.add_app(&mut fs, &mut medium, "dots", "Dots", &hash, 1), Err("too many installed apps"));
    assert_eq!(store.remove(&mut fs, &mut medium, "notes"), Ok(()));
    assert_eq!(store.entries.len(), 30);
    assert!(fs.stat("/apps/notes").is_none());
    assert_eq!(store.add_app(&mut fs, &mut medium, "dots", "Dots", &hash, 2), Ok(true));

    let mut rebooted_fs = fs::Fs::new(image);
    let rebooted_store = appstore::Store::load(&mut rebooted_fs, &mut medium);
    assert_eq!(rebooted_store.entries.len(), 31);
    assert!(!rebooted_store.entries.iter().any(|e| e.name == "notes"));
    assert!(rebooted_fs.stat("/apps/notes").is_none());
    assert_eq!(rebooted_fs.contents("/apps/dots"), Some(program.as_slice()));
}

#[test]
fn remove_unshadows_image_app_via_unshadow_and_never_hides_it() {
    let mut medium = HostMedium::new(2048);
    let builtin_compass = b"\x7fELF builtin-compass";
    let img_only_store = leaked_cpio(&[
        ("apps", &[], 0o040755),
        ("apps/.home", b"store\tStore\n", 0o100644),
        ("apps/.manifests", b"@store\ncaps: net\n", 0o100644),
    ]);
    let mut fs1 = fs::Fs::new(img_only_store);
    let mut store = appstore::Store::load(&mut fs1, &mut medium);
    let store_compass = b"\x7fELF store-compass".to_vec();
    let d = sha256(&store_compass);
    *fs1.writable(&format!("/tmp/get-{}", hex_lower(&d)), true, true, 0).unwrap() = store_compass;
    assert_eq!(store.add_app(&mut fs1, &mut medium, "compass", "Compass", &hex_lower(&d), 1), Ok(true));

    // Attach to image Fs containing built-in `/apps/compass` plus a legacy shadow in `layer`.
    let img_with_compass = leaked_cpio(&[
        ("apps", &[], 0o040755),
        ("apps/compass", builtin_compass, 0o100755),
        ("apps/.home", b"compass\tCompass\nstore\tStore\n", 0o100644),
        ("apps/.manifests", b"@compass\ncaps: location\n@store\ncaps: net\n", 0o100644),
    ]);
    let mut fs_shadowed = fs::Fs::new(img_with_compass);
    *fs_shadowed.writable("/apps/compass", true, true, 0o100755).unwrap() = b"\x7fELF shadow".to_vec();
    assert_eq!(store.remove(&mut fs_shadowed, &mut medium, "compass"), Ok(()));
    assert_eq!(fs_shadowed.contents("/apps/compass"), Some(&builtin_compass[..]));
    assert!(!fs_shadowed.from_layer("/apps/compass"));
    assert_eq!(fs_shadowed.contents("/apps/.home"), Some(&b"compass\tCompass\nstore\tStore\n"[..]));

    // Built-in apps cannot be overwritten via add_app, update_app, or chunked bundles.
    let d_new = sha256(b"replacement");
    *fs_shadowed.writable(&format!("/tmp/get-{}", hex_lower(&d_new)), true, true, 0).unwrap() = b"replacement".to_vec();
    assert_eq!(store.add_app(&mut fs_shadowed, &mut medium, "compass", "Compass", &hex_lower(&d_new), 2), Err("name already in use"));
    assert_eq!(store.update_app(&mut fs_shadowed, &mut medium, "compass", "Compass", &hex_lower(&d_new), 2), Err("name already in use"));
}

#[test]
fn update_app_and_verified_chunked_bundle_replace_in_place_and_abort_cleanly() {
    let mut medium = HostMedium::new(4096);
    let img = leaked_cpio(&[
        ("apps", &[], 0o040755),
        ("apps/.home", b"store\tStore\n", 0o100644),
        ("apps/.manifests", b"@store\ncaps: net\n", 0o100644),
    ]);
    let mut fs = fs::Fs::new(img);
    let mut store = appstore::Store::load(&mut fs, &mut medium);

    let v1 = b"\x7fELF kino-v1".to_vec();
    let d1 = sha256(&v1);
    *fs.writable(&format!("/tmp/get-{}", hex_lower(&d1)), true, true, 0).unwrap() = v1.clone();
    assert_eq!(store.add_app(&mut fs, &mut medium, "kino", "Kino", &hex_lower(&d1), 1), Ok(true));

    let v2 = b"\x7fELF kino-v2".to_vec();
    let d2 = sha256(&v2);
    *fs.writable(&format!("/tmp/get-{}", hex_lower(&d2)), true, true, 0).unwrap() = v2.clone();
    assert_eq!(store.add_app(&mut fs, &mut medium, "kino", "Kino", &hex_lower(&d2), 2), Err("remove existing version first"));
    assert_eq!(store.update_app(&mut fs, &mut medium, "kino", "Kino 2", &hex_lower(&d2), 2), Ok(true));
    assert_eq!(fs.contents("/apps/kino"), Some(v2.as_slice()));
    let home = core::str::from_utf8(fs.contents("/apps/.home").unwrap()).unwrap();
    assert_eq!(home.matches("kino\t").count(), 1);
    assert!(home.contains("kino\tKino 2\n"));

    // Non-final chunk not divisible by 512 is refused cleanly.
    let big_bundle = bundle::encode("bin/kino", "net\n", &[
        ("bin/kino", 0o755, b"\x7fELF kino-bundle"),
        ("share/data.bin", 0o644, &[0x33; 2000]),
    ])
    .unwrap();
    assert_eq!(
        store.push_bundle_chunk(&mut fs, &mut medium, "kino", "Kino 3", 0, &big_bundle[..1000], 3),
        Err("bundle chunk unaligned")
    );
    store.abort_bundle_upload("kino");

    // 512-byte-aligned streaming with wrong digest fails without committing, then succeeds with right digest.
    let split = 512;
    assert_eq!(
        store.push_bundle_chunk(&mut fs, &mut medium, "kino", "Kino 3", 0, &big_bundle[..split], 4),
        Ok(false)
    );
    assert_eq!(
        store.push_bundle_chunk(&mut fs, &mut medium, "kino", "Kino 3", split as u32, &big_bundle[split..], 4),
        Ok(false)
    );
    assert_eq!(
        store.push_bundle_finish_verified(&mut fs, &mut medium, "kino", big_bundle.len() as u32, [0xff; 32], 4),
        Err("download changed")
    );
    assert_eq!(fs.contents("/apps/kino"), Some(v2.as_slice()), "failed verification leaves v2 intact");

    let good_sha = sha256(&big_bundle);
    assert_eq!(
        store.push_bundle_chunk(&mut fs, &mut medium, "kino", "Kino 3", 0, &big_bundle[..split], 5),
        Ok(false)
    );
    assert_eq!(
        store.push_bundle_chunk(&mut fs, &mut medium, "kino", "Kino 3", split as u32, &big_bundle[split..], 5),
        Ok(false)
    );
    assert_eq!(
        store.push_bundle_finish_verified(&mut fs, &mut medium, "kino", big_bundle.len() as u32, good_sha, 5),
        Ok(())
    );
    assert_eq!(fs.resolve_app_entry("/apps/kino"), Some("/apps/kino/bin/kino"));
    assert_eq!(store.remove(&mut fs, &mut medium, "kino"), Ok(()));
    assert_eq!(fs.resolve_app_entry("/apps/kino"), None);
}

#[test]
fn protected_release_approval_is_bound_to_the_stage_and_directory_survives_cut() {
    let mut medium = HostMedium::new(4096);
    let image = leaked_cpio(&[("apps", &[], 0o040755), ("apps/.home", b"", 0o100644)]);
    let mut fs = fs::Fs::new(image);
    let mut store = appstore::Store::load(&mut fs, &mut medium);
    fn stage(store: &mut appstore::Store, fs: &mut fs::Fs, medium: &mut HostMedium, version: u32) -> (appstore::Provenance, u32, [u8; 32]) {
        let program = [version as u8; 512];
        let bundle = bundle::encode_with("bin/chat", "caps: net\n", &[("bin/chat", 0o755, &program)], true).unwrap();
        for (i, chunk) in bundle.chunks(65536).enumerate() {
            assert_eq!(store.push_bundle_chunk(fs, medium, "chat", "Chat", (i * 65536) as u32, chunk, 0), Ok(false));
        }
        let provenance = appstore::Provenance { publisher: 456, repository: 123, release: version.into(), version: [0, 0, version], commit: [version as u8; 20],
            artifact: sha256(&bundle), slots: vec!["account".into(), "messages".into()] };
        (provenance, bundle.len() as u32, sha256(&program))
    }
    let (p1, len1, d1) = stage(&mut store, &mut fs, &mut medium, 1);
    let initial = store.prepare_release(&mut medium, "chat", len1, p1).unwrap();
    assert!(!initial.requires_migration_approval());
    store.commit_release(&mut fs, &mut medium, initial, 1).unwrap();
    assert_eq!(store.previous_credential("chat", &d1, "account"), None);

    // The VAPPS1 directory has one normal app and one reserved VGZ1 package,
    // and the old reader sees the exact legacy table length.
    let directory = (0..2).map(|copy| &medium.sectors[copy * 4])
        .find(|raw| u32::from_le_bytes(raw[8..12].try_into().unwrap()) == medium.sealed_gen.unwrap()).unwrap();
    assert_eq!(&directory[..8], b"VAPPS1\0\0");
    assert_eq!(u32::from_le_bytes(directory[24..28].try_into().unwrap()), 64);
    assert_eq!(&directory[96..115], b".protected-releases");
    assert!(!store.list().contains(".protected-releases"));
    let bundle_sector = u32::from_le_bytes(directory[80..84].try_into().unwrap());
    let records_sector = u32::from_le_bytes(directory[144..148].try_into().unwrap());
    assert_eq!(&medium.sectors[records_sector as usize][..4], b"VGZ1");

    // Failure reading either the directory or the protected metadata must
    // preserve flash, refuse writes, and recover when the I/O works again.
    for sector in [0, 4, records_sector] {
        medium.fail_read = Some(sector);
        let mut recovery_fs = fs::Fs::new(image);
        let mut recovery = appstore::Store::load(&mut recovery_fs, &mut medium);
        assert!(!recovery.writable());
        assert!(recovery.remove(&mut recovery_fs, &mut medium, "chat").is_err());
        medium.fail_read = None;
    }
    // A transient app-header read must not make its protected extent free.
    medium.fail_read = Some(bundle_sector);
    let mut recovery_fs = fs::Fs::new(image);
    let mut recovery = appstore::Store::load(&mut recovery_fs, &mut medium);
    assert!(recovery.is_protected("chat"));
    assert!(recovery.remove(&mut recovery_fs, &mut medium, "chat").is_err());
    medium.fail_read = None;
    let mut fs = fs::Fs::new(image);
    let mut store = appstore::Store::load(&mut fs, &mut medium);
    assert!(store.writable());
    assert!(store.is_protected("chat"));
    let (p2, len2, d2) = stage(&mut store, &mut fs, &mut medium, 2);
    let prepared = store.prepare_release(&mut medium, "chat", len2, p2.clone()).unwrap();
    assert!(prepared.requires_migration_approval());
    let (p3, len3, _) = stage(&mut store, &mut fs, &mut medium, 3);
    assert!(store.commit_release(&mut fs, &mut medium, prepared, 2).is_err());
    assert!(store.prepare_release(&mut medium, "chat", len3, appstore::Provenance { repository: 456, ..p3.clone() }).is_err());
    assert!(store.push_bundle_finish_verified(&mut fs, &mut medium, "chat", len3, p3.artifact, 3).is_err());
    let (p2, len2, _) = stage(&mut store, &mut fs, &mut medium, 2);
    let prepared = store.prepare_release(&mut medium, "chat", len2, p2.clone()).unwrap();
    medium.write_budget = Some(2); // New metadata and hash table durable, cut before directory.
    assert!(store.commit_release(&mut fs, &mut medium, prepared, 2).is_err());
    medium.write_budget = None;
    let mut fs = fs::Fs::new(image);
    let mut store = appstore::Store::load(&mut fs, &mut medium);
    assert_eq!(store.entries[0].protected.as_ref().unwrap().executable, d1);
    let (p2, len2, _) = stage(&mut store, &mut fs, &mut medium, 2);
    let prepared = store.prepare_release(&mut medium, "chat", len2, p2.clone()).unwrap();
    medium.refuse_check = true; // New directory durable, anchor check response lost.
    store.commit_release(&mut fs, &mut medium, prepared, 2).unwrap();
    medium.refuse_check = false;
    let mut fs = fs::Fs::new(image);
    let mut store = appstore::Store::load(&mut fs, &mut medium);
    assert_eq!(store.previous_credential("chat", &d2, "account"), Some(d1));
    assert_eq!(store.previous_credential("chat", &d1, "account"), None);
    assert_eq!(store.previous_credential("other", &d2, "account"), None);
    assert!(!store.acknowledge_credential(&mut medium, "chat", &d1, "account"));
    medium.write_budget = Some(1);
    assert!(!store.acknowledge_credential(&mut medium, "chat", &d2, "account"));
    medium.write_budget = None;
    assert_eq!(store.previous_credential("chat", &d2, "account"), Some(d1));
    assert!(store.acknowledge_credential(&mut medium, "chat", &d2, "account"));
    let mut fs = fs::Fs::new(image);
    let mut store = appstore::Store::load(&mut fs, &mut medium);
    assert_eq!(store.previous_credential("chat", &d2, "account"), None);
    assert_eq!(store.previous_credential("chat", &d2, "messages"), Some(d1));
    let (p3, len3, _) = stage(&mut store, &mut fs, &mut medium, 3);
    assert!(store.prepare_release(&mut medium, "chat", len3, p3.clone()).is_err());
    assert!(store.acknowledge_credential(&mut medium, "chat", &d2, "messages"));
    assert!(store.prepare_release(&mut medium, "chat", len3, p3).is_ok());
    store.abort_bundle_upload("chat");
    assert!(store.remove(&mut fs, &mut medium, "chat").is_err());
    let overlay = leaked_cpio(&[("apps", &[], 0o040755), ("apps/.home", b"chat\tChat\n", 0o100644),
        ("apps/chat", b"image app", 0o100755)]);
    let mut over_fs = fs::Fs::new(overlay);
    let mut over_store = appstore::Store::load(&mut over_fs, &mut medium);
    assert!(over_store.is_protected("chat"));
    assert_eq!(over_fs.contents("/apps/chat"), Some(b"image app".as_slice()));
    assert!(over_store.remove_erased_protected(&mut over_fs, &mut medium, "chat").is_err());
    let mut fs = fs::Fs::new(image);
    let mut store = appstore::Store::load(&mut fs, &mut medium);
    assert!(store.is_protected("chat"));
    assert_eq!(fs.resolve_app_entry("/apps/chat"), Some("/apps/chat/bin/chat"));
    // The test's trusted installer models the namespace having been erased.
    assert!(store.remove_erased_protected(&mut fs, &mut medium, "chat").is_ok());
    assert!(!store.is_protected("chat"));

}
