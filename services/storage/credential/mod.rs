//! Narrow app credential ABI shared by Runtime, File Bridge and Storage.
pub mod binding;
pub mod wire;
#[path = "../vfsproto.rs"]
pub mod proto;

pub const OWNER_MAX: usize = 64;
pub const KEY_BYTES: usize = 32;
pub const SEALED_BYTES: usize = 165;
pub const IOCTL_WRAP: u32 = 0x56b0;
pub const IOCTL_UNWRAP: u32 = 0x56b1;
pub const IOCTL_MIGRATE: u32 = 0x56b2;
pub const IOCTL_ACK_MIGRATION: u32 = 0x56b3;
pub const APP_FRAME: usize = 230;
pub const KEY_START: usize = 33;
pub const SEALED_START: usize = 65;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Origin { Image=0, Installed=1, Other=2 }
impl Origin {
    pub fn from_wire(n:u8)->Option<Self>{match n{0=>Some(Self::Image),1=>Some(Self::Installed),2=>Some(Self::Other),_=>None}}
}
pub fn wipe(bytes:&mut[u8]){for byte in bytes {unsafe {core::ptr::write_volatile(byte,0)}}}
