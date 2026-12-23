// SPDX-License-Identifier: AGPL-3.0-only
//! Candidate core for the Storage component. Only a mounted authenticated
//! volume key, a Display-badged verified unlock and the Runtime-badged
//! principal can authorize credential wrapping/unwrapping.
//!
//! The heapless adapter implements the existing Sentinel vss1 format using
//! Storage cryptography. The volume key and wrapping master stay in Storage.

use super::super::crypt::{self, VolumeKey, Secret};
use super::credential::{self, binding::{Binding, Refusal, Result}, wire, KEY_BYTES, SEALED_BYTES};
use super::credential::proto;

/// Storage is heapless. This fixed-32-byte adapter uses the exact shipped
/// Sentinel vss1 construction and Storage's existing HMAC-SHA256. Host tests
/// compare its wire record byte-for-byte with Sentinel's original Sealer.
struct FixedSealer(Secret<32>);
impl FixedSealer {
    fn keys(&self,label:&[u8])->(Secret<32>,Secret<32>) {
        (Secret::take(&mut crypt::hmac(self.0.expose(),&[b"enc",label])),
        Secret::take(&mut crypt::hmac(self.0.expose(),&[b"mac",label])))
    }
    fn seal(&self,label:&[u8],key:&[u8;32])->[u8;SEALED_BYTES] {
        let (enc,mac)=self.keys(label);
        let nonce=Secret::take(&mut crypt::hmac(mac.expose(),&[b"nonce",key]));
        let nonce=&nonce.expose()[..16];
        let pad=Secret::take(&mut crypt::hmac(enc.expose(),&[nonce,&0u32.to_le_bytes()]));
        let mut cipher=[0u8;32];
        for i in 0..32 {cipher[i]=key[i]^pad.expose()[i];}
        let mut tag=crypt::hmac(mac.expose(),&[nonce,&cipher]);
        let mut out=[0u8;SEALED_BYTES];
        out[..5].copy_from_slice(b"vss1.");
        let mut at=5;
        const HEX:&[u8;16]=b"0123456789abcdef";
        for byte in nonce.iter().chain(cipher.iter()).chain(tag.iter()) {
            out[at]=HEX[(*byte>>4) as usize];out[at+1]=HEX[(*byte&15) as usize];at+=2;
        }
        crypt::wipe(&mut cipher);crypt::wipe(&mut tag);
        out
    }
    fn open(&self,label:&[u8],sealed:&[u8])->Option<Secret<32>> {
        if sealed.len()!=SEALED_BYTES || &sealed[..5]!=b"vss1." {return None;}
        let digit=|x:u8|match x{b'0'..=b'9'=>Some(x-b'0'),b'a'..=b'f'=>Some(x-b'a'+10),_=>None};
        let mut raw=[0u8;80];
        for (i, pair) in sealed[5..].chunks_exact(2).enumerate(){raw[i]=digit(pair[0])?<<4|digit(pair[1])?;}
        let (enc,mac)=self.keys(label);
        let nonce=&raw[..16];
        let cipher=&raw[16..48];
        let mut expected=crypt::hmac(mac.expose(),&[nonce,cipher]);
        let valid=crypt::same(&expected,&raw[48..]);
        crypt::wipe(&mut expected);
        if !valid {crypt::wipe(&mut raw);return None;}
        let pad=Secret::take(&mut crypt::hmac(enc.expose(),&[nonce,&0u32.to_le_bytes()]));
        let mut key=[0u8;32];
        for i in 0..32{key[i]=cipher[i]^pad.expose()[i];}
        crypt::wipe(&mut raw);
        Some(Secret::take(&mut key))
    }
}

/// Mapped only from Storage's actual kernel endpoint badge. Runtime and Display
/// are separate callers in shipped mount.rs. This is never an app argument.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Badge {
    Runtime,
    Display,
    Fingerprint,
    Other,
}

