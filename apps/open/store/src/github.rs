//! Direct GitHub catalog discovery, ELF release download, verification, and
//! on-device installation via `/dev/violet/sys` (`install-app`).
//!
//! Uses only `std` + `violet::http` (rustls + webpki-roots) so `store` adds
//! zero external crates to `boot.img`.
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::time::Duration;

pub mod versions;

pub const SEARCH_URL: &str =
    "https://api.github.com/search/repositories?q=topic:violetos&sort=stars&order=desc&per_page=100";
pub const MAX_ELF_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_BUNDLE_BYTES: usize = 512 * 1024 * 1024;
const BUNDLE_CHUNK_BYTES: usize = 64 * 1024;
const BUNDLE_CHUNK_FILE: &str = "/data/store.bundle-chunk";
const VBDL_MAGIC: &[u8; 8] = b"VBDL1\0\0\0";
const VBDL_HEADER_SIZE: usize = 64;
const VBDL_VERSION: u32 = 1;
const VBDL_HDR_CHUNKED: u32 = 1;
const VBDL_CHUNK_SHIFT: u32 = 16;
const VBDL_MAX_ENTRIES: u32 = 16_384;
const VBDL_MAX_METADATA: u32 = 4 * 1024 * 1024;
const MAX_REDIRECTS: usize = 5;
const CACHE_FILE: &str = "/data/store";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TargetArch {
    Aarch64,
    Armv7,
}

impl TargetArch {
    pub const fn current() -> Self {
        #[cfg(target_arch = "arm")]
        {
            TargetArch::Armv7
        }
        #[cfg(not(target_arch = "arm"))]
        {
            TargetArch::Aarch64
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RepoKind {
    Games,
    Tools,
    Media,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteRepo {
    pub full_name: String,
    pub name: String,
    pub owner: String,
    pub description: String,
    pub stars: u32,
    pub topics: Vec<String>,
    pub default_branch: String,
    pub pkg_id: String,
    pub title: String,
    pub kind: RepoKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AssetKind {
    Elf,
    Vbdl,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseAsset {
    pub name: String,
    pub url: String,
    pub size: u64,
    pub kind: AssetKind,
    pub tag: Option<String>,
    pub digest: Option<String>,
    pub policy: Option<versions::PolicyAsset>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InstallStage {
    Checking,
    Downloading,
    Installing,
}

#[derive(Clone, Debug)]
pub enum InstallOutcome {
    Ok {
        key: String,
        pkg_id: String,
        receipt_saved: bool,
    },
    Uninstalled {
        key: String,
        pkg_id: String,
    },
    NoRelease {
        key: String,
        repo: String,
        reason: String,
    },
    Error {
        key: String,
        message: String,
    },
}

pub enum WorkerMsg {
    Catalog(Result<Vec<RemoteRepo>, String>),
    Versions { key: String, result: Result<Vec<versions::Version>, String> },
    InstallProgress { key: String, stage: InstallStage },
    InstallDone(InstallOutcome),
}

// ---------------------------------------------------------------- repository & package naming

/// Normalize `"https://github.com/owner/repo.git/"` or `"owner/repo"` into `"owner/repo"`.
pub fn normalize_repo(raw: &str) -> Option<String> {
    let mut s = raw.trim();
    loop {
        let lower = s.to_ascii_lowercase();
        if lower.starts_with("https://") {
            s = &s[8..];
        } else if lower.starts_with("http://") {
            s = &s[7..];
        } else if lower.starts_with("www.github.com/") {
            s = &s[15..];
        } else if lower.starts_with("github.com/") {
            s = &s[11..];
        } else {
            break;
        }
    }
    s = s.trim_matches('/');
    if let Some(stripped) = s.strip_suffix(".git") {
        s = stripped;
    }
    s = s.trim_matches('/');
    let mut parts = s.split('/');
    let owner = parts.next()?;
    let repo = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    let sound = |p: &str| {
        !p.is_empty()
            && p != "."
            && p != ".."
            && p.bytes()
                .all(|v| v.is_ascii_alphanumeric() || matches!(v, b'-' | b'.' | b'_'))
    };
    (sound(owner) && sound(repo)).then(|| format!("{owner}/{repo}"))
}

fn is_reserved_pkg(id: &str) -> bool {
    matches!(id, "python" | "agent" | "home" | "store" | "settings")
}

/// Derive a valid VioletOS package ID (`1..=12` chars of `a-z0-9_-`, never reserved)
/// matching `runtime/open/appstore.rs::NEW_NAME` and `KNOWN` catalog IDs.
pub fn derive_pkg_id(full_name: &str, repo_name: &str) -> Option<String> {
    let lower_full = full_name.to_ascii_lowercase();
    let lower_repo = repo_name.to_ascii_lowercase();
    let mapped = match lower_full.as_str() {
        "ladybirdbrowser/ladybird" => Some("ladybird"),
        "nskpaun/skybreak-arena" => Some("skybreak"),
        "nskpaun/violet-app-store" => Some("app-store"),
        _ => match lower_repo.as_str() {
            "skybreak-arena" => Some("skybreak"),
            "violetos-moonlander" => Some("moonlander"),
            "violetos-hypernova" => Some("hypernova"),
            "violetos-orbit" => Some("orbit"),
            "violetos-stack" => Some("stack"),
            "violetos-bastion" => Some("bastion"),
            "violetos-violetcity" => Some("violetcity"),
            "violetos-obskura" => Some("obskura"),
            "violetos-meld" => Some("meld"),
            "violetos-afterglow" => Some("afterglow"),
            "violetos-kino" => Some("kino"),
            "violetos-locomo" => Some("locomo"),
            "violet-app-store" => Some("app-store"),
            _ => None,
        },
    };
    if let Some(id) = mapped {
        return Some(id.to_string());
    }
    let stripped = lower_repo
        .strip_prefix("violetos-")
        .or_else(|| lower_repo.strip_prefix("violet-"))
        .unwrap_or(&lower_repo);
    let mut slug = String::with_capacity(12);
    for b in stripped.bytes() {
        if b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_' {
            slug.push(b as char);
        } else if b == b'.' || b == b' ' {
            if !slug.ends_with('-') && !slug.is_empty() {
                slug.push('-');
            }
        }
        if slug.len() == 12 {
            break;
        }
    }
    let trimmed = slug.trim_matches(|c| c == '-' || c == '_').to_string();
    if trimmed.is_empty() || trimmed.len() > 12 || is_reserved_pkg(&trimmed) {
        return None;
    }
    Some(trimmed)
}

pub fn clean_title(raw: &str, fallback: &str) -> String {
    let s: String = raw
        .chars()
        .filter(|c| !c.is_control() && *c != '\t' && *c != '\n')
        .collect();
    let trimmed = s.trim();
    let base = if trimmed.is_empty() { fallback } else { trimmed };
    base.chars().take(23).collect()
}

pub fn derive_title(repo_name: &str, pkg_id: &str) -> String {
    match pkg_id {
        "moonlander" => return "Moon Lander".into(),
        "violetcity" => return "Violet City".into(),
        "wifispeed" => return "WifiSpeed".into(),
        "app-store" => return "Violet App Store".into(),
        _ => {}
    }
    let cleaned = repo_name
        .strip_prefix("violetos-")
        .or_else(|| repo_name.strip_prefix("violetOS-"))
        .or_else(|| repo_name.strip_prefix("violet-"))
        .unwrap_or(repo_name);
    let words: Vec<String> = cleaned
        .split(['-', '_'])
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut ch = w.chars();
            match ch.next() {
                Some(first) => first.to_uppercase().collect::<String>() + ch.as_str(),
                None => String::new(),
            }
        })
        .collect();
    let joined = if words.is_empty() {
        pkg_id.to_string()
    } else {
        words.join(" ")
    };
    clean_title(&joined, pkg_id)
}

pub fn classify_kind(repo_name: &str, pkg_id: &str, description: &str, topics: &[String]) -> RepoKind {
    let hay = format!(
        "{} {} {} {}",
        repo_name.to_ascii_lowercase(),
        pkg_id.to_ascii_lowercase(),
        description.to_ascii_lowercase(),
        topics.join(" ").to_ascii_lowercase()
    );
    const GAME_KEYS: &[&str] = &[
        "hypernova", "moonlander", "skybreak", "violetcity", "orbit", "stack", "bastion",
        "meld", "chess", "arena", "shooter", "arcade", "game", "lander", "puzzle",
        "marble", "race", "circuit",
    ];
    if GAME_KEYS.iter().any(|k| hay.contains(k)) {
        return RepoKind::Games;
    }
    const MEDIA_KEYS: &[&str] = &[
        "afterglow", "kino", "locomo", "obskura", "camera", "video", "cinema", "movie",
        "music", "audio", "player", "hls", "stream", "photo", "sketch", "paint", "draw",
    ];
    if MEDIA_KEYS.iter().any(|k| hay.contains(k)) {
        return RepoKind::Media;
    }
    RepoKind::Tools
}

// ---------------------------------------------------------------- lightweight JSON parser

pub mod json {
    #[derive(Clone, Debug, PartialEq)]
    pub enum Val {
        Null,
        Bool(bool),
        Num(f64),
        Str(String),
        Arr(Vec<Val>),
        Obj(Vec<(String, Val)>),
    }

    impl Val {
        pub fn get(&self, key: &str) -> Option<&Val> {
            match self {
                Val::Obj(pairs) => pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v),
                _ => None,
            }
        }
        pub fn as_str(&self) -> Option<&str> {
            match self {
                Val::Str(s) => Some(s.as_str()),
                _ => None,
            }
        }
        pub fn as_u64(&self) -> Option<u64> {
            match self {
                Val::Num(n) if *n >= 0.0 && n.fract() == 0.0 => Some(*n as u64),
                _ => None,
            }
        }
        pub fn as_arr(&self) -> Option<&[Val]> {
            match self {
                Val::Arr(a) => Some(a.as_slice()),
                _ => None,
            }
        }
    }

    struct Parser<'a> {
        b: &'a [u8],
        i: usize,
    }

    impl<'a> Parser<'a> {
        fn ws(&mut self) {
            while self.i < self.b.len() && self.b[self.i].is_ascii_whitespace() {
                self.i += 1;
            }
        }
        fn peek(&mut self) -> Option<u8> {
            self.ws();
            self.b.get(self.i).copied()
        }
        fn next(&mut self) -> Option<u8> {
            let c = self.b.get(self.i).copied()?;
            self.i += 1;
            Some(c)
        }
        fn expect(&mut self, want: u8) -> Result<(), String> {
            self.ws();
            match self.next() {
                Some(c) if c == want => Ok(()),
                _ => Err(format!("expected '{}' at {}", want as char, self.i)),
            }
        }
        fn parse_str(&mut self) -> Result<String, String> {
            self.expect(b'"')?;
            let mut out = String::new();
            while let Some(c) = self.next() {
                if c == b'"' {
                    return Ok(out);
                }
                if c == b'\\' {
                    let esc = self.next().ok_or("unterminated escape")?;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{0008}'),
                        b'f' => out.push('\u{000c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let code = self.hex4()?;
                            if (0xD800..=0xDBFF).contains(&code)
                                && self.b.get(self.i..self.i + 2) == Some(b"\\u")
                            {
                                self.i += 2;
                                let low = self.hex4()?;
                                if (0xDC00..=0xDFFF).contains(&low) {
                                    let cp = 0x10000
                                        + (((u32::from(code) - 0xD800) << 10)
                                            | (u32::from(low) - 0xDC00));
                                    if let Some(ch) = char::from_u32(cp) {
                                        out.push(ch);
                                        continue;
                                    }
                                }
                            }
                            out.push(char::from_u32(u32::from(code)).unwrap_or('\u{FFFD}'));
                        }
                        other => return Err(format!("bad escape \\{}", other as char)),
                    }
                } else if c < 0x80 {
                    out.push(c as char);
                } else {
                    let start = self.i - 1;
                    let width = if c & 0xE0 == 0xC0 {
                        2
                    } else if c & 0xF0 == 0xE0 {
                        3
                    } else {
                        4
                    };
                    let end = (start + width).min(self.b.len());
                    let s = std::str::from_utf8(&self.b[start..end])
                        .map_err(|_| "invalid utf8")?;
                    out.push_str(s);
                    self.i = end;
                }
            }
            Err("unterminated string".into())
        }
        fn hex4(&mut self) -> Result<u16, String> {
            let slice = self
                .b
                .get(self.i..self.i + 4)
                .ok_or("truncated \\u escape")?;
            self.i += 4;
            let s = std::str::from_utf8(slice).map_err(|_| "bad \\u")?;
            u16::from_str_radix(s, 16).map_err(|_| "bad \\u hex".into())
        }
        fn parse_num(&mut self) -> Result<Val, String> {
            let start = self.i;
            if self.b.get(self.i) == Some(&b'-') {
                self.i += 1;
            }
            while self.i < self.b.len()
                && matches!(
                    self.b[self.i],
                    b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-'
                )
            {
                self.i += 1;
            }
            let s = std::str::from_utf8(&self.b[start..self.i]).map_err(|_| "bad num")?;
            let n = s.parse::<f64>().map_err(|_| format!("bad number {s}"))?;
            Ok(Val::Num(n))
        }
        fn parse_val(&mut self, depth: usize) -> Result<Val, String> {
            if depth > 64 { return Err("JSON nesting limit exceeded".into()); }
            match self.peek().ok_or("unexpected eof")? {
                b'{' => {
                    self.i += 1;
                    let mut pairs = Vec::new();
                    if self.peek() == Some(b'}') {
                        self.i += 1;
                        return Ok(Val::Obj(pairs));
                    }
                    loop {
                        let k = self.parse_str()?;
                        self.expect(b':')?;
                        let v = self.parse_val(depth + 1)?;
                        pairs.push((k, v));
                        match self.peek() {
                            Some(b',') => self.i += 1,
                            Some(b'}') => {
                                self.i += 1;
                                break;
                            }
                            _ => return Err("expected , or }".into()),
                        }
                    }
                    Ok(Val::Obj(pairs))
                }
                b'[' => {
                    self.i += 1;
                    let mut items = Vec::new();
                    if self.peek() == Some(b']') {
                        self.i += 1;
                        return Ok(Val::Arr(items));
                    }
                    loop {
                        items.push(self.parse_val(depth + 1)?);
                        match self.peek() {
                            Some(b',') => self.i += 1,
                            Some(b']') => {
                                self.i += 1;
                                break;
                            }
                            _ => return Err("expected , or ]".into()),
                        }
                    }
                    Ok(Val::Arr(items))
                }
                b'"' => self.parse_str().map(Val::Str),
                b't' if self.b.get(self.i..self.i + 4) == Some(b"true") => {
                    self.i += 4;
                    Ok(Val::Bool(true))
                }
                b'f' if self.b.get(self.i..self.i + 5) == Some(b"false") => {
                    self.i += 5;
                    Ok(Val::Bool(false))
                }
                b'n' if self.b.get(self.i..self.i + 4) == Some(b"null") => {
                    self.i += 4;
                    Ok(Val::Null)
                }
                b'-' | b'0'..=b'9' => self.parse_num(),
                c => Err(format!("unexpected byte {}", c as char)),
            }
        }
    }

    pub fn parse(bytes: &[u8]) -> Result<Val, String> {
        let mut p = Parser { b: bytes, i: 0 };
        let value = p.parse_val(0)?;
        if p.peek().is_some() {
            return Err("trailing data after JSON value".into());
        }
        Ok(value)
    }

    pub fn push_escaped(out: &mut String, s: &str) {
        out.push('"');
        for ch in s.chars() {
            match ch {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                c if c.is_control() => {
                    out.push_str(&format!("\\u{:04x}", c as u32));
                }
                c => out.push(c),
            }
        }
        out.push('"');
    }
}

// ---------------------------------------------------------------- SHA-256, ELF & VBDL verification

const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

/// Incremental FIPS 180-4 SHA-256 hasher for streamed `.vbdl` downloads.
pub struct Sha256 {
    state: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total_bytes: u64,
}

impl Default for Sha256 {
    fn default() -> Self {
        Self::new()
    }
}

impl Sha256 {
    pub const fn new() -> Self {
        Self {
            state: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
                0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
            ],
            buf: [0u8; 64],
            buf_len: 0,
            total_bytes: 0,
        }
    }

