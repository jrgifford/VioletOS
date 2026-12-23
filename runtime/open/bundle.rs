//! Immutable, 4 KiB-aligned read-only app bundles (`VBDL1\0\0\0`).
//!
//! Large multi-file apps (e.g., a dynamically linked browser with helper
//! executables, shared libraries, fonts, and ICU data) are stored as a single
//! contiguous read-only image in the app store extent (`userdata`).
//!
//! Layout (all integers little-endian):
//! - Header (64 bytes at offset 0): magic, version, flags, entry_count,
//!   index_offset/len, manifest_offset/len, entry_path_offset/len, total_size.
//! - Metadata region (`64..metadata_end`): entrypoint path, manifest text, and
//!   file index table (each record: 16-byte header + UTF-8 relative path + pad
//!   to 4 bytes). Reading only `0..metadata_end` mounts the full directory
//!   tree at `/apps/<name>/...` without loading payloads into RAM.
//! - Payload region: every non-empty regular file starts at a 4096-byte
//!   aligned offset so Open Runtime can demand-page clean RO pages directly
//!   from Storage.
use alloc::string::String;
use alloc::vec::Vec;

pub const MAGIC: &[u8; 8] = b"VBDL1\0\0\0";
pub const VERSION: u32 = 1;
pub const PAGE_ALIGN: u32 = 4096;
/// Maximum bundle size (512 MiB; fits within the 1 GiB userdata app extent).
pub const MAX_BUNDLE: u32 = 512 << 20;
/// Maximum metadata prefix read into RAM at boot to mount a bundle (4 MiB).
pub const MAX_METADATA: u32 = 4 << 20;
pub const MAX_ENTRIES: u32 = 16_384;
pub const HEADER_SIZE: usize = 64;

/// Header flag: the metadata ends with a SHA-256 for every chunk of the
/// payload (tools/vbundle.py HDR_CHUNKED). The payload starts at the end of
/// the metadata rounded up to a chunk, every file starts on a chunk, and the
/// sealed directory holds the hash of the metadata alone: a chunk is checked
/// against its table entry when it is first read (`check_chunk`).
pub const HDR_CHUNKED: u32 = 1;
/// The only chunk size this runtime reads (64 KiB: one Storage window).
pub const CHUNK_SHIFT: u32 = 16;

pub const FLAG_REG: u16 = 0;
pub const FLAG_EXEC: u16 = 1;
pub const FLAG_SYMLINK: u16 = 2;

const S_IFREG: u32 = 0o100000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Header {
    pub version: u32,
    pub flags: u32,
    pub entry_count: u32,
    pub index_offset: u32,
    pub index_len: u32,
    pub manifest_offset: u32,
    pub manifest_len: u32,
    pub entry_path_offset: u32,
    pub entry_path_len: u32,
    pub total_size: u32,
    /// HDR_CHUNKED: the chunk table's place in the metadata (else 0, 0).
    pub chunk_table_offset: u32,
    pub chunk_table_len: u32,
}

