//! Encryption at rest: a block device that encrypts every sector of the
//! device under it with XTS-AES-256, and the key block that holds its key.
//! Like VioletFS above it, nothing here touches hardware or IPC, so the same
//! code runs in Storage and in the host tests (tests/host.rs, `make
//! test-unit`). docs/encryption-at-rest.md has the whole picture.
//!
//!   let root = unsafe { crypt::provision::from_page(crypt::provision::QEMU_PAGE) }?;
//!   let key = crypt::unlock_or_format(&mut dev, &root, pin, &mut throttle, now, Some(&mut random48))?;
//!   let fs = Fs::new(crypt::open(dev, key.expose()));      // /data
//!   let apps = crypt::open_extent(extent, key.expose(), crypt::APPS)?;
//!
//! Keys are zeroed when dropped. No key, and nothing computed from one, is
//! ever formatted or logged: the secret types have no `Debug`, and `Error`
//! carries only counters.
use crate::blockdev::{BlockDev, SECTOR};

mod aes;
#[cfg(test)]
mod kat;
pub mod kdf;
mod keys;
pub mod provision;
mod sha;
mod xts;

#[allow(unused_imports)]
pub use keys::{backoff_secs, format, params, set_access, set_pin, unlock, unlock_or_format, Error, NewPin, Params, PinSecret, RootKey, Secret, Throttle, VolumeKey, APPS, DATA, HEADER_SECTORS};
#[allow(unused_imports)]
pub use sha::{hmac, sha256};
#[allow(unused_imports)]
pub use sha::same;
/// Whether XTS may use the CPU's AES instructions (aes.rs).
#[allow(unused_imports)]
pub use aes::use_instructions as use_aes_instructions;
#[allow(unused_imports)]
pub use sha::wipe;

/// Bytes encrypted per call to the device below: 4 KiB for an extent,
/// 16 KiB for the volume so a run of VioletFS blocks reaches the disk as
/// one multi-block command. On the single-threaded seL4 target the scratch
/// buffer lives in `.bss` (0 bytes in the package); on the host it lives
/// in `CryptDev` so parallel tests never share a buffer.
const BATCH: usize = 8 * SECTOR;
pub const DATA_BATCH: usize = 32 * SECTOR;

/// On target the scratch buffer is DATA_BATCH bytes of zeroed private RAM
/// the supervisor maps at this address for Storage alone (supervisor.c
/// STORAGE_SCRATCH). A static would still be in the package: a component's
/// image runs to the end of its .bss, and all of them share one catalog of
/// limited size (package_format.FACTORY_LIMIT).
#[cfg(target_os = "none")]
const SCRATCH: *mut u8 = 0x0280_0000 as *mut u8;
#[cfg(target_os = "none")]
const _: () = assert!(DATA_BATCH == 4 * 4096, "supervisor.c STORAGE_SCRATCH_PAGES maps 16 KiB");

/// The device above sees plaintext sectors `0..sectors()`; the device below
/// holds their ciphertext from sector `base` on. A sector's number above is
/// its XTS tweak, so moving ciphertext to another sector decrypts to noise.
pub struct CryptDev<B: BlockDev, const BUF: usize = BATCH> {
    dev: B,
    xts: xts::Xts,
    base: u64,
    #[cfg(not(target_os = "none"))]
    buf: [u8; BUF],
    /// The volume's integrity key (`open` only; an extent has none).
    auth: Option<Secret<32>>,
}

/// Where the volume's integrity record lies on the device below `open`'s:
/// two sectors of the key block's 4 KiB that the key block does not use.
pub const ANCHOR_SECTOR: u64 = 2;

/// The name the volume code uses for the device.
pub type Dev<B> = CryptDev<B, DATA_BATCH>;

/// The encrypted volume that holds the key block: everything after the
/// header (the first `HEADER_SECTORS` of `dev`), under the volume's `DATA`
/// key. `volume_key` is what `unlock` or `format` returned (`.expose()`).
///
/// The device also authenticates (`BlockDev::mac`, under the volume's
/// integrity key) and lends VioletFS the two sectors of its integrity
/// record (`side_read`, `side_write`), so /data's metadata is checked
/// (violetfs `Seal`, anchor.rs).
pub fn open<B: BlockDev>(dev: B, volume_key: &[u8; 32]) -> Dev<B> {
    let mut d = CryptDev::new(dev, volume_key, DATA, HEADER_SECTORS);
    d.auth = Some(keys::mac_key(volume_key));
    d
}