    fn compress(&mut self, block: &[u8]) {
        let mut w = [0u32; 64];
        for (i, word) in block.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = self.state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(SHA256_K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        for (slot, delta) in self.state.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *slot = slot.wrapping_add(delta);
        }
    }

    pub fn update(&mut self, mut data: &[u8]) {
        self.total_bytes = self.total_bytes.wrapping_add(data.len() as u64);
        if self.buf_len > 0 {
            let take = (64 - self.buf_len).min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 64 {
                let block = self.buf;
                self.compress(&block);
                self.buf_len = 0;
            }
        }
        let mut chunks = data.chunks_exact(64);
        for chunk in &mut chunks {
            self.compress(chunk);
        }
        let rem = chunks.remainder();
        if !rem.is_empty() {
            self.buf[..rem.len()].copy_from_slice(rem);
            self.buf_len = rem.len();
        }
    }

    pub fn finish_hex(mut self) -> String {
        let bit_len = self.total_bytes.wrapping_mul(8);
        self.buf[self.buf_len] = 0x80;
        self.buf_len += 1;
        if self.buf_len > 56 {
            self.buf[self.buf_len..64].fill(0);
            let block = self.buf;
            self.compress(&block);
            self.buf_len = 0;
        }
        self.buf[self.buf_len..56].fill(0);
        self.buf[56..64].copy_from_slice(&bit_len.to_be_bytes());
        let block = self.buf;
        self.compress(&block);
        let mut out = String::with_capacity(64);
        for word in self.state {
            out.push_str(&format!("{word:08x}"));
        }
        out
    }
}

/// Pure-Rust FIPS 180-4 SHA-256 returning 64 lowercase hex characters.
pub fn sha256_hex(data: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(data);
    h.finish_hex()
}

/// Validate the 64-byte `VBDL1` bundle header on the first streamed chunk and return `total_size`.
pub fn verify_vbdl_header(bytes: &[u8]) -> Result<u32, &'static str> {
    if bytes.len() < VBDL_HEADER_SIZE || &bytes[..8] != VBDL_MAGIC {
        return Err("Downloaded bundle has an invalid VBDL1 header");
    }
    let u32_le = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    let version = u32_le(8);
    let flags = u32_le(12);
    let entry_count = u32_le(16);
    let index_offset = u32_le(20);
    let index_len = u32_le(24);
    let manifest_offset = u32_le(28);
    let manifest_len = u32_le(32);
    let entry_path_offset = u32_le(36);
    let entry_path_len = u32_le(40);
    let total_size = u32_le(44);
    if version != VBDL_VERSION {
        return Err("Unsupported VBDL bundle version");
    }
    if flags & !VBDL_HDR_CHUNKED != 0 {
        return Err("Unsupported VBDL bundle flags");
    }
    if entry_count == 0 || entry_count > VBDL_MAX_ENTRIES {
        return Err("Invalid VBDL entry count");
    }
    if total_size < VBDL_HEADER_SIZE as u32 || total_size > MAX_BUNDLE_BYTES as u32 {
        return Err("Bundle size exceeds 512 MiB limit");
    }
    if index_offset < VBDL_HEADER_SIZE as u32 || index_len == 0 {
        return Err("Invalid VBDL index bounds");
    }
    if entry_path_offset < VBDL_HEADER_SIZE as u32 || entry_path_len == 0 || entry_path_len > 512 {
        return Err("Invalid VBDL entrypoint bounds");
    }
    if manifest_len > 0 && manifest_offset < VBDL_HEADER_SIZE as u32 {
        return Err("Invalid VBDL manifest bounds");
    }
    let (chunk_off, chunk_len) = if flags & VBDL_HDR_CHUNKED != 0 {
        if u32_le(56) != VBDL_CHUNK_SHIFT {
            return Err("Unsupported VBDL chunk size");
        }
        (u32_le(48), u32_le(52))
    } else {
        (0, 0)
    };
    let mut meta_end = VBDL_HEADER_SIZE as u32;
    for (off, len) in [
        (index_offset, index_len),
        (manifest_offset, manifest_len),
        (entry_path_offset, entry_path_len),
        (chunk_off, chunk_len),
    ] {
        if len > 0 {
            let end = off.checked_add(len).ok_or("VBDL metadata overflow")?;
            meta_end = meta_end.max(end);
        }
    }
    if meta_end > VBDL_MAX_METADATA || meta_end > total_size {
        return Err("Invalid VBDL metadata bounds");
    }
    Ok(total_size)
}