impl Header {
    pub fn chunked(&self) -> bool {
        self.flags & HDR_CHUNKED != 0
    }
    /// Where the chunked payload starts (the metadata's end on a chunk).
    pub fn payload_start(&self) -> Option<u32> {
        let chunk = 1u32 << CHUNK_SHIFT;
        self.metadata_end()?.checked_add(chunk - 1).map(|e| e & !(chunk - 1))
    }
    /// End of the metadata prefix that must be read to mount the bundle.
    pub fn metadata_end(&self) -> Option<u32> {
        let mut end = HEADER_SIZE as u32;
        for (off, len) in [
            (self.index_offset, self.index_len),
            (self.manifest_offset, self.manifest_len),
            (self.entry_path_offset, self.entry_path_len),
            (self.chunk_table_offset, self.chunk_table_len),
        ] {
            if len > 0 {
                end = end.max(off.checked_add(len)?);
            }
        }
        Some(end)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileEntry {
    pub path: String,
    pub flags: u16,
    pub mode: u32,
    pub offset: u32,
    pub len: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BundleMeta {
    pub header: Header,
    pub entrypoint: String,
    pub manifest: String,
    pub files: Vec<FileEntry>,
}

fn u16_le(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes(b[at..at + 2].try_into().unwrap())
}

fn u32_le(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

pub fn is_bundle(data: &[u8]) -> bool {
    data.len() >= HEADER_SIZE && &data[..8] == MAGIC
}

/// Validate a relative path inside a bundle: no leading/trailing '/', no empty
/// segments, no '.' or '..', no NUL, at most 512 bytes.
pub fn valid_rel_path(path: &str) -> bool {
    if path.is_empty() || path.len() > 512 || path.starts_with('/') || path.ends_with('/') || path.contains('\0') {
        return false;
    }
    path.split('/').all(|seg| !seg.is_empty() && seg != "." && seg != "..")
}

/// Parse and validate the 64-byte bundle header.
pub fn parse_header(data: &[u8]) -> Result<Header, &'static str> {
    if data.len() < HEADER_SIZE || &data[..8] != MAGIC {
        return Err("not a VBDL1 bundle");
    }
    let version = u32_le(data, 8);
    if version != VERSION {
        return Err("unsupported bundle version");
    }
    let flags = u32_le(data, 12);
    let entry_count = u32_le(data, 16);
    if entry_count == 0 || entry_count > MAX_ENTRIES {
        return Err("bad bundle entry count");
    }
    let index_offset = u32_le(data, 20);
    let index_len = u32_le(data, 24);
    let manifest_offset = u32_le(data, 28);
    let manifest_len = u32_le(data, 32);
    let entry_path_offset = u32_le(data, 36);
    let entry_path_len = u32_le(data, 40);
    let total_size = u32_le(data, 44);
    if total_size < HEADER_SIZE as u32 || total_size > MAX_BUNDLE {
        return Err("bad bundle total size");
    }
    if index_offset < HEADER_SIZE as u32 || index_len == 0 {
        return Err("bad bundle index bounds");
    }
    if entry_path_offset < HEADER_SIZE as u32 || entry_path_len == 0 || entry_path_len > 512 {
        return Err("bad bundle entrypoint bounds");
    }
    if manifest_len > 0 && manifest_offset < HEADER_SIZE as u32 {
        return Err("bad bundle manifest bounds");
    }
    if flags & !HDR_CHUNKED != 0 {
        return Err("unknown bundle flags");
    }
    let (chunk_table_offset, chunk_table_len) = if flags & HDR_CHUNKED != 0 {
        if u32_le(data, 56) != CHUNK_SHIFT {
            return Err("unsupported bundle chunk size");
        }
        (u32_le(data, 48), u32_le(data, 52))
    } else {
        (0, 0)
    };
    let h = Header {
        version,
        flags,
        entry_count,
        index_offset,
        index_len,
        manifest_offset,
        manifest_len,
        entry_path_offset,
        entry_path_len,
        total_size,
        chunk_table_offset,
        chunk_table_len,
    };
    let meta_end = h.metadata_end().ok_or("bundle metadata overflow")?;
    if meta_end > MAX_METADATA || meta_end > total_size {
        return Err("bundle metadata exceeds limit");
    }
    if h.chunked() {
        // One 32-byte entry for every chunk from the payload's start to the end.
        let start = h.payload_start().ok_or("bundle metadata overflow")?;
        if chunk_table_offset < HEADER_SIZE as u32 || start > total_size || (total_size - start) % (1 << CHUNK_SHIFT) != 0
            || chunk_table_len != 32 * ((total_size - start) >> CHUNK_SHIFT)
        {
            return Err("bad bundle chunk table");
        }
    }
    Ok(h)
}

/// Parse the metadata prefix (`0..header.metadata_end()`) of a bundle.
pub fn parse_metadata(data: &[u8]) -> Result<BundleMeta, &'static str> {
    let header = parse_header(data)?;
    let meta_end = header.metadata_end().ok_or("bundle metadata overflow")? as usize;
    if data.len() < meta_end {
        return Err("bundle metadata truncated");
    }
    let ep_start = header.entry_path_offset as usize;
    let ep_end = ep_start + header.entry_path_len as usize;
    let entrypoint = core::str::from_utf8(&data[ep_start..ep_end]).map_err(|_| "bundle entrypoint not UTF-8")?;
    if !valid_rel_path(entrypoint) {
        return Err("bad bundle entrypoint path");
    }
    let manifest = if header.manifest_len > 0 {
        let m_start = header.manifest_offset as usize;
        let m_end = m_start + header.manifest_len as usize;
        let text = core::str::from_utf8(&data[m_start..m_end]).map_err(|_| "bundle manifest not UTF-8")?;
        String::from(text)
    } else {
        String::new()
    };

    let idx_start = header.index_offset as usize;
    let idx_end = idx_start + header.index_len as usize;
    let idx = &data[idx_start..idx_end];
    let mut pos = 0usize;
    let mut files = Vec::with_capacity(header.entry_count as usize);
    let mut has_entrypoint = false;
    for _ in 0..header.entry_count {
        if pos + 16 > idx.len() {
            return Err("bundle index truncated");
        }
        let path_len = u16_le(idx, pos) as usize;
        let flags = u16_le(idx, pos + 2);
        let mode = u32_le(idx, pos + 4);
        let offset = u32_le(idx, pos + 8);
        let len = u32_le(idx, pos + 12);
        pos += 16;
        if path_len == 0 || pos + path_len > idx.len() {
            return Err("bundle index path truncated");
        }
        let path = core::str::from_utf8(&idx[pos..pos + path_len]).map_err(|_| "bundle path not UTF-8")?;
        if !valid_rel_path(path) {
            return Err("bad bundle file path");
        }
        pos += (path_len + 3) & !3;
        if len > 0 {
            if offset < meta_end as u32 {
                return Err("bundle file overlaps metadata");
            }
            if flags != FLAG_SYMLINK && offset % PAGE_ALIGN != 0 {
                return Err("bundle file not 4 KiB aligned");
            }
            if header.chunked() && offset % (1 << CHUNK_SHIFT) != 0 {
                return Err("bundle file not on a chunk");
            }
            let end = offset.checked_add(len).ok_or("bundle file offset overflow")?;
            if end > header.total_size {
                return Err("bundle file out of bounds");
            }
        }
        if path == entrypoint {
            has_entrypoint = true;
        }
        let mode = S_IFREG | (mode & 0o777);
        files.push(FileEntry { path: String::from(path), flags, mode, offset, len });
    }
    if pos != idx.len() {
        return Err("trailing bytes in bundle index");
    }
    if !has_entrypoint {
        return Err("bundle entrypoint missing from index");
    }
    Ok(BundleMeta { header, entrypoint: String::from(entrypoint), manifest, files })
}

/// The chunk holding bundle byte `offset` of a chunked bundle (None: in the
/// metadata, or past the end).
pub fn chunk_of(h: &Header, offset: u32) -> Option<u32> {
    let start = h.payload_start()?;
    (offset >= start && offset < h.total_size).then(|| (offset - start) >> CHUNK_SHIFT)
}

/// Whether `data`, the whole of chunk `k`, matches its entry in the chunk
/// table (`meta`: the bundle's metadata prefix, already checked against the
/// sealed directory).
pub fn check_chunk(h: &Header, meta: &[u8], k: u32, data: &[u8]) -> bool {
    let at = h.chunk_table_offset as usize + 32 * k as usize;
    if !h.chunked() || data.len() != 1 << CHUNK_SHIFT || 32 * k as usize >= h.chunk_table_len as usize || meta.len() < at + 32 {
        return false;
    }
    chunk_digest(data) == meta[at..at + 32]
}

/// SHA-256 of a chunk. Every read of an installed bundle's files hashes
/// whole 64 KiB chunks (Ladybird's cold start: about 140 MiB), so where the
/// CPU has the ARMv8 SHA-256 instructions they do it (`sha2`), several
/// times faster than BearSSL's portable code; elsewhere BearSSL (`Sha256`).
pub fn chunk_digest(data: &[u8]) -> [u8; 32] {
    #[cfg(sha2_instructions)]
    {
        return sha2::digest(data);
    }
    #[allow(unreachable_code)]
    {
        let mut sha = Sha256::new();
        sha.update(data);
        sha.finish()
    }
}

/// SHA-256 by the ARMv8 Cryptographic Extension (SHA256H, SHA256H2,
/// SHA256SU0, SHA256SU1). Built only where every CPU that runs it has them
/// (`sha2_instructions`): the Moto G Play's SM6225 (Cortex-A73 and A53
/// cores with the Cryptographic Extension, as Android reports `sha2`), and
/// AArch64 hosts for the tests (Apple silicon has them).
#[cfg(any(sha2_instructions, all(target_arch = "aarch64", not(target_os = "none"))))]
pub mod sha2 {
    use core::arch::aarch64::*;

    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];

    /// Hashes `blocks` (a whole number of 64-byte blocks) into `state`.
    #[target_feature(enable = "sha2")]
    unsafe fn compress(state: &mut [u32; 8], blocks: &[u8]) {
        let mut abcd = vld1q_u32(state.as_ptr());
        let mut efgh = vld1q_u32(state.as_ptr().add(4));
        for block in blocks.chunks_exact(64) {
            let (abcd0, efgh0) = (abcd, efgh);
            let p = block.as_ptr();
            // The message words are big-endian.
            let mut m0 = vreinterpretq_u32_u8(vrev32q_u8(vld1q_u8(p)));
            let mut m1 = vreinterpretq_u32_u8(vrev32q_u8(vld1q_u8(p.add(16))));
            let mut m2 = vreinterpretq_u32_u8(vrev32q_u8(vld1q_u8(p.add(32))));
            let mut m3 = vreinterpretq_u32_u8(vrev32q_u8(vld1q_u8(p.add(48))));
            // Sixteen groups of four rounds, written out so the four message
            // registers stay registers (the runtime is built for size, and
            // the Cortex-A53 it runs on is in order): words 16..63 are
            // scheduled four at a time from the four groups before.
            macro_rules! rounds {
                ($k:expr, $w:expr) => {{
                    let wk = vaddq_u32($w, vld1q_u32(K.as_ptr().add($k)));
                    let prev = abcd;
                    abcd = vsha256hq_u32(abcd, efgh, wk);
                    efgh = vsha256h2q_u32(efgh, prev, wk);
                }};
            }
            macro_rules! schedule {
                ($a:ident, $b:ident, $c:ident, $d:ident) => {
                    $a = vsha256su1q_u32(vsha256su0q_u32($a, $b), $c, $d);
                };
            }
            rounds!(0, m0); schedule!(m0, m1, m2, m3);
            rounds!(4, m1); schedule!(m1, m2, m3, m0);
            rounds!(8, m2); schedule!(m2, m3, m0, m1);
            rounds!(12, m3); schedule!(m3, m0, m1, m2);
            rounds!(16, m0); schedule!(m0, m1, m2, m3);
            rounds!(20, m1); schedule!(m1, m2, m3, m0);
            rounds!(24, m2); schedule!(m2, m3, m0, m1);
            rounds!(28, m3); schedule!(m3, m0, m1, m2);
            rounds!(32, m0); schedule!(m0, m1, m2, m3);
            rounds!(36, m1); schedule!(m1, m2, m3, m0);
            rounds!(40, m2); schedule!(m2, m3, m0, m1);
            rounds!(44, m3); schedule!(m3, m0, m1, m2);
            rounds!(48, m0);
            rounds!(52, m1);
            rounds!(56, m2);
            rounds!(60, m3);
            abcd = vaddq_u32(abcd, abcd0);
            efgh = vaddq_u32(efgh, efgh0);
        }
        vst1q_u32(state.as_mut_ptr(), abcd);
        vst1q_u32(state.as_mut_ptr().add(4), efgh);
    }

    /// SHA-256 of `data`, any length.
    pub fn digest(data: &[u8]) -> [u8; 32] {
        let mut state = [
            0x6a09e667u32, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
        ];
        let whole = data.len() & !63;
        // The tail, the 0x80 marker and the length in bits: one or two blocks.
        let mut tail = [0u8; 128];
        let rest = &data[whole..];
        tail[..rest.len()].copy_from_slice(rest);
        tail[rest.len()] = 0x80;
        let end = if rest.len() < 56 { 64 } else { 128 };
        tail[end - 8..end].copy_from_slice(&((data.len() as u64) * 8).to_be_bytes());
        // SAFETY: built only for CPUs with the SHA-256 instructions.
        unsafe {
            compress(&mut state, &data[..whole]);
            compress(&mut state, &tail[..end]);
        }
        let mut out = [0u8; 32];
        for (o, w) in out.chunks_exact_mut(4).zip(state) {
            o.copy_from_slice(&w.to_be_bytes());
        }
        out
    }
}

/// The chunked bundles mounted now (HDR_CHUNKED): each one's name, first
/// sector, header and metadata (with its chunk table), which every read of
/// its files is checked against (`widen`, `check`). appstore.rs registers a
/// bundle when it mounts it, its metadata already matched to the sealed
/// directory, and forgets it when it is installed over or removed.
pub mod sealed {
    use super::{Header, CHUNK_SHIFT};
    use alloc::string::String;
    use alloc::vec::Vec;

