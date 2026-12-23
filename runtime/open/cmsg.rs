//! Linux `struct cmsghdr` codec for `SOL_SOCKET` / `SCM_RIGHTS` FD passing.
//!
//! Handles both 64-bit (AArch64: 16-byte header, 8-byte alignment, 64-bit
//! `cmsg_len`) and 32-bit (AArch32: 12-byte header, 4-byte alignment, 32-bit
//! `cmsg_len`) ABIs. Pure: unit-tested on the host.
use alloc::vec::Vec;

pub const SOL_SOCKET: u32 = 1;
pub const SCM_RIGHTS: u32 = 1;
pub const SCM_MAX_FD: usize = 253;

pub const EINVAL: i32 = -22;
pub const EOPNOTSUPP: i32 = -95;

#[inline]
pub const fn header_len(word_bytes: usize) -> usize {
    word_bytes + 8
}

#[inline]
pub const fn align_up(len: usize, word_bytes: usize) -> usize {
    let mask = word_bytes - 1;
    (len + mask) & !mask
}

/// Parse all `SCM_RIGHTS` file descriptors from a `msg_control` byte buffer.
pub fn decode_rights(word_bytes: usize, control: &[u8]) -> Result<Vec<i32>, i32> {
    let hdr = header_len(word_bytes);
    let mut fds = Vec::new();
    let mut pos = 0usize;
    while pos + hdr <= control.len() {
        let cmsg_len = if word_bytes == 8 {
            u64::from_le_bytes(control[pos..pos + 8].try_into().unwrap()) as usize
        } else {
            u32::from_le_bytes(control[pos..pos + 4].try_into().unwrap()) as usize
        };
        let level = u32::from_le_bytes(control[pos + word_bytes..pos + word_bytes + 4].try_into().unwrap());
        let kind = u32::from_le_bytes(control[pos + word_bytes + 4..pos + word_bytes + 8].try_into().unwrap());
        if cmsg_len < hdr || cmsg_len > control.len() - pos {
            return Err(EINVAL);
        }
        if level != SOL_SOCKET || kind != SCM_RIGHTS {
            return Err(EOPNOTSUPP);
        }
        let payload = &control[pos + hdr..pos + cmsg_len];
        if payload.len() % 4 != 0 || fds.len() + payload.len() / 4 > SCM_MAX_FD {
            return Err(EINVAL);
        }
        for raw in payload.chunks_exact(4) {
            fds.push(i32::from_le_bytes(raw.try_into().unwrap()));
        }
        let step = align_up(cmsg_len, word_bytes);
        if step == 0 {
            break;
        }
        pos = pos.saturating_add(step);
    }
    Ok(fds)
}

/// Maximum number of FDs that fit into a `msg_control` buffer of `capacity` bytes.
pub fn max_fds(word_bytes: usize, capacity: usize) -> usize {
    let hdr = header_len(word_bytes);
    capacity.saturating_sub(hdr) / 4
}

/// Encode `fds` as a single `SOL_SOCKET` / `SCM_RIGHTS` control message.
/// Returns the encoded bytes (empty if `fds` is empty).
pub fn encode_rights(word_bytes: usize, fds: &[i32]) -> Vec<u8> {
    if fds.is_empty() {
        return Vec::new();
    }
    let hdr = header_len(word_bytes);
    let cmsg_len = hdr + fds.len() * 4;
    let padded = align_up(cmsg_len, word_bytes);
    let mut out = alloc::vec![0u8; padded];
    if word_bytes == 8 {
        out[..8].copy_from_slice(&(cmsg_len as u64).to_le_bytes());
    } else {
        out[..4].copy_from_slice(&(cmsg_len as u32).to_le_bytes());
    }
    out[word_bytes..word_bytes + 4].copy_from_slice(&SOL_SOCKET.to_le_bytes());
    out[word_bytes + 4..word_bytes + 8].copy_from_slice(&SCM_RIGHTS.to_le_bytes());
    for (k, &fd) in fds.iter().enumerate() {
        let at = hdr + k * 4;
        out[at..at + 4].copy_from_slice(&fd.to_le_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_aarch64_and_aarch32() {
        for word in [4usize, 8usize] {
            let encoded = encode_rights(word, &[3, 7, 11]);
            assert_eq!(encoded.len() % word, 0);
            assert_eq!(decode_rights(word, &encoded), Ok(alloc::vec![3, 7, 11]));
            assert_eq!(max_fds(word, encoded.len()), if word == 8 { 4 } else { 3 });
        }
    }

    #[test]
    fn rejects_bad_level_and_truncated_header() {
        let mut buf = encode_rights(8, &[5]);
        buf[8..12].copy_from_slice(&99u32.to_le_bytes());
        assert_eq!(decode_rights(8, &buf), Err(EOPNOTSUPP));
        let mut short = encode_rights(8, &[5]);
        short[..8].copy_from_slice(&8u64.to_le_bytes());
        assert_eq!(decode_rights(8, &short), Err(EINVAL));
    }

    #[test]
    fn unpadded_exact_capacity_still_decodes() {
        for word in [4usize, 8usize] {
            for cap in 0..=64usize {
                let fds: Vec<i32> = (0..max_fds(word, cap) as i32).collect();
                let encoded = encode_rights(word, &fds);
                let len = encoded.len().min(cap);
                assert_eq!(decode_rights(word, &encoded[..len]), Ok(fds));
            }
        }
    }
}
