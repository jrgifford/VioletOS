//! Integrity of the metadata, on a device that authenticates (`BlockDev::mac`,
//! the encrypted volume of crypt/; nothing here runs on any other).
//!
//! The tag. Every metadata block `b` with contents `c` has a term
//! `mac(MAC_TERM, b | c)` under the volume's integrity key, and the tag is the
//! XOR of the terms of every metadata block there is: the two superblocks,
//! the state block, the bitmap, the inode table up to its high-water mark
//! (the blocks that ever held an inode; the record keeps the mark, and a
//! block above it is as `format` left it, all free inodes), and the
//! directory and pointer blocks the inodes in use point at. A transaction changes it by
//! what it changes: when a block joins it (`dirty`) the term of its committed
//! contents goes out, at commit the terms of the new contents come in, and a
//! freed directory or pointer block takes its term out (`forget`). So a
//! commit costs a MAC per block it writes, not a pass over the volume.
//! Without the key nobody can say what the XOR of any set of terms is, so
//! metadata that differs from what the last commit left in any block, or
//! that puts any block back from an older state, has another tag (but for a
//! chance of 2^-256).
//!
//! The integrity record (`Anchor`), two copies in sectors beside the volume
//! (`side_read`, crypt's ANCHOR_SECTOR): a counter that every write raises,
//! the journal sequence number of the last committed transaction and the tag
//! after it, and the app store's directory generation (Storage's mount.rs
//! keeps it here, so the app store and /data cannot be put back apart).
//! Every write goes to both copies, copy 0 first, each flushed, so at rest
//! the two are the same record and no older one is left on the disk to fall
//! back to. The copy with the higher counter that verifies is the record;
//! one that does not verify (a write cut short) leaves the other, which is
//! the newest record or, if the cut was in copy 0, the one before the
//! commit that was cut. A transaction is committed when the
//! record naming its sequence number is durable: the journal record is
//! written and flushed first, then the integrity record (the commit point),
//! then the blocks are copied home. `mount`, with the record `A` and the
//! journal record `R`:
//!   - R names A's transaction: replayed as usual, and the tag of the
//!     metadata after it must be A's.
//!   - R is not a whole record (torn, or zeroed): it never committed; the
//!     metadata as it is must have A's tag.
//!   - R is older than A: something was put back. Refused before anything
//!     is written.
//!   - R is the next one and the metadata as it is has A's tag: the commit
//!     was cut before its record was durable; R is zeroed (rolled back).
//!   - R is newer than that: a build without integrity (another branch's
//!     image on the same phone, or an earlier one) mounted this volume and
//!     committed since. Its state is taken and the record made again
//!     (`SealEvent::Reanchored`, logged). Only something that ran with the
//!     volume key writes such a record: putting back old sectors cannot make
//!     one newer than the last that was written. When one copy did not
//!     verify, the other may be the record before a commit that was cut in
//!     copy 0, whose journal record is the next one: then R must be at
//!     least two newer, so the one cut commit cannot be used to have other
//!     metadata taken.
//!   - Anything else: `Error::Integrity`. What may have been written
//!     before the tag was compared is only what any mount writes: the
//!     replay of the journal record (the bytes its transaction committed)
//!     or the zeroing of one that never committed.
//! No record at all (both copies blank, or one blank and one torn: the cut
//! of the very first write) is a volume that never had one: its metadata is
//! taken as it is and a record made (`SealEvent::First`), unless its state
//! block carries the mark (`S_SEALED`) that the first transaction after a
//! record puts there: the record of such a volume was erased, and it is
//! refused. The mark is metadata (in the tag), and an earlier build keeps it
//! (it changes the state block's fields in place); `format` makes a state
//! block without it.
//!
//! What this does not stop, without a counter the disk cannot roll back
//! (docs/hardware-root-of-trust.md): someone who puts back an older copy of
//! the whole volume together with its record; someone with an older copy of
//! the record (a saved image of the disk) who also writes the newest
//! journal record back over metadata of their choosing (the "newer" case
//! above); someone who erases the record and puts back a state block from
//! before this build first ran (also from a saved image). File data is not
//! covered: a data block can be put back from an older state of the same
//! block (XTS only stops it being moved).
use super::*;
use crate::blockdev::{MAC_ANCHOR, MAC_TERM};