    struct Mounted {
        name: String,
        first: u32,
        header: Header,
        meta: Vec<u8>,
    }
    // The serve loop is the only thread on the phone; each host test its own.
    #[cfg(target_os = "none")]
    static mut MOUNTED: Vec<Mounted> = Vec::new();
    #[cfg(target_os = "none")]
    fn mounted() -> &'static mut Vec<Mounted> {
        unsafe { &mut *core::ptr::addr_of_mut!(MOUNTED) }
    }
    #[cfg(not(target_os = "none"))]
    std::thread_local!(static MOUNTED: core::cell::UnsafeCell<Vec<Mounted>> = const { core::cell::UnsafeCell::new(Vec::new()) });
    #[cfg(not(target_os = "none"))]
    fn mounted() -> &'static mut Vec<Mounted> {
        MOUNTED.with(|m| unsafe { &mut *m.get() })
    }

    // First sectors of chunked bundles unmounted since (installed over,
    // removed): an app still running from one reads nothing more from that
    // extent, rather than reading it unchecked. A new mount there clears it.
    #[cfg(target_os = "none")]
    static mut GONE: Vec<u32> = Vec::new();
    #[cfg(target_os = "none")]
    fn gone_list() -> &'static mut Vec<u32> {
        unsafe { &mut *core::ptr::addr_of_mut!(GONE) }
    }
    #[cfg(not(target_os = "none"))]
    std::thread_local!(static GONE: core::cell::UnsafeCell<Vec<u32>> = const { core::cell::UnsafeCell::new(Vec::new()) });
    #[cfg(not(target_os = "none"))]
    fn gone_list() -> &'static mut Vec<u32> {
        GONE.with(|m| unsafe { &mut *m.get() })
    }
    /// The bundle at sector `first` was mounted as chunked and is no longer.
    pub fn gone(first: u32) -> bool {
        gone_list().contains(&first)
    }
    /// Whether reads of the bundle at sector `first` must pass `check`: it is
    /// mounted as chunked, or was (and then every check fails).
    pub fn checked(first: u32) -> bool {
        mounted().iter().any(|m| m.first == first) || gone(first)
    }

    /// Bundle `name` at sector `first` is mounted with metadata `meta` (its
    /// prefix up to metadata_end): checked reads from now on if it is chunked.
    pub fn register(name: &str, first: u32, meta: &[u8]) {
        forget(name);
        kept().retain(|k| k.0 != first);
        gone_list().retain(|&g| g != first);
        let Ok(header) = super::parse_header(meta) else { return };
        let Some(end) = header.metadata_end().map(|e| e as usize) else { return };
        if header.chunked() && meta.len() >= end {
            mounted().push(Mounted { name: String::from(name), first, header, meta: meta[..end].to_vec() });
        }
    }
    /// Bundle `name` is unmounted (installed over, removed).
    pub fn forget(name: &str) {
        if let Some(m) = mounted().iter().find(|m| m.name == name) {
            let first = m.first;
            kept().retain(|k| k.0 != first);
            let g = gone_list();
            if !g.contains(&first) {
                g.push(first);
            }
        }
        mounted().retain(|m| m.name != name);
    }

    /// Chunks already read and checked: (bundle's first sector, the chunk's
    /// bundle byte, its bytes), the latest last. A program reading a file a
    /// few KiB at a time reads each chunk once, not once a call.
    pub const KEPT: usize = 32;
    #[cfg(target_os = "none")]
    static mut KEPT_CHUNKS: Vec<(u32, u64, Vec<u8>)> = Vec::new();
    #[cfg(target_os = "none")]
    fn kept() -> &'static mut Vec<(u32, u64, Vec<u8>)> {
        unsafe { &mut *core::ptr::addr_of_mut!(KEPT_CHUNKS) }
    }
    #[cfg(not(target_os = "none"))]
    std::thread_local!(static KEPT_CHUNKS: core::cell::UnsafeCell<Vec<(u32, u64, Vec<u8>)>> = const { core::cell::UnsafeCell::new(Vec::new()) });
    #[cfg(not(target_os = "none"))]
    fn kept() -> &'static mut Vec<(u32, u64, Vec<u8>)> {
        KEPT_CHUNKS.with(|m| unsafe { &mut *m.get() })
    }
    /// The checked chunk at bundle byte `abs` of the bundle at sector
    /// `first`, if it is still kept (and now the latest).
    pub fn kept_chunk(first: u32, abs: u64) -> Option<&'static [u8]> {
        let k = kept();
        let i = k.iter().position(|c| c.0 == first && c.1 == abs)?;
        let c = k.remove(i);
        k.push(c);
        k.last().map(|c| c.2.as_slice())
    }
    /// Keep a chunk that just passed `check`, dropping the oldest past KEPT.
    pub fn keep(first: u32, abs: u64, bytes: Vec<u8>) {
        let k = kept();
        k.retain(|c| !(c.0 == first && c.1 == abs));
        if k.len() >= KEPT {
            k.remove(0);
        }
        k.push((first, abs, bytes));
    }
    /// The bytes [abs, abs + len) of the bundle at sector `first` as whole
    /// chunks to read: (start, end) in bundle bytes, both on a chunk. None:
    /// not a chunked bundle, so read as asked (no checks).
    pub fn widen(first: u32, abs: u64, len: u64) -> Option<(u64, u64)> {
        let m = mounted().iter().find(|m| m.first == first)?;
        let chunk = 1u64 << CHUNK_SHIFT;
        let start = u64::from(m.header.payload_start()?);
        let a = abs.max(start) & !(chunk - 1);
        let z = (abs + len.max(1)).min(u64::from(m.header.total_size)).div_ceil(chunk) * chunk;
        Some((a, z.max(a + chunk)))
    }
    /// Whether `bytes`, read from bundle byte `abs` (on a chunk) of the
    /// bundle at sector `first`, are whole chunks that match its table. A
    /// chunked bundle since unmounted (`gone`) has no table left: false. One
    /// never mounted as chunked has nothing to check against: true.
    pub fn check(first: u32, abs: u64, bytes: &[u8]) -> bool {
        let Some(m) = mounted().iter().find(|m| m.first == first) else { return !gone(first) };
        let chunk = 1usize << CHUNK_SHIFT;
        let Some(start) = m.header.payload_start() else { return false };
        if abs < u64::from(start) || (abs - u64::from(start)) % chunk as u64 != 0 || bytes.is_empty() || bytes.len() % chunk != 0 {
            return false;
        }
        let k0 = ((abs - u64::from(start)) >> CHUNK_SHIFT) as u32;
        #[cfg(target_os = "none")]
        let began = super::super::sys::now_ns();
        let ok = bytes.chunks(chunk).enumerate().all(|(i, c)| super::check_chunk(&m.header, &m.meta, k0 + i as u32, c));
        #[cfg(target_os = "none")]
        {
            use core::sync::atomic::Ordering::Relaxed;
            CHECKED_BYTES.fetch_add(bytes.len() as u64, Relaxed);
            CHECKED_NS.fetch_add(super::super::sys::now_ns().saturating_sub(began), Relaxed);
        }
        ok
    }

    /// What the chunk checks have hashed since start and how long they
    /// took, for the runtime's storage line (volume.rs `log_rate`).
    static CHECKED_BYTES: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
    static CHECKED_NS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
    pub fn hashed() -> (u64, u64) {
        use core::sync::atomic::Ordering::Relaxed;
        (CHECKED_BYTES.load(Relaxed), CHECKED_NS.load(Relaxed))
    }
}

