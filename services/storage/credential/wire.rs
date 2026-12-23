// SPDX-License-Identifier: AGPL-3.0-only
//! Candidate narrow Storage VFS operations using the shipped wire codec.
//! Models the File Bridge allowlist without altering the installed system.

use super::{binding::{Binding, Refusal, Result, SLOT_MAX}, Origin, OWNER_MAX, KEY_BYTES, SEALED_BYTES, proto, wipe};
pub const VAULT_WRAP: u32 = 0x40;
pub const VAULT_UNWRAP: u32 = 0x41;
pub const VAULT_LOCK: u32 = 0x42;
pub const VAULT_EPOCH: u32 = 0x43;
/// Runtime-only rewrap to a committed protected release.
pub const VAULT_REWRAP: u32 = 0x44;
pub const VAULT_VALIDATE: u32 = 0x45;
pub const REWRAP_BYTES: usize = 32 + SEALED_BYTES;
pub const MAX_REQUEST: usize = proto::HEAD + SLOT_END + REWRAP_BYTES;
pub const DIGEST_END: usize = 36;
pub const OWNER_END: usize = DIGEST_END + OWNER_MAX;
pub const SLOT_END: usize = OWNER_END + SLOT_MAX;

fn payload_size(op: u32) -> Option<usize> {
    match op {
        VAULT_WRAP => Some(KEY_BYTES),
        VAULT_UNWRAP | VAULT_VALIDATE => Some(SEALED_BYTES),
        VAULT_REWRAP => Some(REWRAP_BYTES),
        _ => None,
    }
}
pub fn encode_request(
    window: &mut [u8],
    epoch: u32,
    op: u32,
    binding: &Binding,
    value: &[u8],
) -> Result<usize> {
    if payload_size(op) != Some(value.len()) || epoch == 0 {
        return Err(Refusal::Invalid);
    }
    let mut buffer = [0u8; SLOT_END + REWRAP_BYTES];
    let data = &mut buffer[..SLOT_END + value.len()];
    data[0] = 1;
    data[1] = binding.origin() as u8;
    data[2] = binding.owner().len() as u8;
    data[3] = binding.slot().len() as u8;
    data[4..DIGEST_END].copy_from_slice(binding.digest());
    data[DIGEST_END..DIGEST_END + binding.owner().len()]
        .copy_from_slice(binding.owner().as_bytes());
    data[OWNER_END..OWNER_END + binding.slot().len()].copy_from_slice(binding.slot().as_bytes());
    data[SLOT_END..].copy_from_slice(value);
    let request = proto::Req {
        op,
        epoch,
        ..Default::default()
    };
    let result = proto::encode(window, &request, &[], &[], &[], &data).ok_or(Refusal::Invalid);
    wipe(data);
    result
}
pub fn encode_empty(window: &mut [u8], op: u32) -> Option<usize> {
    if !matches!(op, VAULT_LOCK | VAULT_EPOCH) { return None; }
    proto::encode(
        window,
        &proto::Req {
            op,
            ..Default::default()
        },
        &[],
        &[],
        &[],
        &[],
    )
}
pub struct Decoded<'a> {
    pub op: u32,
    pub epoch: u32,
    pub binding: Option<Binding>,
    pub value: &'a [u8],
}
pub fn decode(window: &[u8], len: usize) -> Result<Decoded<'_>> {
    let (req, parts) = proto::decode(window, len).ok_or(Refusal::Invalid)?;
    if parts[..3].iter().any(|(a, b)| a != b)
        || req.flags != 0
        || req.offset != 0
        || req.mode != 0
        || req.time != 0
        || window[38..40] != [0, 0]
    {
        return Err(Refusal::Invalid);
    }
    let data = &window[parts[3].0..parts[3].1];
    if matches!(req.op, VAULT_LOCK | VAULT_EPOCH) {
        if req.epoch != 0 || !data.is_empty() {
            return Err(Refusal::Invalid);
        }
        return Ok(Decoded {
            op: req.op,
            epoch: 0,
            binding: None,
            value: data,
        });
    }
    if req.epoch == 0
        || payload_size(req.op).is_none_or(|n| data.len() != SLOT_END + n)
        || data[0] != 1
    {
        return Err(Refusal::Invalid);
    }
    let owner_len = data[2] as usize;
    let slot_len = data[3] as usize;
    if owner_len == 0
        || owner_len > OWNER_MAX
        || slot_len == 0
        || slot_len > SLOT_MAX
        || data[DIGEST_END + owner_len..OWNER_END]
            .iter()
            .any(|b| *b != 0)
        || data[OWNER_END + slot_len..SLOT_END].iter().any(|b| *b != 0)
    {
        return Err(Refusal::Invalid);
    }
    let origin = Origin::from_wire(data[1]).ok_or(Refusal::Invalid)?;
    let owner = core::str::from_utf8(&data[DIGEST_END..DIGEST_END + owner_len])
        .map_err(|_| Refusal::Invalid)?;
    let slot = core::str::from_utf8(&data[OWNER_END..OWNER_END + slot_len])
        .map_err(|_| Refusal::Invalid)?;
    let binding = Binding::from_runtime(owner, &data[4..DIGEST_END], origin, slot)?;
    Ok(Decoded {
        op: req.op,
        epoch: req.epoch,
        binding: Some(binding),
        value: &data[SLOT_END..],
    })
}
/// Add only these exact relayed forms to File Bridge; never forward the
/// Display-only lock operation through the Runtime lane.
pub fn relay_allowed(window: &[u8], len: usize) -> bool {
    decode(window, len).is_ok_and(|r| matches!(r.op, VAULT_WRAP | VAULT_UNWRAP | VAULT_EPOCH | VAULT_REWRAP | VAULT_VALIDATE))
}