#[derive(Default)]
pub struct StorageVault {
    // The token is scoped to the exact volume opened when Display unlocked.
    // A mount change cannot inherit authorization from a different volume.
    unlocked_for: Option<Secret<32>>,
}
impl StorageVault {
    pub const fn new() -> Self { Self { unlocked_for: None } }
    /// Trusted Display lock, before system lock is reported complete. A runtime
    /// request can never alter this state. Called on volume detach as well.
    pub fn display_lock(&mut self, badge: Badge) -> Result<()> {
        if badge != Badge::Display {
            return Err(Refusal::WrongCaller);
        }
        self.unlocked_for = None;
        Ok(())
    }
    /// Wire this directly to Storage's successful Display-originated UNLOCK,
    /// or the independently authoritative trusted Display no-passcode unlock.
    /// Call only after that event, never from generic Runtime or unverified PIN.
    pub fn display_verified_unlock(
        &mut self,
        badge: Badge,
        mounted: Option<&VolumeKey>,
    ) -> Result<()> {
        if badge != Badge::Display {
            return Err(Refusal::WrongCaller);
        }
        self.unlocked_for = None;
        let volume = mounted.ok_or(Refusal::Unavailable)?;
        self.unlocked_for = Some(unlock_token(volume));
        Ok(())
    }
    pub fn detach(&mut self) {
        self.unlocked_for = None;
    }

    fn sealer(&self, badge: Badge, mounted: Option<&VolumeKey>) -> Result<FixedSealer> {
        if badge != Badge::Runtime {
            return Err(Refusal::WrongCaller);
        }
        let volume = mounted.ok_or(Refusal::Unavailable)?;
        let token = unlock_token(volume);
        let current = self.unlocked_for.as_ref().ok_or(Refusal::Unavailable)?;
        if !crypt::same(current.expose(), token.expose()) {
            return Err(Refusal::Unavailable);
        }
        // Entirely separate from the VolumeKey's XTS and metadata integrity
        // derivations and from Sentinel's QEMU device-root master.
        let master = Secret::take(&mut crypt::hmac(
            volume.expose(),
            &[b"violet storage app vault master v1"],
        ));
        Ok(FixedSealer(master))
    }
    pub fn wrap(
        &self,
        badge: Badge,
        mounted: Option<&VolumeKey>,
        binding: &Binding,
        key: &[u8; KEY_BYTES],
    ) -> Result<[u8; SEALED_BYTES]> {
        let sealer = self.sealer(badge, mounted)?;
        if key.iter().all(|b| *b == 0) {
            return Err(Refusal::Invalid);
        }
        let wrapped = sealer.seal(binding.label().as_bytes(), key);
        if wrapped.len() != SEALED_BYTES {
            return Err(Refusal::Authentication);
        }
        Ok(wrapped)
    }
    pub fn unwrap(
        &self,
        badge: Badge,
        mounted: Option<&VolumeKey>,
        binding: &Binding,
        wrapped: &[u8],
    ) -> Result<Secret<KEY_BYTES>> {
        let sealer = self.sealer(badge, mounted)?;
        if wrapped.len() != SEALED_BYTES {
            return Err(Refusal::Invalid);
        }
        let opened=sealer.open(binding.label().as_bytes(),wrapped).ok_or(Refusal::Authentication)?;
        if opened.expose().iter().all(|b|*b==0){return Err(Refusal::Authentication);}
        Ok(opened)
    }
    /// Reseal inside Storage; never return the old plaintext key. Runtime
    /// supplies the previous digest from its authenticated installation receipt.
    pub fn rewrap(&self, badge: Badge, mounted: Option<&VolumeKey>, binding: &Binding,
                  previous: &[u8; 32], wrapped: &[u8]) -> Result<[u8; SEALED_BYTES]> {
        if binding.origin() != credential::Origin::Installed || previous == binding.digest() {
            return Err(Refusal::Invalid);
        }
        let old = Binding::from_runtime(binding.owner(), previous, binding.origin(), binding.slot())?;
        let key = self.unwrap(badge, mounted, &old, wrapped)?;
        self.wrap(badge, mounted, binding, key.expose())
    }
}
fn unlock_token(volume: &VolumeKey) -> Secret<32> {
    Secret::take(&mut crypt::hmac(
        volume.expose(),
        &[b"violet storage app vault display unlock v1"],
    ))
}