/// Encode a deterministic 4 KiB-aligned VBDL1 bundle (used by host tests and tools).
#[cfg(any(test, not(target_os = "none")))]
pub fn encode(entrypoint: &str, manifest: &str, inputs: &[(&str, u32, &[u8])]) -> Result<Vec<u8>, &'static str> {
    encode_with(entrypoint, manifest, inputs, false)
}

/// `encode`, optionally chunked (HDR_CHUNKED) as tools/vbundle.py packs it.
#[cfg(any(test, not(target_os = "none")))]
pub fn encode_with(entrypoint: &str, manifest: &str, inputs: &[(&str, u32, &[u8])], chunked: bool) -> Result<Vec<u8>, &'static str> {
    if !valid_rel_path(entrypoint) || inputs.is_empty() || inputs.len() > MAX_ENTRIES as usize {
        return Err("invalid bundle inputs");
    }
    let mut sorted: Vec<(&str, u32, &[u8])> = inputs.to_vec();
    sorted.sort_by_key(|e| e.0);

    let entry_path_offset = HEADER_SIZE as u32;
    let entry_path_len = entrypoint.len() as u32;
    let manifest_offset = (entry_path_offset + entry_path_len + 3) & !3;
    let manifest_len = manifest.len() as u32;
    let index_offset = (manifest_offset + manifest_len + 3) & !3;

    let mut index_len = 0u32;
    for (path, _, _) in &sorted {
        if !valid_rel_path(path) {
            return Err("bad bundle file path");
        }
        index_len += 16 + ((path.len() as u32 + 3) & !3);
    }
    let align = if chunked { 1u32 << CHUNK_SHIFT } else { PAGE_ALIGN };
    let layout = |table_len: u32| -> Result<(u32, Vec<u32>, u32), &'static str> {
        let meta_end = index_offset + index_len + table_len;
        let start = (meta_end + align - 1) & !(align - 1);
        let mut cursor = start;
        let mut offsets = Vec::with_capacity(sorted.len());
        for (_, _, data) in &sorted {
            if data.is_empty() {
                offsets.push(0u32);
            } else {
                offsets.push(cursor);
                let end = cursor.checked_add(data.len() as u32).ok_or("bundle too large")?;
                cursor = (end + align - 1) & !(align - 1);
            }
        }
        Ok((start, offsets, cursor))
    };
    let mut table_len = 0u32;
    if chunked {
        loop {
            let (start, _, total) = layout(table_len)?;
            let need = 32 * ((total - start) >> CHUNK_SHIFT);
            if need == table_len {
                break;
            }
            table_len = need;
        }
    }
    let (payload_start, offsets, cursor) = layout(table_len)?;
    let table_offset = index_offset + index_len;
    let total_size = cursor;
    let mut out = alloc::vec![0u8; total_size as usize];
    out[0..8].copy_from_slice(MAGIC);
    out[8..12].copy_from_slice(&VERSION.to_le_bytes());
    out[12..16].copy_from_slice(&0u32.to_le_bytes());
    out[16..20].copy_from_slice(&(sorted.len() as u32).to_le_bytes());
    out[20..24].copy_from_slice(&index_offset.to_le_bytes());
    out[24..28].copy_from_slice(&index_len.to_le_bytes());
    out[28..32].copy_from_slice(&manifest_offset.to_le_bytes());
    out[32..36].copy_from_slice(&manifest_len.to_le_bytes());
    out[36..40].copy_from_slice(&entry_path_offset.to_le_bytes());
    out[40..44].copy_from_slice(&entry_path_len.to_le_bytes());
    out[44..48].copy_from_slice(&total_size.to_le_bytes());
    if chunked {
        out[12..16].copy_from_slice(&HDR_CHUNKED.to_le_bytes());
        out[48..52].copy_from_slice(&table_offset.to_le_bytes());
        out[52..56].copy_from_slice(&table_len.to_le_bytes());
        out[56..60].copy_from_slice(&CHUNK_SHIFT.to_le_bytes());
    }

    out[entry_path_offset as usize..entry_path_offset as usize + entrypoint.len()].copy_from_slice(entrypoint.as_bytes());
    if !manifest.is_empty() {
        out[manifest_offset as usize..manifest_offset as usize + manifest.len()].copy_from_slice(manifest.as_bytes());
    }

    let mut pos = index_offset as usize;
    for ((path, mode, data), &off) in sorted.iter().zip(offsets.iter()) {
        let flags = if mode & 0o111 != 0 { FLAG_EXEC } else { FLAG_REG };
        out[pos..pos + 2].copy_from_slice(&(path.len() as u16).to_le_bytes());
        out[pos + 2..pos + 4].copy_from_slice(&flags.to_le_bytes());
        out[pos + 4..pos + 8].copy_from_slice(&mode.to_le_bytes());
        out[pos + 8..pos + 12].copy_from_slice(&off.to_le_bytes());
        out[pos + 12..pos + 16].copy_from_slice(&(data.len() as u32).to_le_bytes());
        pos += 16;
        out[pos..pos + path.len()].copy_from_slice(path.as_bytes());
        pos += (path.len() + 3) & !3;
        if !data.is_empty() {
            out[off as usize..off as usize + data.len()].copy_from_slice(data);
        }
    }
    if chunked {
        for k in 0..(table_len / 32) as usize {
            let at = payload_start as usize + (k << CHUNK_SHIFT);
            let mut sha = Sha256::new();
            sha.update(&out[at..at + (1 << CHUNK_SHIFT)]);
            let t = table_offset as usize + 32 * k;
            out[t..t + 32].copy_from_slice(&sha.finish());
        }
    }
    Ok(out)
}