const MAGIC: &[u8; 8] = b"VANCHOR1";
/// Bytes of the record the MAC covers; the MAC follows.
const BODY_END: usize = 480;
const APPS_ON: u32 = 1;
const SECTOR_BYTES: usize = 512;

/// The integrity record.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Anchor {
    pub count: u64,
    pub seq: u64,
    pub tag: [u8; 32],
    pub apps_gen: u32,
    /// The app store's generation is kept (it has been sealed once).
    pub apps_on: bool,
    /// Inode table blocks in the tag, from the first.
    pub hw: u32,
}

/// What `mount` found, for the log.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum SealEvent {
    /// No integrity on this device.
    #[default]
    Off,
    /// The record verified and the metadata has its tag.
    Checked,
    /// There was no record: one was made for the metadata as it was.
    First,
    /// A build without integrity committed since the record: made again.
    Reanchored,
}

pub struct Seal {
    pub on: bool,
    /// The inode table's high-water mark the running transaction reached.
    hw: u32,
    /// The tag of the last committed state, and what the running
    /// transaction toggles in it.
    tag: [u8; 32],
    delta: [u8; 32],
    pub anchor: Anchor,
    pub event: SealEvent,
}

impl Seal {
    pub const fn new() -> Self {
        Seal { on: false, hw: 0, tag: [0; 32], delta: [0; 32], anchor: Anchor { count: 0, seq: 0, tag: [0; 32], apps_gen: 0, apps_on: false, hw: 0 }, event: SealEvent::Off }
    }
    pub(super) fn reset(&mut self) {
        self.on = false;
        self.hw = 0;
        self.delta = [0; 32];
        self.event = SealEvent::Off;
    }
    pub(super) fn toggle(&mut self, t: &[u8; 32]) {
        xor(&mut self.delta, t);
    }
}

fn xor(a: &mut [u8; 32], b: &[u8; 32]) {
    for (x, y) in a.iter_mut().zip(b) {
        *x ^= y;
    }
}

// The record's sector is built in, and read into, the filesystem's scratch
// block (`tmp`), not on the stack: Storage's stack is small.
impl Anchor {
    /// Write the record, MAC included, into `s` (a sector).
    pub fn encode<D: BlockDev>(&self, dev: &D, s: &mut [u8]) -> Option<()> {
        s[..SECTOR_BYTES].fill(0);
        s[..8].copy_from_slice(MAGIC);
        put64(s, 8, self.count);
        put64(s, 16, self.seq);
        s[24..56].copy_from_slice(&self.tag);
        put32(s, 56, self.apps_gen);
        put32(s, 60, if self.apps_on { APPS_ON } else { 0 });
        put32(s, 64, self.hw);
        let mac = dev.mac(MAC_ANCHOR, &[&s[..BODY_END]])?;
        s[BODY_END..BODY_END + 32].copy_from_slice(&mac);
        Some(())
    }
    /// The record in `s` (a sector), if its MAC verifies under `dev`'s key
    /// and it is exactly what `encode` writes.
    pub fn decode<D: BlockDev>(s: &[u8], dev: &D) -> Option<Anchor> {
        if &s[..8] != MAGIC {
            return None;
        }
        let mac = dev.mac(MAC_ANCHOR, &[&s[..BODY_END]])?;
        // No early exit on the first byte that differs.
        if mac.iter().zip(&s[BODY_END..BODY_END + 32]).fold(0u8, |a, (x, y)| a | (x ^ y)) != 0 {
            return None;
        }
        let flags = le32(s, 60);
        let a = Anchor { count: le64(s, 8), seq: le64(s, 16), tag: s[24..56].try_into().unwrap(), apps_gen: le32(s, 56), apps_on: flags & APPS_ON != 0, hw: le32(s, 64) };
        (flags & !APPS_ON == 0 && s[68..BODY_END].iter().all(|b| *b == 0) && s[BODY_END + 32..SECTOR_BYTES].iter().all(|b| *b == 0)).then_some(a)
    }
}