/// Validate ELF magic, endianness, class, machine architecture, and 8 MiB limit.
pub fn verify_elf(bytes: &[u8], arch: TargetArch) -> Result<(), &'static str> {
    if bytes.is_empty() || bytes.len() > MAX_ELF_BYTES {
        return Err("Binary exceeds 8 MiB limit");
    }
    if bytes.len() < 64 || &bytes[..4] != b"\x7fELF" {
        return Err("Download is not an ELF binary");
    }
    if bytes[5] != 1 {
        return Err("ELF is not little-endian");
    }
    let machine = u16::from_le_bytes([bytes[18], bytes[19]]);
    match arch {
        TargetArch::Aarch64 => {
            if bytes[4] != 2 || machine != 183 {
                return Err("Binary is not an AArch64 ELF");
            }
        }
        TargetArch::Armv7 => {
            if bytes[4] != 1 || machine != 40 {
                return Err("Binary is not an ARMv7 ELF");
            }
        }
    }
    Ok(())
}

/// Append a `VMF1` manifest trailer after `program` (`body + len_u16_le + "VMF1"`),
/// matching `runtime/open/policy.rs::envelope` and `tools/build_initfs.py`.
pub fn wrap_vmf1(program: &[u8], manifest: &str) -> Option<Vec<u8>> {
    let mut body = String::new();
    for line in manifest.lines() {
        let trimmed = line.trim();
        if !trimmed.is_empty() {
            body.push_str(trimmed);
            body.push('\n');
        }
    }
    if body.len() > u16::MAX as usize {
        return None;
    }
    let mut out = Vec::with_capacity(program.len() + body.len() + 6);
    out.extend_from_slice(program);
    out.extend_from_slice(body.as_bytes());
    out.extend_from_slice(&(body.len() as u16).to_le_bytes());
    out.extend_from_slice(b"VMF1");
    Some(out)
}

/// Validate and normalize a Python `main.py` app payload (`#!/bin/python3` or
/// `#!/usr/bin/env python3`), appending a `VMF1` trailer when `manifest` has lines.
pub fn prepare_python_program(raw: &[u8], manifest: Option<&str>) -> Option<Vec<u8>> {
    if raw.is_empty() || raw.len() > MAX_ELF_BYTES {
        return None;
    }
    let text = std::str::from_utf8(raw).ok()?;
    if text.trim_start().starts_with('<') {
        return None;
    }
    let normalized = if let Some(rest) = text.strip_prefix("#!/usr/bin/env python3") {
        if !rest.is_empty() && !rest.starts_with(['\n', '\r', ' ', '\t']) {
            return None;
        }
        let mut out = Vec::with_capacity("#!/bin/python3".len() + rest.len());
        out.extend_from_slice(b"#!/bin/python3");
        out.extend_from_slice(rest.as_bytes());
        out
    } else if let Some(rest) = text.strip_prefix("#!/bin/python3") {
        if !rest.is_empty() && !rest.starts_with(['\n', '\r', ' ', '\t']) {
            return None;
        }
        raw.to_vec()
    } else {
        return None;
    };
    let payload = match manifest {
        Some(m) if m.lines().any(|l| !l.trim().is_empty()) => wrap_vmf1(&normalized, m)?,
        _ => normalized,
    };
    if payload.len() > MAX_ELF_BYTES {
        return None;
    }
    Some(payload)
}

// ---------------------------------------------------------------- GitHub JSON parsing & asset picking

// The search response nests owner.login, while the local cache stores owner directly.
// Both must agree with the repository used for the actual install.
fn listing_identity(item: &json::Val, cached: bool) -> Option<(&str, &str, &str, String)> {
    let full = item.get("full_name")?.as_str()?;
    if normalize_repo(full)?.as_str() != full {
        return None;
    }
    let (owner, name) = full.split_once('/')?;
    if let Some(field) = item.get("name") {
        if !field.as_str()?.eq_ignore_ascii_case(name) {
            return None;
        }
    }
    if let Some(field) = item.get("owner") {
        let login = if cached { field } else { field.get("login")? };
        if !login.as_str()?.eq_ignore_ascii_case(owner) {
            return None;
        }
    }
    let id = derive_pkg_id(full, name)?;
    if cached && item.get("pkg_id").is_some_and(|field| field.as_str() != Some(&id)) {
        return None;
    }
    Some((full, owner, name, id))
}