/// Streaming SHA-256 hasher so large bundles on Storage can be verified in
/// 64 KiB chunks without loading the entire bundle into RAM.
/// On target (`target_os = "none"`), delegates to BearSSL's `br_sha256_*`
/// already linked into the Open Runtime; on host tests, uses pure Rust.
#[cfg(target_os = "none")]
#[derive(Clone)]
pub struct Sha256 {
    ctx: [u64; 16], // >= sizeof(br_sha256_context) (108 bytes on AArch64)
}

#[cfg(target_os = "none")]
extern "C" {
    fn sentinel_sha256_init(ctx: *mut u64);
    fn sentinel_sha256_update(ctx: *mut u64, data: *const u8, len: usize);
    fn sentinel_sha256_out(ctx: *const u64, out: *mut u8);
}

#[cfg(target_os = "none")]
impl Sha256 {
    pub fn new() -> Self {
        let mut s = Self { ctx: [0; 16] };
        unsafe { sentinel_sha256_init(s.ctx.as_mut_ptr()) };
        s
    }
    pub fn update(&mut self, data: &[u8]) {
        unsafe { sentinel_sha256_update(self.ctx.as_mut_ptr(), data.as_ptr(), data.len()) };
    }
    pub fn finish(self) -> [u8; 32] {
        let mut out = [0u8; 32];
        unsafe { sentinel_sha256_out(self.ctx.as_ptr(), out.as_mut_ptr()) };
        out
    }
}