/// Another device (or extent) encrypted under the same volume key, with no
/// header of its own, under that region's key. `None` for `DATA` (the
/// volume itself, `open`) and any purpose not listed in `EXTENTS`, so two
/// regions can never share a key and tweaks. Confidentiality only: XTS does
/// not stop an old ciphertext of the extent being put back (an installed
/// app rolled back to an older version); see docs/encryption-at-rest.md.
pub fn open_extent<B: BlockDev>(dev: B, volume_key: &[u8; 32], purpose: u8) -> Option<CryptDev<B>> {
    EXTENTS.contains(&purpose).then(|| CryptDev::new(dev, volume_key, purpose, 0))
}
/// The purposes an extent may have. A new region gets a new number here.
pub const EXTENTS: [u8; 1] = [APPS];

impl<B: BlockDev, const BUF: usize> CryptDev<B, BUF> {
    fn new(dev: B, key: &[u8; 32], purpose: u8, base: u64) -> Self {
        CryptDev {
            dev,
            xts: xts::Xts::new(keys::cipher_key(key, purpose).expose()),
            base,
            #[cfg(not(target_os = "none"))]
            buf: [0; BUF],
            auth: None,
        }
    }
    /// The device below, for the key block (`params`, `set_pin`).
    pub fn inner(&mut self) -> &mut B {
        &mut self.dev
    }
    /// The first sector below for `len` bytes at `lba`, if all of it exists.
    fn span(&self, lba: u64, len: usize) -> Result<u64, ()> {
        let end = lba.checked_add((len / SECTOR) as u64).ok_or(())?;
        if len % SECTOR != 0 || end > self.sectors() {
            return Err(());
        }
        Ok(lba + self.base)
    }
}

impl<B: BlockDev, const BUF: usize> BlockDev for CryptDev<B, BUF> {
    fn sectors(&self) -> u64 {
        self.dev.sectors().saturating_sub(self.base)
    }
    fn read(&mut self, lba: u64, buf: &mut [u8]) -> Result<(), ()> {
        let below = self.span(lba, buf.len())?;
        if let Err(()) = self.dev.read(below, buf) {
            // Never hand ciphertext, or half of each, to the caller.
            buf.fill(0);
            return Err(());
        }
        for (i, sector) in buf.chunks_exact_mut(SECTOR).enumerate() {
            self.xts.sector(lba + i as u64, sector, true);
        }
        Ok(())
    }
    fn write(&mut self, lba: u64, buf: &[u8]) -> Result<(), ()> {
        let below = self.span(lba, buf.len())?;
        let mut done = 0u64;
        for chunk in buf.chunks(BUF) {
            #[cfg(target_os = "none")]
            let out = unsafe { core::slice::from_raw_parts_mut(SCRATCH, chunk.len()) };
            #[cfg(not(target_os = "none"))]
            let out = &mut self.buf[..chunk.len()];
            out.copy_from_slice(chunk);
            for (i, sector) in out.chunks_exact_mut(SECTOR).enumerate() {
                self.xts.sector(lba + done + i as u64, sector, false);
            }
            self.dev.write(below + done, out)?;
            done += (chunk.len() / SECTOR) as u64;
        }
        Ok(())
    }
    fn flush(&mut self) -> Result<(), ()> {
        self.dev.flush()
    }
    fn discard(&mut self, lba: u64, sectors: u64) -> Result<(), ()> {
        let end = lba.checked_add(sectors).ok_or(())?;
        if end > self.sectors() {
            return Err(());
        }
        self.dev.discard(lba + self.base, sectors)
    }
    fn mac(&self, kind: u8, parts: &[&[u8]]) -> Option<[u8; 32]> {
        self.auth.as_ref().map(|k| sha::hmac_with(k.expose(), &[kind], parts))
    }
    // The record is not secret (an HMAC protects it), so it is not enciphered.
    fn side_read(&mut self, k: u64, buf: &mut [u8]) -> Result<(), ()> {
        if self.auth.is_none() || k > 1 || buf.len() != SECTOR || ANCHOR_SECTOR + k >= self.base {
            return Err(());
        }
        self.dev.read(ANCHOR_SECTOR + k, buf)
    }
    fn side_write(&mut self, k: u64, buf: &[u8]) -> Result<(), ()> {
        if self.auth.is_none() || k > 1 || buf.len() != SECTOR || ANCHOR_SECTOR + k >= self.base {
            return Err(());
        }
        self.dev.write(ANCHOR_SECTOR + k, buf)
    }
}