fn valid_download_url(url: &str) -> bool {
    let Some((host, path)) = url.strip_prefix("https://").and_then(|s| s.split_once('/')) else {
        return false;
    };
    !host.is_empty()
        && host.split('.').all(|label| {
            !label.is_empty() && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
        && !path.is_empty()
        && !path.chars().any(|c| c.is_control() || c.is_whitespace())
}

pub fn parse_search_json(bytes: &[u8]) -> Result<Vec<RemoteRepo>, String> {
    let root = json::parse(bytes).map_err(|_| "Malformed GitHub JSON".to_string())?;
    let items = root
        .get("items")
        .and_then(|v| v.as_arr())
        .ok_or_else(|| "Missing items in GitHub response".to_string())?;
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let Some((full_name, owner, name, pkg_id)) = listing_identity(item, false) else {
            continue;
        };
        let owner = owner.to_string();
        let name = name.to_string();
        let description = item
            .get("description")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let stars = item
            .get("stargazers_count")
            .and_then(|v| v.as_u64())
            .unwrap_or(0) as u32;
        let default_branch = item
            .get("default_branch")
            .and_then(|v| v.as_str())
            .unwrap_or("main")
            .to_string();
        let topics: Vec<String> = item
            .get("topics")
            .and_then(|v| v.as_arr())
            .map(|arr| {
                arr.iter()
                    .filter_map(|t| t.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default();
        let kind = classify_kind(&name, &pkg_id, &description, &topics);
        let title = derive_title(&name, &pkg_id);
        out.push(RemoteRepo {
            full_name: full_name.to_string(),
            name,
            owner,
            description,
            stars,
            topics,
            default_branch,
            pkg_id,
            title,
            kind,
        });
    }
    Ok(out)
}

#[cfg(test)]
pub fn pick_release_asset(
    releases_json: &[u8],
    pkg_id: &str,
    arch: TargetArch,
) -> Result<Option<ReleaseAsset>, String> {
    select_release_asset(releases_json, pkg_id, arch, false, None, |_| Ok(()))
        .map(|selected| selected.map(|(asset, ())| asset))
}

/// Select before staging any installation. Only a genuinely incompatible
/// release permits searching older releases. Retrieval or verification errors
/// must be visible to the owner, since the missing information may prohibit
/// installing or updating this app.
fn select_release_asset<T>(
    releases_json: &[u8],
    pkg_id: &str,
    arch: TargetArch,
    updating: bool,
    installed_tag: Option<&str>,
    mut prepare: impl FnMut(&ReleaseAsset) -> Result<T, String>,
) -> Result<Option<(ReleaseAsset, T)>, String> {
    let root = json::parse(releases_json).map_err(|_| "Invalid GitHub releases JSON".to_string())?;
    let releases = root.as_arr().ok_or("Invalid GitHub releases JSON")?;
    let installed = installed_tag.filter(|_| updating).and_then(|tag| {
        releases.iter().position(|release| {
            release.get("draft") != Some(&json::Val::Bool(true))
                && release.get("tag_name").and_then(json::Val::as_str) == Some(tag)
        })
    });
    for (index, rel) in releases.iter().enumerate() {
        if rel.get("draft") == Some(&json::Val::Bool(true)) { continue; }
        if installed.is_some_and(|at| index > at) { break; }
        let report = |error: String| {
            if updating {
                format!("Could not verify release; installed version kept ({error}). Retry Update.")
            } else {
                format!("Could not verify release ({error}). Retry Install.")
            }
        };
        match pick_asset_in_release(rel, pkg_id, arch).map_err(report)? {
            Some(asset) => {
                let prepared = prepare(&asset).map_err(report)?;
                return Ok(Some((asset, prepared)));
            }
            None => if versions::policy_asset(rel).map_err(report)?.is_some() {
                return Err("No compatible binary for a release with an install policy".into());
            },
        }
    }
    if installed.is_some() {
        return Err("No compatible release at or above the installed version".into());
    }
    Ok(None)
}

fn pick_asset_in_release(rel: &json::Val, pkg_id: &str, arch: TargetArch) -> Result<Option<ReleaseAsset>, String> {
    let pkg_lower = pkg_id.to_ascii_lowercase();
    let Some(assets) = rel.get("assets").and_then(|v| v.as_arr()) else {
        return Ok(None);
    };
    let mut best: Option<(i32, ReleaseAsset)> = None;
    for a in assets {
        let name = a.get("name").and_then(|v| v.as_str()).unwrap_or("");
        let url = a
            .get("browser_download_url")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let size = a.get("size").and_then(|v| v.as_u64()).unwrap_or(0);
        if name.is_empty() || !valid_download_url(url) || size == 0 {
            continue;
        }
        let lower = name.to_ascii_lowercase();
        let kind = if lower.ends_with(".vbdl") {
            if size > MAX_BUNDLE_BYTES as u64 {
                continue;
            }
            AssetKind::Vbdl
        } else if lower.ends_with(".elf") {
            if size > MAX_ELF_BYTES as u64 {
                continue;
            }
            AssetKind::Elf
        } else {
            continue;
        };
        let is_arm64 = lower.contains("aarch64") || lower.contains("arm64");
        let is_arm32 = lower.contains("armv7")
            || lower.contains("arm32")
            || lower.contains("armhf")
            || lower.contains("aarch32");
        let is_x86 = lower.contains("x86_64") || lower.contains("amd64");
        if is_x86 {
            continue;
        }
        match arch {
            TargetArch::Aarch64 if is_arm32 && !is_arm64 => continue,
            TargetArch::Armv7 if is_arm64 && !is_arm32 => continue,
            _ => {}
        }
        let mut score = 6i32;
        match arch {
            TargetArch::Aarch64 if is_arm64 => score += 10,
            TargetArch::Armv7 if is_arm32 => score += 10,
            _ => {}
        }
        if kind == AssetKind::Vbdl {
            score += 1;
        }
        if lower.contains("violet") {
            score += 3;
        }
        if lower == pkg_lower || lower.starts_with(&pkg_lower) {
            score += 4;
        }
        if best.as_ref().is_none_or(|(s, _)| score > *s) {
            best = Some((
                score,
                ReleaseAsset {
                    name: name.to_string(),
                    url: url.to_string(),
                    size,
                    kind,
                    tag: rel.get("tag_name").and_then(json::Val::as_str).map(str::to_owned),
                    digest: versions::asset_digest(a.get("digest"))?,
                    policy: versions::policy_asset(rel)?,
                },
            ));
        }
    }
    Ok(best.map(|(_, asset)| asset))
}

// ---------------------------------------------------------------- local cache (/data/store)

fn cache_path() -> PathBuf {
    if let Ok(dir) = std::env::var("VIOLET_FAKE_DATA") {
        if !dir.is_empty() {
            return Path::new(&dir).join("store");
        }
    }
    PathBuf::from(CACHE_FILE)
}

pub fn encode_cache(repos: &[RemoteRepo]) -> String {
    let mut out = String::from("[");
    for (idx, r) in repos.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        out.push('{');
        out.push_str("\"full_name\":");
        json::push_escaped(&mut out, &r.full_name);
        out.push_str(",\"name\":");
        json::push_escaped(&mut out, &r.name);
        out.push_str(",\"owner\":");
        json::push_escaped(&mut out, &r.owner);
        let desc: String = r.description.chars().take(120).collect();
        out.push_str(",\"description\":");
        json::push_escaped(&mut out, &desc);
        out.push_str(&format!(",\"stars\":{}", r.stars));
        let kind_str = match r.kind {
            RepoKind::Games => "games",
            RepoKind::Media => "media",
            RepoKind::Tools => "tools",
        };
        out.push_str(",\"kind\":");
        json::push_escaped(&mut out, kind_str);
        out.push_str(",\"pkg_id\":");
        json::push_escaped(&mut out, &r.pkg_id);
        out.push_str(",\"title\":");
        json::push_escaped(&mut out, &r.title);
        out.push_str(",\"default_branch\":");
        json::push_escaped(&mut out, &r.default_branch);
        out.push('}');
    }
    out.push(']');
    out
}

pub fn decode_cache(raw: &str) -> Vec<RemoteRepo> {
    let Ok(json::Val::Arr(items)) = json::parse(raw.as_bytes()) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let Some((full_name, owner, name, pkg_id)) = listing_identity(&item, true) else {
            continue;
        };
        let owner = owner.to_string();
        let name = name.to_string();
        let description = item
            .get("description")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let stars = item.get("stars").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
        let kind = match item.get("kind").and_then(|v| v.as_str()) {
            Some("games") => RepoKind::Games,
            Some("media") => RepoKind::Media,
            Some("tools") => RepoKind::Tools,
            _ => classify_kind(&name, &pkg_id, &description, &[]),
        };
        let title = item
            .get("title")
            .and_then(|v| v.as_str())
            .map(|t| clean_title(t, &pkg_id))
            .unwrap_or_else(|| derive_title(&name, &pkg_id));
        let default_branch = item
            .get("default_branch")
            .and_then(|v| v.as_str())
            .unwrap_or("main")
            .to_string();
        out.push(RemoteRepo {
            full_name: full_name.to_string(),
            name,
            owner,
            description,
            stars,
            topics: Vec::new(),
            default_branch,
            pkg_id,
            title,
            kind,
        });
    }
    out
}

pub fn load_cache() -> Vec<RemoteRepo> {
    if cfg!(target_os = "macos") && std::env::var_os("VIOLET_FAKE_DATA").is_none() {
        return Vec::new();
    }
    fs::read_to_string(cache_path())
        .map(|s| decode_cache(&s))
        .unwrap_or_default()
}

pub fn save_cache(repos: &[RemoteRepo]) {
    if cfg!(target_os = "macos") && std::env::var_os("VIOLET_FAKE_DATA").is_none() {
        return;
    }
    let path = cache_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let encoded = encode_cache(repos);
    let _ = fs::write(path, encoded);
}

// ---------------------------------------------------------------- HTTPS requests & install

fn http_get_follow(url: &str, initial_headers: &[(&str, &str)]) -> Result<violet::http::Response, String> {
    let mut cur = url.to_string();
    for hop in 0..MAX_REDIRECTS {
        let headers: &[(&str, &str)] = if hop > 0 && cur.contains("release-assets.githubusercontent.com") {
            &[("User-Agent", "VioletOS")]
        } else {
            initial_headers
        };
        let resp = violet::http::get(&cur, headers).map_err(|e| format!("Network error: {e}"))?;
        if matches!(resp.status, 301 | 302 | 303 | 307 | 308) {
            if let Some(loc) = resp.header("location") {
                if loc.starts_with("https://") {
                    cur = loc.to_string();
                    continue;
                }
                return Err("Unsafe HTTP redirect".into());
            }
        }
        return Ok(resp);
    }
    Err("Too many HTTP redirects".into())
}

pub fn fetch_catalog() -> Result<Vec<RemoteRepo>, String> {
    // (the Mac's scenes, tools/faceplate_scenes_store_mix_owner.py: the catalogue the image
    // carries, not what GitHub lists that day, so a picture can be compared with the design's)
    if cfg!(target_os = "macos") && std::env::var_os("STORE_OFFLINE").is_some() {
        return Err("offline".into());
    }
    let resp = http_get_follow(
        SEARCH_URL,
        &[
            ("User-Agent", "VioletOS"),
            ("Accept", "application/vnd.github+json"),
        ],
    )?;
    if resp.status == 403 || resp.status == 429 {
        return Err("GitHub rate limit reached".into());
    }
    if resp.status != 200 {
        return Err(format!("GitHub returned HTTP {}", resp.status));
    }
    parse_search_json(&resp.body)
}

pub fn spawn_catalog_fetch(tx: Sender<WorkerMsg>) {
    std::thread::spawn(move || {
        let _ = tx.send(WorkerMsg::Catalog(fetch_catalog()));
    });
}

fn ensure_install_consent() -> Result<(), String> {
    if cfg!(target_os = "macos") {
        return Ok(());
    }
    for _ in 0..300 {
        let reply = violet::sys("consent install-apps");
        match reply.as_str() {
            "allow" | "" => return Ok(()),
            "pending" => std::thread::sleep(Duration::from_millis(200)),
            "deny" => return Err("Install permission denied".into()),
            other => {
                let msg = other.strip_prefix("error ").unwrap_or(other).trim();
                return Err(if msg.is_empty() {
                    "Install permission denied".into()
                } else {
                    msg.to_string()
                });
            }
        }
    }
    Err("Install permission timed out".into())
}

pub fn format_install_error(raw: &str) -> String {
    let trimmed = raw.trim();
    let msg = trimmed.strip_prefix("error ").unwrap_or(trimmed).trim();
    if msg == "remove existing version first" {
        "Remove existing version in Settings first".into()
    } else if msg.is_empty() {
        "Install failed".into()
    } else {
        msg.to_string()
    }
}

fn resolve_default_branch(repo: &str, known_branch: Option<&str>) -> String {
    if let Some(branch) = known_branch.map(str::trim).filter(|b| !b.is_empty()) {
        return branch.to_string();
    }
    let url = format!("https://api.github.com/repos/{repo}");
    if let Ok(resp) = http_get_follow(
        &url,
        &[
            ("User-Agent", "VioletOS"),
            ("Accept", "application/vnd.github+json"),
        ],
    ) {
        if resp.status == 200 {
            if let Ok(val) = json::parse(&resp.body) {
                if let Some(branch) = val
                    .get("default_branch")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|b| !b.is_empty())
                {
                    return branch.to_string();
                }
            }
        }
    }
    "main".to_string()
}

fn fetch_raw_text(repo: &str, branch: &str, file: &str) -> Option<String> {
    let url = format!("https://raw.githubusercontent.com/{repo}/{branch}/{file}");
    let resp = http_get_follow(&url, &[("User-Agent", "VioletOS")]).ok()?;
    if resp.status != 200 {
        return None;
    }
    let text = String::from_utf8(resp.body).ok()?;
    if text.trim_start().starts_with('<') {
        return None;
    }
    Some(text)
}

enum PreparedPayload {
    Ready { bytes: Vec<u8>, title: String, commit: Option<String> },
    NoRelease,
    Error(String),
}

fn try_python_fallback(
    repo: &str,
    known_branch: Option<&str>,
    initial_title: &str,
    progress: &impl Fn(InstallStage),
) -> PreparedPayload {
    let branch = resolve_default_branch(repo, known_branch);
    let commit = versions::resolve_ref(repo, "heads", &branch).ok();
    let source = commit.as_deref().unwrap_or(&branch);
    let main_url = format!("https://raw.githubusercontent.com/{repo}/{source}/main.py");
    progress(InstallStage::Downloading);
    let py_resp = match http_get_follow(&main_url, &[("User-Agent", "VioletOS")]) {
        Ok(r) => r,
        Err(_) => return PreparedPayload::NoRelease,
    };
    if py_resp.status != 200 || prepare_python_program(&py_resp.body, None).is_none() {
        return PreparedPayload::NoRelease;
    }
    let mut title = initial_title.to_string();
    if let Some(app_txt) = fetch_raw_text(repo, source, "app.txt") {
        if let Some(line) = app_txt.lines().map(str::trim).find(|l| !l.is_empty()) {
            title = clean_title(line, &title);
        }
    }
    let manifest_txt = fetch_raw_text(repo, source, "manifest.txt");
    match prepare_python_program(&py_resp.body, manifest_txt.as_deref()) {
        Some(bytes) => PreparedPayload::Ready { bytes, title, commit },
        None => PreparedPayload::Error("Python app exceeds 8 MiB limit".into()),
    }
}

fn read_chunk_exact_or_eof<R: Read>(reader: &mut R, buf: &mut Vec<u8>, cap: usize) -> Result<(), String> {
    buf.clear();
    let mut tmp = [0u8; 8192];
    while buf.len() < cap {
        let want = (cap - buf.len()).min(tmp.len());
        match reader.read(&mut tmp[..want]) {
            Ok(0) => break,
            Ok(n) => buf.extend_from_slice(&tmp[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(format!("Download interrupted: {e}")),
        }
    }
    Ok(())
}

/// Stream a `.vbdl` release archive directly through `APPSTORE` chunk commands, keeping at most
/// one 64 KiB chunk buffer in memory and verifying the full-stream SHA-256 at `.bundle-end`.
fn stream_vbdl_with_ops<R: Read>(
    reader: &mut R,
    content_length: Option<u64>,
    expected: Option<&ReleaseAsset>,
    pkg_id: &str,
    title: &str,
    write_chunk: &mut impl FnMut(&[u8]) -> Result<(), String>,
    sys_cmd: &mut impl FnMut(&str) -> String,
    before_commit: &mut impl FnMut() -> Result<(), String>,
    progress: &impl Fn(InstallStage),
) -> Result<(String, u64), String> {
    if let Some(cl) = content_length {
        if cl == 0 || cl > MAX_BUNDLE_BYTES as u64 {
            return Err("Bundle size exceeds 512 MiB limit".into());
        }
    }
    let mut buf = Vec::with_capacity(BUNDLE_CHUNK_BYTES);
    let mut hasher = Sha256::new();
    let mut offset: u32 = 0;
    let mut expected_total: u32 = 0;
    let mut finished_stage = false;

    loop {
        if let Err(e) = read_chunk_exact_or_eof(reader, &mut buf, BUNDLE_CHUNK_BYTES) {
            if offset > 0 {
                let _ = sys_cmd(&format!("install-app .bundle-abort {pkg_id}"));
            }
            return Err(e);
        }
        if buf.is_empty() {
            break;
        }
        if u64::from(offset) + buf.len() as u64 > MAX_BUNDLE_BYTES as u64 {
            if offset > 0 {
                let _ = sys_cmd(&format!("install-app .bundle-abort {pkg_id}"));
            }
            return Err("Bundle exceeds 512 MiB limit".into());
        }
        if offset == 0 {
            let hdr_total = verify_vbdl_header(&buf)?;
            if let Some(cl) = content_length {
                if cl != u64::from(hdr_total) {
                    return Err("Bundle size does not match header".into());
                }
            }
            if expected.is_some_and(|asset| asset.size != u64::from(hdr_total)) {
                return Err("Bundle size does not match published asset".into());
            }
            expected_total = hdr_total;
        }
        if u64::from(offset) + buf.len() as u64 > u64::from(expected_total) {
            if offset > 0 { let _ = sys_cmd(&format!("install-app .bundle-abort {pkg_id}")); }
            return Err("Bundle exceeds declared length".into());
        }
        hasher.update(&buf);
        if let Err(e) = write_chunk(&buf) {
            if offset > 0 {
                let _ = sys_cmd(&format!("install-app .bundle-abort {pkg_id}"));
            }
            return Err(e);
        }
        let reply = sys_cmd(&format!("install-app .bundle-chunk {pkg_id} {offset} {title}"));
        if reply.trim() != "ok" {
            let _ = sys_cmd(&format!("install-app .bundle-abort {pkg_id}"));
            return Err(format_install_error(&reply));
        }
        offset += buf.len() as u32;
        if !finished_stage && offset >= expected_total {
            progress(InstallStage::Installing);
            finished_stage = true;
        }
    }

    if offset == 0 {
        return Err("Downloaded bundle is empty".into());
    }
    if offset != expected_total {
        let _ = sys_cmd(&format!("install-app .bundle-abort {pkg_id}"));
        return Err("Bundle download truncated".into());
    }
    if !finished_stage {
        progress(InstallStage::Installing);
    }
    let sha256 = hasher.finish_hex();
    if let Some(asset) = expected {
        if let Err(err) = versions::verify_asset(asset, u64::from(offset), &sha256) {
            let _ = sys_cmd(&format!("install-app .bundle-abort {pkg_id}"));
            return Err(err);
        }
    }
    if let Err(error) = before_commit() {
        let _ = sys_cmd(&format!("install-app .bundle-abort {pkg_id}"));
        return Err(error);
    }
    let reply = sys_cmd(&format!("install-app .bundle-end {pkg_id} {offset} {sha256}"));
    if reply.trim() == "ok" {
        Ok((sha256, u64::from(offset)))
    } else {
        let _ = sys_cmd(&format!("install-app .bundle-abort {pkg_id}"));
        Err(format_install_error(&reply))
    }
}

// APPSTORE's staging chunk path is shared by installs, so serialize the actual
// install/update/remove operations. Catalogue and version lookups remain asynchronous.
static INSTALL_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn is_installed(pkg: &str) -> bool {
    violet::sys("installed").lines().any(|line| line.split('\t').next() == Some(pkg))
}

fn install_or_update_from_github(
    key: &str,
    repo: &str,
    preferred_pkg_id: Option<&str>,
    preferred_title: Option<&str>,
    preferred_branch: Option<&str>,
    replace: bool,
    selected: Option<&versions::Version>,
    progress: impl Fn(InstallStage),
) -> InstallOutcome {
    let _guard = INSTALL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let failed = |message: String| InstallOutcome::Error { key: key.to_string(), message };
    let Some(repo) = normalize_repo(repo) else { return failed("Enter a GitHub owner and repository".into()); };
    let repo_name = repo.split('/').nth(1).unwrap_or(&repo);
    let Some(pkg_id) = preferred_pkg_id
        .filter(|id| !id.is_empty() && id.len() <= 12 && !is_reserved_pkg(id)
            && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_')))
        .map(String::from)
        .or_else(|| derive_pkg_id(&repo, repo_name)) else { return failed("Invalid application name".into()); };
    let default_title = preferred_title.map(|t| clean_title(t, &pkg_id))
        .unwrap_or_else(|| derive_title(repo_name, &pkg_id));
    let existing = is_installed(&pkg_id);
    let prior_fresh_only = versions::protected_update(&pkg_id);
    if let Err(err) = versions::guard_update(existing || replace, prior_fresh_only, false) {
        return failed(err);
    }
    if !replace && existing {
        return failed("Application already installed; use Update".into());
    }

    progress(InstallStage::Checking);
    let release_policy = |asset: &ReleaseAsset, commit: Option<&str>| {
        if asset.policy.is_some() && commit.is_none() {
            return Err("Could not resolve the source for this install policy".into());
        }
        versions::fresh_only(&pkg_id, asset)
    };
    let (asset, mut commit, fresh_only) = if let Some(version) = selected {
        if version.repo != repo || version.asset.digest.is_none() {
            return failed("Version no longer matches this repository".into());
        }
        match versions::resolve_ref(&repo, "tags", &version.tag) {
            Ok(commit) if commit == version.commit => match release_policy(&version.asset, Some(&commit)) {
                Ok(fresh_only) => (Some(version.asset.clone()), Some(commit), fresh_only),
                Err(e) => return failed(e),
            },
            Ok(_) => return failed("Release tag moved; browse versions again".into()),
            Err(e) => return failed(e),
        }
    } else {
        let url = format!("https://api.github.com/repos/{repo}/releases?per_page={}", versions::VERSION_LIMIT);
        let resp = match http_get_follow(&url, &[("User-Agent", "VioletOS"), ("Accept", "application/vnd.github+json")]) {
            Ok(resp) => resp,
            Err(e) => return failed(e),
        };
        match resp.status {
            200 => {}
            403 | 429 => return failed("GitHub rate limit reached".into()),
            404 => return failed("Repository not found on GitHub".into()),
            status => return failed(format!("GitHub returned HTTP {status}")),
        }
        let receipt = if existing || replace { versions::load_receipt(&pkg_id) } else { None };
        let installed_tag = receipt.as_ref()
            .filter(|r| r.repo == repo && !matches!(r.version.as_str(), "Source" | "Release"))
            .map(|r| r.version.as_str());
        match select_release_asset(&resp.body, &pkg_id, TargetArch::current(), existing || replace, installed_tag, |asset| {
            let commit = asset.tag.as_deref().and_then(|tag| versions::resolve_ref(&repo, "tags", tag).ok());
            let fresh_only = release_policy(asset, commit.as_deref())?;
            Ok((commit, fresh_only))
        }) {
            Ok(Some((asset, (commit, fresh_only)))) => (Some(asset), commit, fresh_only),
            Ok(None) => (None, None, false),
            Err(e) => return failed(e),
        }
    };

    let (version, verified) = asset.as_ref().map_or(("Source".to_string(), false), |a| {
        (a.tag.clone().unwrap_or_else(|| "Release".into()), a.digest.is_some())
    });
    if let Err(e) = versions::guard_update(existing || replace, prior_fresh_only, fresh_only) {
        return failed(e);
    }

    let mut title = default_title;
    let outcome = match asset {
        Some(ref asset) if asset.kind == AssetKind::Vbdl => {
            if let Err(e) = ensure_install_consent() { return failed(e); }
            if fresh_only {
                if let Err(e) = versions::persist_update_guard(&pkg_id) { return failed(e); }
            }
            progress(InstallStage::Downloading);
            let (status, content_len, mut stream) = match violet::http::get_stream_follow(
                &asset.url,
                &[("Accept", "application/octet-stream"), ("User-Agent", "VioletOS")],
                &[("User-Agent", "VioletOS")], MAX_REDIRECTS,
            ) {
                Ok(r) => r,
                Err(e) => return failed(format!("Network error: {e}")),
            };
            if status != 200 { return failed(format!("Download returned HTTP {status}")); }
            let result = stream_vbdl_with_ops(
                &mut stream, content_len, Some(asset), &pkg_id, &title,
                &mut |chunk| fs::write(BUNDLE_CHUNK_FILE, chunk).map_err(|e| format!("Chunk staging failed: {e}")),
                &mut |cmd| violet::sys(cmd),
                &mut || versions::begin_receipt(&pkg_id),
                &progress,
            );
            let _ = fs::remove_file(BUNDLE_CHUNK_FILE);
            result
        }
        _ => {
            let payload = match asset {
                Some(ref asset) => {
                    progress(InstallStage::Downloading);
                    let resp = match http_get_follow(&asset.url, &[("Accept", "application/octet-stream"), ("User-Agent", "VioletOS")]) {
                        Ok(r) => r,
                        Err(e) => return failed(e),
                    };
                    if resp.status != 200 { return failed(format!("Download returned HTTP {}", resp.status)); }
                    if let Err(e) = versions::verify_asset(asset, resp.body.len() as u64, &sha256_hex(&resp.body)) { return failed(e); }
                    if let Err(e) = verify_elf(&resp.body, TargetArch::current()) { return failed(e.into()); }
                    resp.body
                }
                None => match try_python_fallback(&repo, preferred_branch, &title, &progress) {
                    PreparedPayload::Ready { bytes, title: name, commit: source } => {
                        title = name;
                        commit = source;
                        bytes
                    }
                    PreparedPayload::NoRelease => return InstallOutcome::NoRelease {
                        key: key.to_string(), repo, reason: "No release binary yet".into(),
                    },
                    PreparedPayload::Error(message) => return failed(message),
                },
            };
            progress(InstallStage::Installing);
            install_payload(&pkg_id, &title, &payload, replace, fresh_only)
        }
    };
    match outcome {
        Ok((digest, bytes)) => {
            if !fresh_only && !existing && !replace { versions::clear_update_guard(&pkg_id); }
            let receipt_saved = versions::save_receipt(&pkg_id, &versions::Receipt {
                repo, version, commit, digest, bytes, verified, fresh_only,
            });
            InstallOutcome::Ok { key: key.to_string(), pkg_id, receipt_saved }
        }
        Err(message) => failed(message),
    }
}

fn install_payload(pkg_id: &str, title: &str, payload: &[u8], replace: bool, fresh_only: bool) -> Result<(String, u64), String> {
    ensure_install_consent()?;
    if fresh_only { versions::persist_update_guard(pkg_id)?; }
    let digest = sha256_hex(payload);
    let staged_path = format!("/tmp/get-{digest}");
    if let Err(e) = fs::write(&staged_path, payload) {
        let _ = fs::remove_file(&staged_path);
        return Err(format!("Staging failed: {e}"));
    }
    if let Err(error) = versions::begin_receipt(pkg_id) {
        let _ = fs::remove_file(&staged_path);
        return Err(error);
    }
    let cmd = if replace {
        format!("install-app .update {pkg_id} {digest} {title}")
    } else {
        format!("install-app {pkg_id} {digest} {title}")
    };
    let result = violet::sys(&cmd);
    let _ = fs::remove_file(&staged_path);
    if result.trim() == "ok" { Ok((digest, payload.len() as u64)) } else { Err(format_install_error(&result)) }
}

pub fn install_from_github(
    key: &str,
    repo: &str,
    preferred_pkg_id: Option<&str>,
    preferred_title: Option<&str>,
    preferred_branch: Option<&str>,
    progress: impl Fn(InstallStage),
) -> InstallOutcome {
    install_or_update_from_github(
        key,
        repo,
        preferred_pkg_id,
        preferred_title,
        preferred_branch,
        false,
        None,
        progress,
    )
}

pub fn update_from_github(
    key: &str,
    repo: &str,
    preferred_pkg_id: Option<&str>,
    preferred_title: Option<&str>,
    preferred_branch: Option<&str>,
    progress: impl Fn(InstallStage),
) -> InstallOutcome {
    install_or_update_from_github(
        key,
        repo,
        preferred_pkg_id,
        preferred_title,
        preferred_branch,
        true,
        None,
        progress,
    )
}

pub fn uninstall_app(key: &str, pkg_id: &str) -> InstallOutcome {
    let _guard = INSTALL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if let Err(message) = ensure_install_consent() {
        return InstallOutcome::Error {
            key: key.to_string(),
            message,
        };
    }
    let result = violet::sys(&format!("install-app .remove {pkg_id}"));
    if result.trim() == "ok" {
        versions::remove_receipt(pkg_id);
        InstallOutcome::Uninstalled {
            key: key.to_string(),
            pkg_id: pkg_id.to_string(),
        }
    } else {
        InstallOutcome::Error {
            key: key.to_string(),
            message: format_install_error(&result),
        }
    }
}

pub fn spawn_versions(tx: Sender<WorkerMsg>, key: String, repo: String, pkg: String) {
    std::thread::spawn(move || {
        let result = versions::fetch_versions(&repo, &pkg);
        let _ = tx.send(WorkerMsg::Versions { key, result });
    });
}

pub fn spawn_version_install(
    tx: Sender<WorkerMsg>, key: String, pkg: String, title: String, replace: bool, version: versions::Version,
) {
    std::thread::spawn(move || {
        let outcome = install_or_update_from_github(
            &key, &version.repo, Some(&pkg), Some(&title), None, replace, Some(&version),
            |stage| { let _ = tx.send(WorkerMsg::InstallProgress { key: key.clone(), stage }); },
        );
        let _ = tx.send(WorkerMsg::InstallDone(outcome));
    });
}

pub fn spawn_install(
    tx: Sender<WorkerMsg>,
    key: String,
    repo: String,
    preferred_pkg_id: Option<String>,
    preferred_title: Option<String>,
    preferred_branch: Option<String>,
) {
    std::thread::spawn(move || {
        let outcome = install_from_github(
            &key,
            &repo,
            preferred_pkg_id.as_deref(),
            preferred_title.as_deref(),
            preferred_branch.as_deref(),
            |stage| {
                let _ = tx.send(WorkerMsg::InstallProgress {
                    key: key.clone(),
                    stage,
                });
            },
        );
        let _ = tx.send(WorkerMsg::InstallDone(outcome));
    });
}

pub fn spawn_update(
    tx: Sender<WorkerMsg>,
    key: String,
    repo: String,
    preferred_pkg_id: Option<String>,
    preferred_title: Option<String>,
    preferred_branch: Option<String>,
) {
    std::thread::spawn(move || {
        let outcome = update_from_github(
            &key,
            &repo,
            preferred_pkg_id.as_deref(),
            preferred_title.as_deref(),
            preferred_branch.as_deref(),
            |stage| {
                let _ = tx.send(WorkerMsg::InstallProgress {
                    key: key.clone(),
                    stage,
                });
            },
        );
        let _ = tx.send(WorkerMsg::InstallDone(outcome));
    });
}

pub fn spawn_uninstall(tx: Sender<WorkerMsg>, key: String, pkg_id: String) {
    std::thread::spawn(move || {
        let outcome = uninstall_app(&key, &pkg_id);
        let _ = tx.send(WorkerMsg::InstallDone(outcome));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_elf(class: u8, machine: u16, extra: &[u8]) -> Vec<u8> {
        let mut buf = vec![0u8; 64 + extra.len()];
        buf[..4].copy_from_slice(b"\x7fELF");
        buf[4] = class;
        buf[5] = 1; // ELFDATA2LSB
        buf[6] = 1; // EV_CURRENT
        buf[16..18].copy_from_slice(&3u16.to_le_bytes()); // ET_DYN
        buf[18..20].copy_from_slice(&machine.to_le_bytes());
        buf[64..].copy_from_slice(extra);
        buf
    }

    #[test]
    fn normalizes_github_urls_and_rejects_bad_paths() {
        assert_eq!(normalize_repo("owner/repo"), Some("owner/repo".into()));
        assert_eq!(normalize_repo("github.com/owner/repo/"), Some("owner/repo".into()));
        assert_eq!(normalize_repo("https://github.com/owner/repo.git/"), Some("owner/repo".into()));
        assert_eq!(normalize_repo("http://www.github.com/owner/repo.git"), Some("owner/repo".into()));
        assert_eq!(normalize_repo("https://GITHUB.COM/WonderDawg/violetos-kino/"), Some("WonderDawg/violetos-kino".into()));
        assert_eq!(normalize_repo("onlyowner"), None);
        assert_eq!(normalize_repo("a/b/c"), None);
        assert_eq!(normalize_repo("../repo"), None);
        assert_eq!(normalize_repo("owner/bad repo"), None);
    }

    #[test]
    fn derives_valid_package_ids_and_rejects_reserved_names() {
        assert_eq!(derive_pkg_id("wonderdawg/violetos-hypernova", "violetos-hypernova").as_deref(), Some("hypernova"));
        assert_eq!(derive_pkg_id("nskpaun/skybreak-arena", "skybreak-arena").as_deref(), Some("skybreak"));
        assert_eq!(derive_pkg_id("nskpaun/violet-app-store", "violet-app-store").as_deref(), Some("app-store"));
        assert_eq!(derive_pkg_id("nskpaun/wifispeed", "wifispeed").as_deref(), Some("wifispeed"));
        assert_eq!(derive_pkg_id("user/violetos-superlongname123", "violetos-superlongname123").as_deref(), Some("superlongnam"));
        assert_eq!(derive_pkg_id("x/store", "store"), None);
        assert_eq!(derive_pkg_id("x/python", "python"), None);
        assert_eq!(derive_pkg_id("x/agent", "agent"), None);
    }

    #[test]
    fn invalid_listings_do_not_hide_a_valid_neighbor() {
        let rows = r#"[
            {"full_name":"missing-owner"},
            {"full_name":"demo/a/b","name":"a"},
            {"full_name":"demo/notes","owner":{"login":"someone-else"}},
            {"full_name":"demo/notes","name":"different"},
            {"full_name":"demo/notes","name":123},
            {"full_name":"demo/clock","name":"clock"}
        ]"#;
        let search = format!(r#"{{"items":{rows}}}"#);
        for repos in [parse_search_json(search.as_bytes()).unwrap(), decode_cache(rows)] {
            assert_eq!(repos.len(), 1);
            assert_eq!(repos[0].full_name, "demo/clock");
        }
        assert!(decode_cache(r#"[{"full_name":"demo/clock","pkg_id":"other"}]"#).is_empty());
    }

    #[test]
    fn invalid_release_entries_do_not_mask_an_installable_asset() {
        let releases = br#"[
            {"assets":[
                {"name":"clock-aarch64.vbdl","size":1.5,"browser_download_url":"https://example.com/bad.vbdl"},
                {"name":"clock-aarch64.elf","size":120,"browser_download_url":"missing-scheme"},
                {"name":"clock-aarch64.elf","size":120,"browser_download_url":"https://example.com/bad\nlink"},
                {"name":"clock-aarch64.elf","size":120,"browser_download_url":"https:///empty-host"}
            ]},
            {"assets":[{"name":"clock.elf","size":256,"browser_download_url":"https://example.com/clock.elf"}]}
        ]"#;
        let asset = pick_release_asset(releases, "clock", TargetArch::Aarch64).unwrap().unwrap();
        assert_eq!(asset.url, "https://example.com/clock.elf");
    }

    #[test]
    fn incomplete_or_trailing_metadata_is_rejected() {
        for bad in [b"{".as_slice(), br#"{"items":[]} extra"#] {
            assert!(parse_search_json(bad).is_err());
        }
        assert!(pick_release_asset(b"[]oops", "clock", TargetArch::Aarch64).is_err());
    }

    #[test]
    fn malformed_release_digest_never_selects_an_older_candidate() {
        let digest = "a".repeat(64);
        let releases = format!(r#"[
            {{"tag_name":"v3","assets":[{{"name":"clock-aarch64.elf","size":120,"browser_download_url":"https://example.com/v3.elf","digest":"sha256:invalid"}}]}},
            {{"tag_name":"v2","assets":[{{"name":"clock-aarch64.elf","size":120,"browser_download_url":"https://example.com/v2.elf"}}]}},
            {{"tag_name":"v1","assets":[{{"name":"clock-aarch64.elf","size":120,"browser_download_url":"https://example.com/v1.elf","digest":"sha256:{digest}"}}]}}
        ]"#);
        assert!(pick_release_asset(releases.as_bytes(), "clock", TargetArch::Aarch64).unwrap_err().contains("Could not verify release"));
        let verified = format!(r#"[{{"tag_name":"v1","assets":[{{"name":"clock-aarch64.elf","size":120,"browser_download_url":"https://example.com/v1.elf","digest":"sha256:{digest}"}}]}}]"#);
        let selected = pick_release_asset(verified.as_bytes(), "clock", TargetArch::Aarch64).unwrap().unwrap();
        let only_bad = br#"[{"tag_name":"v3","assets":[{"name":"clock.elf","size":120,"browser_download_url":"https://example.com/v3.elf","digest":"sha256:invalid"}]}]"#;
        assert!(pick_release_asset(only_bad, "clock", TargetArch::Aarch64).is_err(), "invalid releases cannot enable source fallback");
        // A real artifact mismatch is terminal after selection and is not a
        // reason to fall through to another release.
        assert!(versions::verify_asset(&selected, 120, &"b".repeat(64)).is_err());
    }

    #[test]
    fn parses_github_search_json_with_escapes_and_nested_owner() {
        let sample = br#"{
            "total_count": 2,
            "items": [
                {
                    "full_name": "wonderdawg/violetos-kino",
                    "name": "violetos-kino",
                    "owner": {"login": "wonderdawg"},
                    "description": "Cinema & \"video\" player\nfor VioletOS",
                    "stargazers_count": 42,
                    "default_branch": "main",
                    "topics": ["violetos", "video"]
                },
                {
                    "full_name": "nskpaun/wifispeed",
                    "name": "wifispeed",
                    "owner": {"login": "nskpaun"},
                    "description": null,
                    "stargazers_count": 7,
                    "default_branch": "master",
                    "topics": ["violetos"]
                }
            ]
        }"#;
        let repos = parse_search_json(sample).unwrap();
        assert_eq!(repos.len(), 2);
        assert_eq!(repos[0].pkg_id, "kino");
        assert_eq!(repos[0].owner, "wonderdawg");
        assert_eq!(repos[0].stars, 42);
        assert_eq!(repos[0].kind, RepoKind::Media);
        assert_eq!(repos[0].description, "Cinema & \"video\" player\nfor VioletOS");
        assert_eq!(repos[1].pkg_id, "wifispeed");
        assert_eq!(repos[1].kind, RepoKind::Tools);
        assert_eq!(repos[1].default_branch, "master");
    }

    #[test]
    fn picks_release_asset_for_target_architecture_and_size_limit() {
        let releases = br#"[
            {
                "tag_name": "v0.1.0",
                "assets": [
                    {"name": "app-notes.txt", "browser_download_url": "https://example.com/notes.txt", "size": 100},
                    {"name": "kino-x86_64.elf", "browser_download_url": "https://example.com/x86.elf", "size": 500000},
                    {"name": "kino-too-big-aarch64.elf", "browser_download_url": "https://example.com/big.elf", "size": 9000000},
                    {"name": "kino-armv7.elf", "browser_download_url": "https://example.com/arm32.elf", "size": 900000},
                    {"name": "kino-violet-aarch64.elf", "browser_download_url": "https://example.com/arm64.elf", "size": 5561394}
                ]
            }
        ]"#;
        let a64 = pick_release_asset(releases, "kino", TargetArch::Aarch64).unwrap().unwrap();
        assert_eq!(a64.name, "kino-violet-aarch64.elf");
        let a32 = pick_release_asset(releases, "kino", TargetArch::Armv7).unwrap().unwrap();
        assert_eq!(a32.name, "kino-armv7.elf");
        let empty = pick_release_asset(b"[]", "kino", TargetArch::Aarch64).unwrap();
        assert!(empty.is_none());
    }

    #[test]
    fn verifies_sha256_against_nist_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[test]
    fn verifies_elf_architecture_and_rejects_bad_binaries() {
        let arm64 = fake_elf(2, 183, b"caps: net\n\x0a\x00VMF1");
        let arm32 = fake_elf(1, 40, b"");
        assert!(verify_elf(&arm64, TargetArch::Aarch64).is_ok());
        assert!(verify_elf(&arm64, TargetArch::Armv7).is_err());
        assert!(verify_elf(&arm32, TargetArch::Armv7).is_ok());
        assert!(verify_elf(&arm32, TargetArch::Aarch64).is_err());
        assert!(verify_elf(b"not an elf", TargetArch::Aarch64).is_err());
        let mut big_endian = arm64.clone();
        big_endian[5] = 2;
        assert!(verify_elf(&big_endian, TargetArch::Aarch64).is_err());
        let oversized = vec![0u8; MAX_ELF_BYTES + 1];
        assert!(verify_elf(&oversized, TargetArch::Aarch64).is_err());
    }

    #[test]
    fn cache_round_trips_remote_repos() {
        let repos = vec![RemoteRepo {
            full_name: "wonderdawg/violetos-afterglow".into(),
            name: "violetos-afterglow".into(),
            owner: "wonderdawg".into(),
            description: "Streaming \"TV\" app".into(),
            stars: 15,
            topics: vec!["violetos".into()],
            default_branch: "main".into(),
            pkg_id: "afterglow".into(),
            title: "Afterglow".into(),
            kind: RepoKind::Media,
        }];
        let encoded = encode_cache(&repos);
        let decoded = decode_cache(&encoded);
        assert_eq!(decoded.len(), 1);
        assert_eq!(decoded[0].full_name, repos[0].full_name);
        assert_eq!(decoded[0].pkg_id, "afterglow");
        assert_eq!(decoded[0].kind, RepoKind::Media);
        assert_eq!(decoded[0].stars, 15);
        assert_eq!(decoded[0].description, repos[0].description);
    }

    #[test]
    fn formats_install_errors_concisely() {
        assert_eq!(
            format_install_error("error remove existing version first\n"),
            "Remove existing version in Settings first"
        );
        assert_eq!(format_install_error("error bad download digest"), "bad download digest");
        assert_eq!(format_install_error(""), "Install failed");
    }

    #[test]
    fn wraps_and_unwraps_vmf1_trailer() {
        let program = b"#!/bin/python3\nprint('hi')\n";
        let manifest = "\n  caps: net  \n\n  tmp: .foo  \n";
        let wrapped = wrap_vmf1(program, manifest).unwrap();
        assert!(wrapped.starts_with(program));
        assert!(wrapped.ends_with(b"VMF1"));
        let head = wrapped.strip_suffix(b"VMF1").unwrap();
        let (body_plus, len_bytes) = head.split_at(head.len() - 2);
        let len = u16::from_le_bytes([len_bytes[0], len_bytes[1]]) as usize;
        assert_eq!(len, "caps: net\ntmp: .foo\n".len());
        let (prog_out, mf_out) = body_plus.split_at(body_plus.len() - len);
        assert_eq!(prog_out, program);
        assert_eq!(std::str::from_utf8(mf_out).unwrap(), "caps: net\ntmp: .foo\n");

        let huge = "a".repeat(u16::MAX as usize + 1);
        assert!(wrap_vmf1(program, &huge).is_none());
    }

    #[test]
    fn prepares_python_programs_and_rejects_bad_inputs() {
        let valid = b"#!/bin/python3\nprint(1)\n";
        assert_eq!(prepare_python_program(valid, None).as_deref(), Some(valid.as_slice()));

        let env_py = b"#!/usr/bin/env python3\nprint(2)\n";
        let norm = prepare_python_program(env_py, None).unwrap();
        assert_eq!(norm, b"#!/bin/python3\nprint(2)\n");

        let with_mf = prepare_python_program(env_py, Some("  caps: net \n\n")).unwrap();
        let expected_mf = b"#!/bin/python3\nprint(2)\ncaps: net\n\x0a\x00VMF1";
        assert_eq!(with_mf, expected_mf);

        let blank_mf = prepare_python_program(valid, Some("  \n \n")).unwrap();
        assert_eq!(blank_mf, valid);

        assert!(prepare_python_program(b"", None).is_none());
        assert!(prepare_python_program(b"<html><body>404 Not Found</body></html>", None).is_none());
        assert!(prepare_python_program(b"404: Not Found", None).is_none());
        assert!(prepare_python_program(&[0xff, 0xfe, 0x00], None).is_none());
        let oversized = vec![b'a'; MAX_ELF_BYTES + 1];
        assert!(prepare_python_program(&oversized, None).is_none());
    }

    #[test]
    fn classifies_marble_run_as_game() {
        assert_eq!(
            classify_kind("marble-run", "marble-run", "Marble Circuit game", &["violetos".into()]),
            RepoKind::Games
        );
        assert_eq!(
            classify_kind("wifispeed", "wifispeed", "Wi-Fi speed test", &["violetos".into()]),
            RepoKind::Tools
        );
        assert_eq!(
            classify_kind("sketch", "sketch", "Pixel drawing pad", &["violetos".into()]),
            RepoKind::Media
        );
    }

    fn make_vbdl_header_blob(total_size: usize) -> Vec<u8> {
        let mut data = vec![0xabu8; total_size];
        data[..8].copy_from_slice(VBDL_MAGIC);
        let mut put_u32 = |off: usize, val: u32| {
            data[off..off + 4].copy_from_slice(&val.to_le_bytes());
        };
        put_u32(8, VBDL_VERSION);
        put_u32(12, 0); // flags
        put_u32(16, 1); // entry_count
        put_u32(20, 64); // index_offset
        put_u32(24, 32); // index_len
        put_u32(28, 0); // manifest_offset
        put_u32(32, 0); // manifest_len
        put_u32(36, 96); // entry_path_offset
        put_u32(40, 8); // entry_path_len
        put_u32(44, total_size as u32);
        data
    }

    #[test]
    fn picks_vbdl_bundle_over_elf_and_allows_512_mib_size_limit() {
        let releases = br#"[
            {
                "tag_name": "v1.0.0",
                "assets": [
                    {"name": "ladybird-x86_64.vbdl", "browser_download_url": "https://example.com/x86.vbdl", "size": 30000000},
                    {"name": "ladybird-aarch64.elf", "browser_download_url": "https://example.com/app.elf", "size": 3000000},
                    {"name": "ladybird-aarch64.vbdl", "browser_download_url": "https://example.com/app.vbdl", "size": 26100000},
                    {"name": "ladybird-too-big.vbdl", "browser_download_url": "https://example.com/huge.vbdl", "size": 600000000}
                ]
            }
        ]"#;
        let asset = pick_release_asset(releases, "ladybird", TargetArch::Aarch64).unwrap().unwrap();
        assert_eq!(asset.name, "ladybird-aarch64.vbdl");
        assert_eq!(asset.kind, AssetKind::Vbdl);
        assert_eq!(asset.size, 26_100_000);
        // On armv7, aarch64 assets are skipped, and >512 MiB asset is also rejected.
        assert!(pick_release_asset(releases, "ladybird", TargetArch::Armv7).unwrap().is_none());
    }

    #[test]
    fn streaming_sha256_and_vbdl_chunk_upload_verify_and_abort_cleanly() {
        let mut h = Sha256::new();
        h.update(b"abcdbcdecdef");
        h.update(b"defgefghfghighijhijk");
        h.update(b"ijkljklmklmnlmnomnopnopq");
        assert_eq!(
            h.finish_hex(),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );

        let bundle = make_vbdl_header_blob(BUNDLE_CHUNK_BYTES + 123);
        let expected_sha = sha256_hex(&bundle);
        assert!(verify_vbdl_header(&bundle).is_ok());

        let mut staged = Vec::new();
        let mut cmds = Vec::new();
        let stages = std::cell::RefCell::new(Vec::new());
        let mut cursor = std::io::Cursor::new(&bundle);
        let res = stream_vbdl_with_ops(
            &mut cursor,
            Some(bundle.len() as u64),
            None,
            "ladybird",
            "Browser",
            &mut |chunk| {
                staged.extend_from_slice(chunk);
                Ok(())
            },
            &mut |cmd| {
                cmds.push(cmd.to_string());
                "ok\n".into()
            },
            &mut || Ok(()),
            &|st| stages.borrow_mut().push(st),
        );
        assert!(res.is_ok(), "{res:?}");
        assert_eq!(staged, bundle);
        assert_eq!(
            cmds,
            vec![
                "install-app .bundle-chunk ladybird 0 Browser".to_string(),
                format!("install-app .bundle-chunk ladybird {BUNDLE_CHUNK_BYTES} Browser"),
                format!("install-app .bundle-end ladybird {} {expected_sha}", bundle.len()),
            ]
        );
        assert_eq!(*stages.borrow(), vec![InstallStage::Installing]);

        // Truncated download relative to header triggers .bundle-abort.
        let mut truncated = std::io::Cursor::new(&bundle[..BUNDLE_CHUNK_BYTES + 10]);
        let mut abort_cmds = Vec::new();
        let err = stream_vbdl_with_ops(
            &mut truncated,
            None,
            None,
            "ladybird",
            "Browser",
            &mut |_| Ok(()),
            &mut |cmd| {
                abort_cmds.push(cmd.to_string());
                "ok\n".into()
            },
            &mut || Ok(()),
            &|_| {},
        )
        .unwrap_err();
        assert_eq!(err, "Bundle download truncated");
        assert_eq!(abort_cmds.last().map(String::as_str), Some("install-app .bundle-abort ladybird"));

        // Non-VBDL header is rejected on the first chunk before issuing .bundle-chunk.
        let mut bad_cmds = Vec::new();
        let mut bad_cur = std::io::Cursor::new(b"<html>not a bundle</html>");
        assert!(stream_vbdl_with_ops(
            &mut bad_cur,
            None,
            None,
            "ladybird",
            "Browser",
            &mut |_| Ok(()),
            &mut |cmd| {
                bad_cmds.push(cmd.to_string());
                "ok\n".into()
            },
            &mut || Ok(()),
            &|_| {},
        )
        .is_err());
        assert!(bad_cmds.is_empty());
    }
    #[test]
    fn stream_commit_requires_the_durable_pending_marker() {
        let bundle = make_vbdl_header_blob(BUNDLE_CHUNK_BYTES + 123);
        let mut commands = Vec::new();
        let mut reader = std::io::Cursor::new(&bundle);
        let error = stream_vbdl_with_ops(
            &mut reader, Some(bundle.len() as u64), None, "example", "Example",
            &mut |_| Ok(()),
            &mut |cmd| { commands.push(cmd.to_string()); "ok".into() },
            &mut || Err("pending marker could not be stored".into()),
            &|_| {},
        ).unwrap_err();
        assert_eq!(error, "pending marker could not be stored");
        assert_eq!(commands.last().unwrap(), "install-app .bundle-abort example");
        assert!(!commands.iter().any(|cmd| cmd.starts_with("install-app .bundle-end")));
    }

    #[test]
    fn published_digest_is_checked_before_large_bundle_commit() {
        let bundle = make_vbdl_header_blob(25 * 1024 * 1024 + 123);
        let expected = sha256_hex(&bundle);
        let mut asset = ReleaseAsset {
            name: "example-aarch64.vbdl".into(), url: "https://example.com/app.vbdl".into(),
            size: bundle.len() as u64, kind: AssetKind::Vbdl, tag: Some("v1".into()), digest: Some(expected.clone()), policy: None,
        };
        let mut cmds = Vec::new();
        let bytes = std::cell::Cell::new(0);
        let commits = std::cell::Cell::new(0);
        let mut reader = std::io::Cursor::new(&bundle);
        let success = stream_vbdl_with_ops(
            &mut reader, Some(bundle.len() as u64), Some(&asset), "example", "Example",
            &mut |chunk| { bytes.set(bytes.get() + chunk.len()); Ok(()) },
            &mut |cmd| { cmds.push(cmd.to_string()); "ok".into() }, &mut || { commits.set(commits.get() + 1); Ok(()) }, &|_| {},
        );
        assert_eq!(commits.get(), 1);
        assert_eq!(success.unwrap(), (expected.clone(), bundle.len() as u64));
        assert_eq!(bytes.get(), bundle.len());
        assert_eq!(cmds.last().unwrap(), &format!("install-app .bundle-end example {} {expected}", bundle.len()));

        asset.digest = Some("0".repeat(64));
        let mut reader = std::io::Cursor::new(&bundle);
        cmds.clear();
        let failure = stream_vbdl_with_ops(
            &mut reader, None, Some(&asset), "example", "Example",
            &mut |_| Ok(()), &mut |cmd| { cmds.push(cmd.to_string()); "ok".into() }, &mut || { commits.set(commits.get() + 1); Ok(()) }, &|_| {},
        ).unwrap_err();
        assert_eq!(commits.get(), 1);
        assert_eq!(failure, "Release checksum mismatch");
        assert_eq!(cmds.last().unwrap(), "install-app .bundle-abort example");
        assert!(!cmds.iter().any(|cmd| cmd.starts_with("install-app .bundle-end")));
    }

}