/// A sector that holds one byte value throughout: never written.
fn blank(s: &[u8]) -> bool {
    s[..SECTOR_BYTES].iter().all(|b| *b == s[0])
}

impl<D: BlockDev> Fs<D> {
    /// Is the block, as last committed, in the tag? Everything `load`
    /// reads is, but an inode table block above the high-water mark; one
    /// that joins the running transaction from there raises the mark.
    pub(super) fn seal_member(&mut self, blk: u32) -> bool {
        let g = self.g;
        if blk < g.itable_start || blk >= g.itable_start + g.itable_blocks {
            return true;
        }
        let k = blk - g.itable_start;
        if k < self.seal.anchor.hw {
            return true;
        }
        self.seal.hw = self.seal.hw.max(k + 1);
        false
    }

    /// The term of block `blk` with contents `data` (MAC_TERM).
    pub(super) fn term(&self, blk: u32, data: &[u8; BLOCK]) -> [u8; 32] {
        self.dev.mac(MAC_TERM, &[&(blk as u64).to_le_bytes(), data]).unwrap_or([0; 32])
    }

    fn block_term(&mut self, blk: u32, src: u32) -> Result<[u8; 32], Error> {
        match (0..NC).find(|&i| self.cache[i].blk == blk) {
            Some(i) => Ok(self.term(blk, &self.cache[i].data)),
            None => {
                Self::dread(&mut self.dev, src, &mut self.tmp)?;
                Ok(self.term(blk, &self.tmp))
            }
        }
    }

    /// The tag after the running transaction: its blocks' new terms added
    /// to what `dirty` and `forget` toggled. The blocks are in the cache or
    /// in their journal slots (all written back by now).
    pub(super) fn seal_terms(&mut self) -> Result<[u8; 32], Error> {
        let mut tag = self.seal.tag;
        xor(&mut tag, &self.seal.delta);
        for e in 0..self.n {
            let target = le32(&self.rec, 16 + 8 * e);
            if target != 0 {
                let t = self.block_term(target, self.g.journal + 1 + e as u32)?;
                xor(&mut tag, &t);
            }
        }
        for k in self.seal.anchor.hw..self.seal.hw.min(self.g.itable_blocks) {
            let blk = self.g.itable_start + k;
            if self.slot_of(blk).is_none() {
                let t = self.block_term(blk, blk)?;
                xor(&mut tag, &t);
            }
        }
        Ok(tag)
    }

    /// Write the record to copy 0 and flush (the commit point), then to
    /// copy 1 and flush: no older record stays on the disk.
    fn anchor_write(&mut self, a: Anchor) -> Result<(), Error> {
        if a.encode(&self.dev, &mut self.tmp[..SECTOR_BYTES]).is_none() {
            return Err(Error::Io);
        }
        for to in 0..2 {
            self.dev.side_write(to, &self.tmp[..SECTOR_BYTES]).map_err(|_| Error::Io)?;
            self.dflush()?;
            // Durable in copy 0: the record from here on, whatever happens to copy 1.
            self.seal.anchor = a;
        }
        Ok(())
    }

    /// The commit point: the record names transaction `seq` and its tag.
    pub(super) fn seal_commit(&mut self, seq: u64, tag: &[u8; 32]) -> Result<(), Error> {
        let hw = self.seal.anchor.hw.max(self.seal.hw);
        let a = Anchor { count: self.seal.anchor.count + 1, seq, tag: *tag, hw, ..self.seal.anchor };
        self.anchor_write(a)?;
        self.seal.tag = *tag;
        self.seal.delta = [0; 32];
        Ok(())
    }

    /// Keep the app store's directory generation in the record (Storage's
    /// mount.rs), with /data's last commit as it is: the running
    /// transaction, if any, is not part of it.
    pub fn seal_apps(&mut self, generation: u32) -> Result<(), Error> {
        if !self.seal.on || !self.mounted || self.failed {
            return Err(Error::Failed);
        }
        let a = Anchor { count: self.seal.anchor.count + 1, apps_gen: generation, apps_on: true, ..self.seal.anchor };
        let r = self.anchor_write(a);
        self.guard(r)
    }
    /// The record, while the volume is mounted with integrity.
    pub fn anchor(&self) -> Option<Anchor> {
        (self.seal.on && self.mounted && !self.failed).then_some(self.seal.anchor)
    }
    /// The device's MAC (Storage's app store tags).
    pub fn mac(&self, kind: u8, parts: &[&[u8]]) -> Option<[u8; 32]> {
        self.dev.mac(kind, parts)
    }

