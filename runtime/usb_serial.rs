//! Two one-packet queues shared by the Open Runtime and Fogona USB worker.
//! Each side writes only its own region. A fresh claim requires a new
//! enumeration, so unread bytes cannot cross an app or reconnect boundary.
use core::sync::atomic::{
    AtomicU32 as Word,
    Ordering::{Acquire, Relaxed, Release},
};

pub const MAGIC: u32 = 0x55535231; // USR1
pub const PACKET: usize = 64;

#[repr(C)]
#[cfg_attr(test, derive(Default))]
pub struct Request {
    pub claim: Word,
    pub owner: Word,
    pub tx: Word,
    pub consumed: Word,
    pub output: Packet,
}
#[repr(C)]
#[cfg_attr(test, derive(Default))]
pub struct Reply {
    pub magic: Word,
    pub ready: Word,
    pub failed: Word,
    pub sent: Word,
    pub rx: Word,
    pub input: Packet,
}

#[repr(C)]
pub struct Packet {
    len: Word,
    bytes: [Word; PACKET],
}
impl Packet {
    pub fn put(&self, data: &[u8]) -> usize {
        let n = data.len().min(PACKET);
        for (word, &byte) in self.bytes.iter().zip(data) {
            word.store(byte as u32, Relaxed)
        }
        self.len.store(n as u32, Relaxed);
        n
    }
    pub fn get(&self, skip: usize, out: &mut [u8]) -> usize {
        let n = (self.len.load(Relaxed) as usize)
            .min(PACKET)
            .saturating_sub(skip)
            .min(out.len());
        for (dst, word) in out.iter_mut().zip(self.bytes.iter().skip(skip)).take(n) {
            *dst = word.load(Relaxed) as u8;
        }
        n
    }
}

#[derive(Clone, Copy)]
pub struct Link<'a> {
    pub request: &'a Request,
    pub reply: &'a Reply,
}
impl Link<'_> {
    pub fn claim(self, pid: u32, id: u32) -> bool {
        let r = self.request;
        if id == 0 || r.claim.load(Acquire) != 0 {
            return false;
        }
        r.owner.store(pid, Relaxed);
        r.tx.store(0, Relaxed);
        r.consumed.store(0, Relaxed);
        r.claim.store(id, Release);
        true
    }
    pub fn close(self, id: u32) {
        let _ = self.request.claim.compare_exchange(id, 0, Release, Relaxed);
    }
    pub fn current(self) -> u32 {
        self.request.claim.load(Acquire)
    }
    pub fn connect(self, id: u32) {
        self.reply.sent.store(0, Relaxed);
        self.reply.rx.store(0, Relaxed);
        self.reply.ready.store(id, Release);
    }
    pub fn fail(self, id: u32) {
        self.reply.failed.store(id, Release)
    }
    pub fn mask(self, id: u32) -> u32 {
        if self.current() != id || self.reply.failed.load(Acquire) == id {
            return 0x18;
        }
        if self.reply.ready.load(Acquire) != id {
            return 0;
        }
        let readable = self.request.consumed.load(Relaxed) != self.reply.rx.load(Acquire);
        let writable = self.request.tx.load(Relaxed) == self.reply.sent.load(Acquire);
        readable as u32 | ((writable as u32) << 2)
    }
    pub fn write(self, bytes: &[u8]) -> usize {
        let n = self.request.output.put(bytes);
        self.request.tx.fetch_add(1, Release);
        n
    }
    pub fn read(self, offset: &mut usize, out: &mut [u8]) -> usize {
        let n = self.reply.input.get(*offset, out);
        *offset += n;
        if *offset >= self.reply.input.len.load(Relaxed) as usize {
            *offset = 0;
            self.request.consumed.fetch_add(1, Release);
        }
        n
    }
}

#[cfg(test)]
impl Default for Packet {
    fn default() -> Self {
        Self {
            len: Word::new(0),
            bytes: core::array::from_fn(|_| Word::new(0)),
        }
    }
}
