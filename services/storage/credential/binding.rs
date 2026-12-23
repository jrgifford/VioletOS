// SPDX-License-Identifier: AGPL-3.0-only
//! The trusted caller boundary. These inputs must come from Open Runtime's
//! actual app record and current foreground/Display state, never the app.
use super::{Origin, OWNER_MAX};
pub const SLOT_MAX: usize = 32;

fn valid_name(text: &str, max: usize) -> bool {
    !text.is_empty()
        && text.len() <= max
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    Invalid,
    UntrustedApp,
    Unavailable,
    WrongCaller,
    Authentication,
}
pub type Result<T> = core::result::Result<T, Refusal>;

/// The authenticated program principal. The fields are private and constrained
/// before formatting a label. The digest is from App::digest, never app input.
#[derive(Clone, PartialEq, Eq)]
pub struct Binding {
    owner: [u8; OWNER_MAX],
    owner_len: u8,
    digest: [u8; 32],
    origin: Origin,
    slot: [u8; SLOT_MAX],
    slot_len: u8,
}
pub struct Label { bytes: [u8; 192], len: usize }
impl Label {
    pub fn as_bytes(&self)->&[u8]{&self.bytes[..self.len]}
    fn append(&mut self, bytes:&[u8]) {
        let end=self.len+bytes.len();
        self.bytes[self.len..end].copy_from_slice(bytes);
        self.len=end;
    }
}
impl Binding {
    pub fn from_runtime(owner: &str, digest: &[u8], origin: Origin, slot: &str) -> Result<Self> {
        if origin == Origin::Other || !valid_name(owner, OWNER_MAX) || !valid_name(slot, SLOT_MAX)
            || digest.len()!=32 || digest.iter().all(|b|*b==0) { return Err(Refusal::Invalid); }
        let mut binding=Self {
            owner:[0;OWNER_MAX],owner_len:owner.len() as u8,
            digest:digest.try_into().map_err(|_|Refusal::Invalid)?,origin,
            slot:[0;SLOT_MAX],slot_len:slot.len() as u8,
        };
        binding.owner[..owner.len()].copy_from_slice(owner.as_bytes());
        binding.slot[..slot.len()].copy_from_slice(slot.as_bytes());
        Ok(binding)
    }
    pub fn owner(&self)->&str{core::str::from_utf8(&self.owner[..self.owner_len as usize]).expect("validated owner")}
    pub fn digest(&self)->&[u8;32]{&self.digest}
    pub fn origin(&self)->Origin{self.origin}
    pub fn slot(&self)->&str{core::str::from_utf8(&self.slot[..self.slot_len as usize]).expect("validated slot")}
    pub fn label(&self)->Label{
        const HEX:&[u8;16]=b"0123456789abcdef";
        let mut label=Label{bytes:[0;192],len:0};
        label.append(b"violet app credential v1/");
        label.append(&[b'0'+self.origin as u8,b'/']);
        label.append(self.owner().as_bytes());
        label.append(b"/");
        for b in self.digest{label.append(&[HEX[(b>>4) as usize],HEX[(b&15) as usize]]);}
        label.append(b"/");
        label.append(self.slot().as_bytes());
        label
    }
}
/// Snapshot of trusted OS state at the app syscall. The kernel-stamped trapped
/// app's actual PID is supplied by Runtime, and active PID is the current app.
#[derive(Clone, Copy)]
pub struct RuntimeCaller<'a> {
    pub owner: &'a str,
    pub program_path: &'a str,
    pub digest: &'a [u8; 32],
    pub origin: Origin,
    pub pid: u32,
    pub active_pid: Option<u32>,
    pub focused: bool,
    pub locked: bool,
    pub covered: bool,
    pub asleep: bool,
    pub storage_open: bool,
    pub cable: bool,
}

/// The program path must be Runtime's canonical entrypoint root, resolved
/// from the actual running executable. Helpers and programs from elsewhere do not
/// inherit the app key. A same-name program with different bytes has a different
/// binding. Supporting authenticated publisher upgrades is separate work.
pub fn authorize(caller: RuntimeCaller<'_>, slot: &str) -> Result<Binding> {
    if caller.pid == 0
        || caller.origin == Origin::Other
        || caller.program_path.strip_prefix("/apps/") != Some(caller.owner)
    {
        return Err(Refusal::UntrustedApp);
    }
    if !caller.focused
        || caller.active_pid != Some(caller.pid)
        || caller.locked
        || caller.covered
        || caller.asleep
        || !caller.storage_open
        || caller.cable
    {
        return Err(Refusal::Unavailable);
    }
    Binding::from_runtime(caller.owner, caller.digest, caller.origin, slot)
}