    /// The tag of the metadata as it is on the medium (no transaction is
    /// running). Reads every metadata block once; the cache is emptied
    /// after, since a replay that follows writes blocks home.
    /// `hw`: inode table blocks to cover (the record's mark).
    fn audit(&mut self, hw: u32) -> Result<[u8; 32], Error> {
        self.audit_seen(hw, &mut |_| {})
    }
    /// `audit`, naming each directory and pointer block it covers to `seen`
    /// (the host tests' map of the metadata). No transaction may be running.
    #[allow(dead_code)]
    pub fn audit_seen(&mut self, hw: u32, seen: &mut dyn FnMut(u32)) -> Result<[u8; 32], Error> {
        let r = self.audit_inner(hw, seen);
        for b in &mut self.cache {
            b.blk = 0;
            b.dirty = false;
        }
        r
    }
    fn audit_inner(&mut self, hw: u32, seen: &mut dyn FnMut(u32)) -> Result<[u8; 32], Error> {
        let g = self.g;
        let mut tag = [0u8; 32];
        for blk in 0..2 {
            Self::dread(&mut self.dev, blk, &mut self.tmp)?;
            xor(&mut tag, &self.term(blk, &self.tmp));
        }
        let hw = hw.min(g.itable_blocks);
        for blk in g.state..g.itable_start + hw {
            let i = self.load(blk, false)?;
            let t = self.term(blk, &self.cache[i].data);
            xor(&mut tag, &t);
        }
        for ino in 1..=(hw * IPB).min(g.inodes) {
            let n = self.iget(ino)?;
            if n.mode == 0 {
                continue;
            }
            let dir = n.is_dir();
            for k in 0..12 {
                if dir && n.ptr[k] != 0 {
                    self.audit_block(&mut tag, n.ptr[k], seen)?;
                }
            }
            for k in 12..15 {
                if n.ptr[k] != 0 {
                    self.audit_tree(&mut tag, n.ptr[k], k - 11, dir, seen)?;
                }
            }
        }
        Ok(tag)
    }
    fn audit_block(&mut self, tag: &mut [u8; 32], blk: u32, seen: &mut dyn FnMut(u32)) -> Result<(), Error> {
        if !self.okp(blk) {
            bad!(self);
        }
        seen(blk);
        let i = self.load(blk, false)?;
        let t = self.term(blk, &self.cache[i].data);
        xor(tag, &t);
        Ok(())
    }
    /// A pointer block and what hangs from it that is metadata: its pointer
    /// blocks, and a directory's blocks.
    fn audit_tree(&mut self, tag: &mut [u8; 32], blk: u32, level: usize, dir: bool, seen: &mut dyn FnMut(u32)) -> Result<(), Error> {
        self.audit_block(tag, blk, seen)?;
        for k in 0..P as usize {
            let child = self.rd(blk, k * 4)?;
            if child == 0 {
                continue;
            }
            if level > 1 {
                self.audit_tree(tag, child, level - 1, dir, seen)?;
            } else if dir {
                self.audit_block(tag, child, seen)?;
            }
        }
        Ok(())
    }

    /// Inode table blocks up to the last that holds an inode in use (at
    /// least one: the root's). Reads the whole table: only when a record is
    /// made from what is there.
    fn high_water(&mut self) -> Result<u32, Error> {
        let g = self.g;
        let mut hw = 1;
        for k in 0..g.itable_blocks {
            let i = self.load(g.itable_start + k, false)?;
            if (0..IPB as usize).any(|n| le16(&self.cache[i].data, n * ISIZE) != 0) {
                hw = k + 1;
            }
        }
        Ok(hw)
    }

