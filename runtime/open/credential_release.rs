//! Protected native release metadata stored in APPSTORE's authenticated table.
//! An installer records this only after independently resolving publisher and
//! release provenance. An app cannot write this table or choose its own old key.
use alloc::{string::{String, ToString}, vec::Vec};

const MAGIC: &[u8; 4] = b"VCR1";
const SLOT_COUNT: usize = 4;
const SLOT_BYTES: usize = 32;
const RECORD_SIZE: usize = 4 + 8 + 8 + 8 + 12 + 20 + 32 + 32 + 32 + 1 + 1 + SLOT_COUNT * (1 + SLOT_BYTES);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Provenance {
    pub publisher: u64,
    pub repository: u64,
    pub release: u64,
    pub version: [u32; 3],
    pub commit: [u8; 20],
    pub artifact: [u8; 32],
    pub slots: Vec<String>,
}

impl Provenance {
    /// Strict installer wire details. Numeric versions intentionally exclude
    /// ambiguous aliases and prerelease ordering.
    pub fn parse(publisher: &str, repository: &str, release: &str, version: &str, commit: &str,
                 artifact: [u8; 32], slots: &str) -> Option<Self> {
        let mut parts = version.split('.');
        let parse = |part: &str| {
            if part.len() > 1 && part.starts_with('0') || part.is_empty()
                || !part.bytes().all(|b| b.is_ascii_digit()) { return None; }
            part.parse::<u32>().ok()
        };
        let version = [parse(parts.next()?)?, parse(parts.next()?)?, parse(parts.next()?)?];
        if parts.next().is_some() || commit.len() != 40 { return None; }
        let mut sha = [0u8; 20];
        for (byte, pair) in sha.iter_mut().zip(commit.as_bytes().chunks_exact(2)) {
            *byte = u8::from_str_radix(core::str::from_utf8(pair).ok()?, 16).ok()?;
        }
        let result = Self {
            publisher: publisher.parse().ok()?, repository: repository.parse().ok()?, release: release.parse().ok()?, version,
            commit: sha, artifact, slots: slots.split(',').map(String::from).collect(),
        };
        result.valid().then_some(result)
    }

    pub fn valid(&self) -> bool {
        self.publisher != 0 && self.repository != 0 && self.release != 0 && self.commit != [0; 20]
            && self.artifact != [0; 32] && !self.slots.is_empty()
            && self.slots.len() <= SLOT_COUNT
            && self.slots.iter().enumerate().all(|(i, slot)| {
                !slot.is_empty() && slot.len() <= SLOT_BYTES
                    && slot.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
                    && !self.slots[..i].contains(slot)
            })
    }
}

/// The prior digest is available only while the exact approved update has
/// outstanding slots. The original sealed key is sufficient to recreate the
/// same deterministic replacement on retry, including after reboot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    pub provenance: Provenance,
    pub executable: [u8; 32],
    previous: [u8; 32],
    pending: u8,
}

impl Release {
    pub fn initial(provenance: Provenance, executable: [u8; 32]) -> Option<Self> {
        if !provenance.valid() || executable == [0; 32] { return None; }
        Some(Self { provenance, executable, previous: [0; 32], pending: 0 })
    }

    /// Call only after trusted Display approved the immutable staged release.
    /// An interrupted migration must finish before a later update can commit.
    pub fn successor(&self, provenance: Provenance, executable: [u8; 32]) -> Option<Self> {
        if self.pending != 0 || !provenance.valid() || executable == [0; 32]
            || provenance.publisher != self.provenance.publisher
            || provenance.repository != self.provenance.repository
            || provenance.release <= self.provenance.release
            || provenance.version <= self.provenance.version
            || provenance.slots != self.provenance.slots
            || provenance.artifact == self.provenance.artifact
        { return None; }
        let changed = executable != self.executable;
        let pending = if changed { (1 << provenance.slots.len()) - 1 } else { 0 };
        Some(Self {
            provenance, executable, pending,
            previous: if changed { self.executable } else { [0; 32] },
        })
    }

    pub fn previous(&self, executable: &[u8; 32], slot: &str) -> Option<[u8; 32]> {
        let index = self.provenance.slots.iter().position(|s| s == slot)?;
        if executable != &self.executable || self.pending & (1 << index) == 0 { return None; }
        Some(self.previous)
    }

    pub fn acknowledge(&mut self, executable: &[u8; 32], slot: &str) -> bool {
        if executable != &self.executable { return false; }
        let Some(index) = self.provenance.slots.iter().position(|s| s == slot) else { return false; };
        self.pending &= !(1 << index);
        if self.pending == 0 { self.previous = [0; 32]; }
        true
    }