#[cfg(not(target_os = "none"))]
#[derive(Clone)]
pub struct Sha256 {
    h: [u32; 8],
    buf: [u8; 64],
    len: usize,
    total: u64,
}

#[cfg(not(target_os = "none"))]
const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

#[cfg(not(target_os = "none"))]
impl Sha256 {
    pub fn new() -> Self {
        Self {
            h: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
                0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
            ],
            buf: [0; 64],
            len: 0,
            total: 0,
        }
    }

    fn compress(h: &mut [u32; 8], block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes(block[i * 4..i * 4 + 4].try_into().unwrap());
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = *h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (slot, delta) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *slot = slot.wrapping_add(delta);
        }
    }

    pub fn update(&mut self, mut data: &[u8]) {
        self.total += data.len() as u64;
        if self.len > 0 {
            let take = (64 - self.len).min(data.len());
            self.buf[self.len..self.len + take].copy_from_slice(&data[..take]);
            self.len += take;
            data = &data[take..];
            if self.len == 64 {
                let block = self.buf;
                Self::compress(&mut self.h, &block);
                self.len = 0;
            }
        }
        while data.len() >= 64 {
            let block: [u8; 64] = data[..64].try_into().unwrap();
            Self::compress(&mut self.h, &block);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.len = data.len();
        }
    }

    pub fn finish(mut self) -> [u8; 32] {
        let bits = self.total * 8;
        self.update(&[0x80]);
        if self.len > 56 {
            let pad = 64 - self.len;
            self.update(&[0u8; 64][..pad]);
        }
        let pad = 56 - self.len;
        self.update(&[0u8; 56][..pad]);
        self.update(&bits.to_be_bytes());
        let mut out = [0u8; 32];
        for (i, w) in self.h.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&w.to_be_bytes());
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The SHA-256 instructions give the portable code's digest at every
    /// length around the block and padding edges, and for a whole chunk.
    #[cfg(all(target_arch = "aarch64", not(target_os = "none")))]
    #[test]
    fn sha2_instructions_match_the_portable_hash() {
        let data: Vec<u8> = (0..(1u32 << CHUNK_SHIFT) + 200).map(|i| (i.wrapping_mul(2654435761) >> 13) as u8).collect();
        let mut lengths: Vec<usize> = (0..=200).collect();
        lengths.extend([1 << CHUNK_SHIFT, (1 << CHUNK_SHIFT) + 55, (1 << CHUNK_SHIFT) + 56, (1 << CHUNK_SHIFT) + 200]);
        for n in lengths {
            let mut sha = Sha256::new();
            sha.update(&data[..n]);
            assert_eq!(sha2::digest(&data[..n]), sha.finish(), "length {n}");
        }
        // FIPS 180-2's "abc".
        assert_eq!(sha2::digest(b"abc")[..4], [0xba, 0x78, 0x16, 0xbf]);
    }

    #[test]
    fn round_trip_4k_aligned() {
        let raw = encode(
            "bin/browser",
            "net\naudio\n",
            &[
                ("bin/browser", 0o755, b"\x7fELFbrowser"),
                ("lib/libweb.so", 0o644, b"\x7fELFweb"),
                ("res/empty.txt", 0o644, b""),
            ],
        )
        .unwrap();
        assert!(is_bundle(&raw));
        let meta = parse_metadata(&raw).unwrap();
        assert_eq!(meta.entrypoint, "bin/browser");
        assert_eq!(meta.manifest, "net\naudio\n");
        assert_eq!(meta.files.len(), 3);
        for f in &meta.files {
            if f.len > 0 {
                assert_eq!(f.offset % PAGE_ALIGN, 0);
            }
        }
        let b = meta.files.iter().find(|f| f.path == "bin/browser").unwrap();
        assert_eq!(&raw[b.offset as usize..b.offset as usize + b.len as usize], b"\x7fELFbrowser");
    }

    #[test]
    fn rejects_traversal_and_unaligned() {
        assert!(!valid_rel_path("../etc/passwd"));
        assert!(!valid_rel_path("/bin/a"));
        assert!(!valid_rel_path("a//b"));
        let mut raw = encode("bin/a", "", &[("bin/a", 0o755, b"hi")]).unwrap();
        let meta = parse_header(&raw).unwrap();
        // Corrupt file offset to be unaligned (+1).
        let idx = meta.index_offset as usize;
        let off = u32_le(&raw, idx + 8) + 1;
        raw[idx + 8..idx + 12].copy_from_slice(&off.to_le_bytes());
        assert!(parse_metadata(&raw).is_err());
    }

    #[test]
    fn streaming_sha256_matches_nist() {
        let mut h = Sha256::new();
        h.update(b"ab");
        h.update(b"c");
        assert_eq!(
            h.finish(),
            [
                0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea,
                0x41, 0x41, 0x40, 0xde, 0x5d, 0xae, 0x22, 0x23,
                0xb0, 0x03, 0x61, 0xa3, 0x96, 0x17, 0x7a, 0x9c,
                0xb4, 0x10, 0xff, 0x61, 0xf2, 0x00, 0x15, 0xad,
            ]
        );
    }
}