    /// The journal record's sequence number, if it is a whole committed
    /// record (every slot the block it names, as `replay` requires).
    fn record_seq(&mut self) -> Result<Option<u64>, Error> {
        let g = self.g;
        Self::dread(&mut self.dev, g.journal, &mut self.rec)?;
        let n = le32(&self.rec, 4) as usize;
        if &self.rec[..4] != b"VJ01" || !sealed(&self.rec) || n > g.slots as usize {
            return Ok(None);
        }
        for e in 0..n {
            let target = le32(&self.rec, 16 + 8 * e);
            if target == 0 {
                continue;
            }
            Self::dread(&mut self.dev, g.journal + 1 + e as u32, &mut self.tmp)?;
            if target < g.state || target >= g.blocks || !sealed(&self.tmp) || le32(&self.tmp, BODY) != le32(&self.rec, 20 + 8 * e) {
                return Ok(None);
            }
        }
        Ok(Some(le64(&self.rec, 8)))
    }

    /// `mount`'s part, in place of a plain `replay` (the rules are at the top).
    pub(super) fn seal_mount(&mut self) -> Result<(), Error> {
        self.seal.on = true;
        let mut found: [Option<Anchor>; 2] = [None, None];
        let mut blank_copy = false;
        for k in 0..2 {
            let s = &mut self.tmp[..SECTOR_BYTES];
            self.dev.side_read(k as u64, s).map_err(|_| Error::Io)?;
            found[k] = Anchor::decode(s, &self.dev);
            blank_copy |= blank(s);
        }
        // `alone`: the other copy is not a record (a write cut short, or
        // one that was never made).
        let (best, alone) = match (found[0], found[1]) {
            // Both written by one write: the same. (Records written over the
            // older copy only, by the first build with integrity, differ by one.)
            (Some(a), Some(b)) if a.count == b.count && a != b => return Err(Error::Integrity),
            (Some(a), Some(b)) => (Some(if b.count > a.count { 1 } else { 0 }), false),
            (Some(_), None) => (Some(0), true),
            (None, Some(_)) => (Some(1), true),
            // Never written, or the very first write cut short.
            (None, None) if blank_copy => (None, false),
            (None, None) => return Err(Error::Integrity),
        };
        let rec = self.record_seq()?;
        let Some(k) = best else {
            self.replay()?;
            // A volume that had a record has the mark: its record was erased.
            let i = self.load(self.g.state, false)?;
            if le32(&self.cache[i].data, S_SEALED) == SEALED_MARK {
                return Err(Error::Integrity);
            }
            // The mark: past the last inode table block that holds an inode
            // in use now (a block above it holds free inodes only).
            let hw = self.high_water()?;
            let tag = self.audit(hw)?;
            self.seal.tag = tag;
            let first = Anchor { count: 1, seq: self.seq, tag, apps_gen: 0, apps_on: false, hw };
            self.anchor_write(first)?;
            self.seal.event = SealEvent::First;
            return Ok(());
        };
        let a = found[k].unwrap();
        self.seal.anchor = a;
        self.seal.event = SealEvent::Checked;
        match rec {
            Some(seq) if seq < a.seq => return Err(Error::Integrity),
            Some(seq) if seq > a.seq => {
                let now = self.audit(a.hw)?;
                if seq == a.seq + 1 && now == a.tag {
                    // The commit that was cut before its record: rolled back.
                    self.wipe_record()?;
                    self.seal.tag = now;
                } else if alone && seq == a.seq + 1 {
                    // The record may be the one before a commit cut in copy
                    // 0, and this its journal record over other metadata.
                    return Err(Error::Integrity);
                } else {
                    // Committed by a build without integrity since.
                    self.replay()?;
                    let hw = self.high_water()?.max(a.hw);
                    let tag = self.audit(hw)?;
                    self.seal.tag = tag;
                    let again = Anchor { count: a.count + 1, seq, tag, hw, ..a };
                    self.anchor_write(again)?;
                    self.seal.event = SealEvent::Reanchored;
                }
            }
            // The record's own transaction, or no whole journal record.
            _ => {
                self.replay()?;
                let tag = self.audit(a.hw)?;
                if tag != a.tag {
                    return Err(Error::Integrity);
                }
                self.seal.tag = tag;
            }
        }
        self.seq = self.seq.max(self.seal.anchor.seq);
        Ok(())
    }
}