/// Handle a candidate credential request from a Storage window. Copy the
/// whole bounded frame first and parse that copy exactly once.
pub fn serve(window:&mut [u8], len:usize, epoch:u32, badge:Badge, volume:Option<&VolumeKey>, vault:&mut StorageVault)->bool {
    if window.len()<proto::REPLY {return false;}
    let mut frame=[0u8;wire::MAX_REQUEST];
    enum Answer { Empty, Wrapped([u8;SEALED_BYTES]), Key(Secret<32>) }
    let result:Result<Answer>=(||{
        if len>frame.len() || len>window.len(){return Err(Refusal::Invalid);}
        frame[..len].copy_from_slice(&window[..len]);
        let req=wire::decode(&frame,len)?;
        if req.op==wire::VAULT_LOCK {vault.display_lock(badge)?;return Ok(Answer::Empty);}
        if req.op==wire::VAULT_EPOCH {
            if epoch==0{return Err(Refusal::Unavailable);}
            vault.sealer(badge,volume)?;
            return Ok(Answer::Empty);
        }
        if req.epoch!=epoch || epoch==0{return Err(Refusal::Unavailable);}
        let binding=req.binding.as_ref().ok_or(Refusal::Invalid)?;
        match req.op{
            wire::VAULT_WRAP=>Ok(Answer::Wrapped(vault.wrap(badge,volume,binding,req.value.try_into().map_err(|_|Refusal::Invalid)?)?)),
            wire::VAULT_UNWRAP=>Ok(Answer::Key(vault.unwrap(badge,volume,binding,req.value)?)),
            wire::VAULT_REWRAP=>{
                let (previous, wrapped) = req.value.split_at(32);
                Ok(Answer::Wrapped(vault.rewrap(badge,volume,binding,previous.try_into().map_err(|_|Refusal::Invalid)?,wrapped)?))
            },
            wire::VAULT_VALIDATE=>{vault.unwrap(badge,volume,binding,req.value)?;Ok(Answer::Empty)},
            _=>Err(Refusal::Invalid),
        }
    })();
    crypt::wipe(&mut frame);
    credential::wipe(window);
    match result {
        Ok(ref result)=>{
            let out:&[u8]=match result{Answer::Empty=>&[],Answer::Wrapped(bytes)=>bytes,Answer::Key(secret)=>secret.expose()};
            if out.len()<=window.len()-proto::REPLY{
                window[proto::REPLY..proto::REPLY+out.len()].copy_from_slice(out);
                proto::reply(window,0,epoch,0,out.len(),false);
            }else{proto::reply(window,-22,epoch,0,0,false);}
        },
        Err(error)=>proto::reply(window,if error==Refusal::Invalid{-22}else{-13},epoch,0,0,false),
    }
    true
}

#[cfg(test)]
#[path = "../../system/sentinel/seal.rs"]
mod sentinel_reference;

#[cfg(test)]
#[test]
fn fixed_credential_codec_matches_shipped_sentinel() {
    let master=[0x37;32];
    let key=core::array::from_fn(|i| (i*5+1) as u8);
    let binding=Binding::from_runtime("vaultproof",&[0x42;32],credential::Origin::Installed,"test-slot").unwrap();
    let label=binding.label();
    let label_text=core::str::from_utf8(label.as_bytes()).unwrap();
    let fixed=FixedSealer(Secret::new(&master));
    let reference=sentinel_reference::Sealer::new(master);
    let sealed=fixed.seal(label.as_bytes(),&key);
    assert_eq!(reference.seal(label_text,&key).as_bytes(),&sealed);
    assert_eq!(reference.open(label_text,core::str::from_utf8(&sealed).unwrap()).unwrap(),key);
    assert_eq!(fixed.open(label.as_bytes(),&sealed).unwrap().expose(),&key);
    for i in 5..sealed.len() {
        let mut changed=sealed;
        changed[i]=if changed[i]==b'a'{b'b'}else{b'a'};
        assert!(fixed.open(label.as_bytes(),&changed).is_none());
    }
}