    /// Fixed-size records can be appended after the legacy hash table. An
    /// earlier Runtime rejects an extended table rather than ignoring grants.
    pub fn encode(&self, out: &mut Vec<u8>) {
        let p = &self.provenance;
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&p.publisher.to_le_bytes());
        out.extend_from_slice(&p.repository.to_le_bytes());
        out.extend_from_slice(&p.release.to_le_bytes());
        for word in p.version { out.extend_from_slice(&word.to_le_bytes()); }
        out.extend_from_slice(&p.commit);
        out.extend_from_slice(&p.artifact);
        out.extend_from_slice(&self.executable);
        out.extend_from_slice(&self.previous);
        out.push(self.pending);
        out.push(p.slots.len() as u8);
        for i in 0..SLOT_COUNT {
            let slot = p.slots.get(i).map_or("", String::as_str);
            out.push(slot.len() as u8);
            out.extend_from_slice(slot.as_bytes());
            out.resize(out.len() + SLOT_BYTES - slot.len(), 0);
        }
    }

    pub fn decode(record: &[u8]) -> Option<Self> {
        if record.len() != RECORD_SIZE || &record[..4] != MAGIC { return None; }
        let publisher = u64::from_le_bytes(record[4..12].try_into().ok()?);
        let repository = u64::from_le_bytes(record[12..20].try_into().ok()?);
        let release = u64::from_le_bytes(record[20..28].try_into().ok()?);
        let version = [28, 32, 36].map(|i| u32::from_le_bytes(record[i..i + 4].try_into().unwrap()));
        let commit = record[40..60].try_into().ok()?;
        let artifact = record[60..92].try_into().ok()?;
        let executable = record[92..124].try_into().ok()?;
        let previous = record[124..156].try_into().ok()?;
        let pending = record[156];
        let count = record[157] as usize;
        if count == 0 || count > SLOT_COUNT || pending >= 1 << count
            || executable == [0; 32] || (pending == 0) != (previous == [0; 32])
            || executable == previous { return None; }
        let mut slots = Vec::new();
        for (i, bytes) in record[158..].chunks_exact(SLOT_BYTES + 1).enumerate() {
            let len = bytes[0] as usize;
            if len > SLOT_BYTES || bytes[1 + len..].iter().any(|b| *b != 0) { return None; }
            if i < count {
                slots.push(core::str::from_utf8(&bytes[1..1 + len]).ok()?.to_string());
            } else if len != 0 { return None; }
        }
        let provenance = Provenance { publisher, repository, release, version, commit, artifact, slots };
        provenance.valid().then_some(Self { provenance, executable, previous, pending })
    }

    pub const fn size() -> usize { RECORD_SIZE }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn release(release: u64) -> Provenance {
        Provenance { publisher: 1, repository: 1, release, version: [1, 0, release as u32], commit: [3; 20],
            artifact: [release as u8; 32], slots: alloc::vec!["account".into(), "messages".into()] }
    }
    #[test]
    fn approval_is_exact_and_each_slot_survives_reboot_until_acknowledgment() {
        let first = Release::initial(release(1), [8; 32]).unwrap();
        let mut next = first.successor(release(2), [9; 32]).unwrap();
        assert_eq!(next.previous(&[8; 32], "account"), None);
        assert_eq!(next.previous(&[9; 32], "undeclared"), None);
        assert_eq!(next.previous(&[9; 32], "account"), Some([8; 32]));
        assert!(next.acknowledge(&[9; 32], "account"));
        let mut persisted = Vec::new();
        next.encode(&mut persisted);
        assert_eq!(persisted.len(), Release::size());
        let mut reopened = Release::decode(&persisted).unwrap();
        assert_eq!(reopened.previous(&[9; 32], "account"), None);
        assert_eq!(reopened.previous(&[9; 32], "messages"), Some([8; 32]));
        assert!(reopened.successor(release(3), [10; 32]).is_none());
        assert!(reopened.acknowledge(&[9; 32], "messages"));
        assert!(reopened.successor(release(3), [10; 32]).is_some());
        assert!(reopened.successor(release(1), [8; 32]).is_none());
        let mut other = release(3); other.repository = 2;
        assert!(reopened.successor(other, [10; 32]).is_none());
        let mut transferred = release(3); transferred.publisher = 2;
        assert!(reopened.successor(transferred, [10; 32]).is_none());
        let mut added = release(3); added.slots.push("secret".into());
        assert!(reopened.successor(added, [10; 32]).is_none());
    }
}
