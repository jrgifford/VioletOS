//! A claim is shared by dup'd descriptors. Only the opening pid can use it.
use super::syscall::{EAGAIN, EBUSY, ENODEV};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering::Relaxed};
#[allow(dead_code)]
#[path = "../usb_serial.rs"]
mod wire;
use wire::{Link, PACKET};

fn link() -> Option<Link<'static>> {
    #[cfg(fogona_usb_status)]
    {
        // Words 256 onward of the install control and USB phase pages.
        let link = unsafe {
            Link {
                request: &*(0x09500400 as *const wire::Request),
                reply: &*(0x09b10400 as *const wire::Reply),
            }
        };
        if link.reply.magic.load(core::sync::atomic::Ordering::Acquire) == wire::MAGIC {
            return Some(link);
        }
    }
    None
}

pub fn present() -> bool {
    link().is_some()
}

pub fn revoke() {
    if let Some(link) = link() {
        link.close(link.current())
    }
}

pub fn owner() -> Option<u32> {
    let link = link()?;
    (link.current() != 0).then(|| link.request.owner.load(Relaxed))
}

pub struct Port {
    pub pid: u32,
    id: u32,
    offset: usize,
    link: Link<'static>,
}
impl Drop for Port {
    fn drop(&mut self) {
        self.link.close(self.id);
    }
}
impl Port {
    pub fn open(pid: u32) -> Result<Self, i32> {
        static NEXT: AtomicU32 = AtomicU32::new(1);
        let link = link().ok_or(ENODEV)?;
        let id = NEXT.fetch_add(1, Relaxed);
        if !link.claim(pid, id) {
            return Err(EBUSY);
        }
        Ok(Self {
            pid,
            id,
            offset: 0,
            link,
        })
    }
    pub fn poll(&self) -> u32 {
        self.link.mask(self.id)
    }
    fn check(&self, bit: u32) -> Result<(), i32> {
        let mask = self.poll();
        if mask & 0x18 != 0 {
            Err(ENODEV)
        } else if mask & bit == 0 {
            Err(EAGAIN)
        } else {
            Ok(())
        }
    }
    pub fn read(&mut self, len: usize) -> Result<Vec<u8>, i32> {
        if len == 0 {
            return Ok(Vec::new());
        }
        self.check(1)?;
        let mut data = [0; PACKET];
        let n = self
            .link
            .read(&mut self.offset, &mut data[..len.min(PACKET)]);
        Ok(data[..n].to_vec())
    }
    pub fn write(&self, data: &[u8]) -> Result<usize, i32> {
        if data.is_empty() {
            return Ok(0);
        }
        self.check(4)?;
        Ok(self.link.write(data))
    }
}
