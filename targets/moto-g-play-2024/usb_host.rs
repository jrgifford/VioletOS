//! Polled xHCI for the Fogona bench image. One full-speed FT232R on root
//! port 1. Control requests serialize during enumeration. Once configured,
//! one IN and one OUT transfer may run concurrently.
#![cfg_attr(not(test), no_std)]

#[allow(dead_code)]
#[path = "../../runtime/usb_serial.rs"]
pub mod wire;
use core::sync::atomic::Ordering::{Acquire, Relaxed, Release};
use wire::{Link, PACKET};

// Offsets in two uncached 4 KiB DMA pages. The pages need not be contiguous.
const CMD: usize = 0;
const EVENTS: usize = 512;
const CONTROL: usize = 1024;
const OUT: usize = 1536;
const IN: usize = 2048;
const DATA: usize = 2560;
const RX_DATA: usize = DATA + PACKET;
const DCBAA: usize = 3072;
const ERST: usize = 3136;
const SCRATCH: usize = 3200;
const INPUT: usize = 4096;
const OUTPUT: usize = 6144;
const RUN: usize = 0;
const STATUS: usize = 4;
const PORT: usize = 0x400;
const TYPE: u32 = 1 << 10;
const IOC: u32 = 1 << 5;
const DIR_IN: u32 = 1 << 16;

pub trait Bus {
    fn reg(&self, off: usize) -> u32;
    fn set(&mut self, off: usize, v: u32);
    fn dma(&self, off: usize) -> u32;
    fn put(&mut self, off: usize, v: u32);
    fn pa(&self, off: usize) -> u32;
    fn now(&self) -> u64;
    fn pause(&mut self);
    fn barrier(&self);
}

#[derive(Default, Clone, Copy)]
struct Ring {
    pos: usize,
    wrap: bool,
}
impl Ring {
    fn push(&mut self, b: &mut impl Bus, base: usize, words: [u32; 4]) -> u32 {
        let off = base + self.pos * 16;
        let cycle = (!self.wrap) as u32;
        for (i, w) in words[..3].iter().enumerate() {
            b.put(off + 4 * i, *w);
        }
        b.barrier();
        b.put(off + 12, words[3] | cycle);
        self.pos += 1;
        if self.pos == 31 {
            b.put(base + 496, b.pa(base));
            b.barrier();
            b.put(base + 508, 6 * TYPE | 2 | cycle);
            self.wrap = !self.wrap;
            self.pos = 0;
        }
        b.pa(off)
    }
}

#[derive(Default)]
pub struct Host {
    op: usize,
    db: usize,
    ir: usize,
    stride: usize,
    cmd: Ring,
    event: Ring,
    ep0: Ring,
    tx: Ring,
    rx: Ring,
    receiving: Option<u32>,
    sending: Option<(u32, u64)>,
}
type Result<T> = core::result::Result<T, ()>;

fn wait(b: &mut impl Bus, r: usize, mask: u32, want: u32, ms: u64) -> Result<()> {
    let end = b.now() + ms;
    while b.reg(r) & mask != want {
        if b.now() >= end {
            return Err(());
        }
        b.pause();
    }
    Ok(())
}

impl Host {
    fn complete(&mut self, b: &mut impl Bus, ep: u32, trb: u32, deadline: u64) -> Result<u32> {
        b.barrier();
        b.set(self.db + if ep == 0 { 0 } else { 4 }, ep);
        loop {
            if b.now() >= deadline || b.reg(self.op + PORT) & 3 != 3 {
                return Err(());
            }
            let Some((flag, stat, addr)) = self.event(b) else {
                b.pause();
                continue;
            };
            let kind = (flag >> 10) & 63;
            if kind == 34 {
                continue;
            }
            if addr != trb || flag >> 24 != 1 {
                return Err(());
            }
            if ep == 0 {
                if kind != 33 || stat >> 24 != 1 {
                    return Err(());
                }
            } else if kind != 32 || (flag >> 16) & 31 != ep || stat >> 24 != 1 {
                return Err(());
            }
            return Ok(stat & 0xffffff);
        }
    }

    fn command(&mut self, b: &mut impl Bus, kind: u32) -> Result<()> {
        let (ptr, slot) = if kind == 9 {
            (0, 0)
        } else {
            (b.pa(INPUT), 1 << 24)
        };
        let addr = self.cmd.push(b, CMD, [ptr, 0, 0, kind * TYPE | slot]);
        self.complete(b, 0, addr, b.now() + 500).map(|_| ())
    }

    // Only fixed-length descriptor reads and zero-length configuration writes.
    fn control(
        &mut self,
        b: &mut impl Bus,
        request: u32,
        value: u32,
        index: u32,
        len: u32,
    ) -> Result<()> {
        // Don't let a short descriptor inherit the previous one's bytes.
        let read = len != 0;
        for i in (0..len as usize).step_by(4) {
            b.put(DATA + i, 0);
        }
        self.ep0.push(
            b,
            CONTROL,
            [
                request | (value << 16),
                index | (len << 16),
                8,
                2 * TYPE | 64 | if read { 3 << 16 } else { 0 },
            ],
        );
        if read {
            self.ep0
                .push(b, CONTROL, [b.pa(DATA), 0, len, 3 * TYPE | DIR_IN]);
        }
        let addr = self.ep0.push(
            b,
            CONTROL,
            [0, 0, 0, 4 * TYPE | IOC | if read { 0 } else { DIR_IN }],
        );
        self.complete(b, 1, addr, b.now() + 500).map(|_| ())
    }

    fn endpoint(&self, b: &mut impl Bus, id: usize, ty: u32, size: u32, ring: usize) {
        let ctx = INPUT + (1 + id) * self.stride;
        b.put(ctx + 4, (size << 16) | (ty << 3) | 6);
        b.put(ctx + 8, b.pa(ring) | 1);
        b.put(ctx + 16, if id == 1 { 8 } else { size });
    }

    pub fn start(&mut self, b: &mut impl Bus, scratch: &[u32]) -> Result<()> {
        *self = Self::default();
        self.op = (b.reg(0) & 255) as usize;
        self.db = (b.reg(20) & !3) as usize;
        self.ir = (b.reg(24) & !31) as usize + 32;
        self.stride = if b.reg(16) & 4 != 0 { 64 } else { 32 };
        if self.op < 32
            || self.db < 0x500
            || self.db + 8 > 0xc000
            || self.ir < 0x500
            || self.ir + 32 > 0xc000
            || b.reg(4) >> 24 == 0
        {
            return Err(());
        }
        let op = self.op;
        b.set(op + RUN, 0);
        wait(b, op + STATUS, 1, 1, 100)?;
        b.set(op + RUN, 2);
        wait(b, op + RUN, 2, 0, 1000)?;
        wait(b, op + STATUS, 1 << 11, 0, 1000)?;
        if b.reg(op + 8) & 1 == 0 {
            return Err(());
        }
        let params = b.reg(8);
        let count = (((params >> 16) & 0x3e0) | (params >> 27)) as usize;
        if count > scratch.len() {
            return Err(());
        }
        for off in (0..8192).step_by(4) {
            b.put(off, 0)
        }
        if count != 0 {
            b.put(DCBAA, b.pa(SCRATCH));
            for (i, pa) in scratch[..count].iter().enumerate() {
                b.put(SCRATCH + 8 * i, *pa)
            }
        }
        b.put(DCBAA + 8, b.pa(OUTPUT));
        b.put(ERST, b.pa(EVENTS));
        b.put(ERST + 8, 32);
        b.barrier();
        b.set(op + 56, 1);
        for (r, v) in [
            (op + 48, b.pa(DCBAA)),
            (op + 24, b.pa(CMD) | 1),
            (self.ir + 24, b.pa(EVENTS)),
        ] {
            b.set(r, v);
            b.set(r + 4, 0)
        }
        b.set(self.ir + 8, 1);
        b.set(self.ir + 16, b.pa(ERST));
        b.set(self.ir + 20, 0);
        b.set(op + RUN, 1);
        wait(b, op + STATUS, 1, 0, 100)?;
        b.set(op + PORT, 1 << 9);
        wait(b, op + PORT, 1, 1, 1500)?;
        let until = b.now() + 100;
        while b.now() < until {
            b.pause()
        }
        b.set(op + PORT, (1 << 9) | 16);
        wait(b, op + PORT, 19, 3, 300)?;
        let port = b.reg(op + PORT);
        if (port >> 10) & 15 != 1 {
            return Err(());
        }
        b.set(op + PORT, (1 << 9) | (port & 0xfe0000));
        // Allow USB reset recovery before the Address Device transaction.
        let recovery = b.now() + 10;
        while b.now() < recovery {
            b.pause();
        }
        self.command(b, 9)?;
        let slot = INPUT + self.stride;
        b.put(INPUT + 4, 3);
        b.put(slot, (1 << 27) | (1 << 20));
        b.put(slot + 4, 1 << 16);
        self.endpoint(b, 1, 4, 8, CONTROL);
        self.command(b, 11)?;
        self.control(b, 0x680, 0x100, 0, 8)?;
        let mps = b.dma(DATA + 4) >> 24;
        if !matches!(mps, 8 | 16 | 32 | 64) {
            return Err(());
        }
        if mps != 8 {
            b.put(INPUT + 4, 2);
            let ep = INPUT + 2 * self.stride;
            for i in (0..self.stride).step_by(4) {
                b.put(ep + i, b.dma(OUTPUT + self.stride + i))
            }
            b.put(ep + 4, (b.dma(ep + 4) & 65535) | (mps << 16));
            self.command(b, 13)?;
        }
        self.control(b, 0x680, 0x100, 0, 18)?;
        if b.dma(DATA) & 65535 != 0x112 || b.dma(DATA + 8) != 0x60010403 {
            return Err(());
        }
        self.control(b, 0x680, 0x200, 0, 32)?;
        let mut config = [0u8; 32];
        for (i, v) in config.iter_mut().enumerate() {
            *v = (b.dma(DATA + (i & !3)) >> (8 * (i % 4))) as u8
        }
        if !ftdi_config(&config) {
            return Err(());
        }
        self.control(b, 0x900, 1, 0, 0)?;
        b.put(INPUT + 4, 1 | (1 << 3) | (1 << 4));
        b.put(slot, (4 << 27) | (1 << 20));
        self.endpoint(b, 3, 6, 64, IN);
        self.endpoint(b, 4, 2, 64, OUT);
        self.command(b, 12)?;
        // FTDI SIO reset, 8N1, 3 MHz / 78.125 = 38400 baud, 2 ms latency.
        for (req, value) in [(0, 0), (4, 8), (3, 0xc04e), (9, 2), (1, 0x303)] {
            self.control(b, 0x40 | (req << 8), value, 0, 0)?;
        }
        Ok(())
    }

    fn event(&mut self, b: &mut impl Bus) -> Option<(u32, u32, u32)> {
        let at = EVENTS + self.event.pos * 16;
        let flag = b.dma(at + 12);
        if flag & 1 == self.event.wrap as u32 {
            return None;
        }
        b.barrier();
        let stat = b.dma(at + 8);
        let addr = b.dma(at);
        self.event.pos += 1;
        if self.event.pos == 32 {
            self.event.pos = 0;
            self.event.wrap = !self.event.wrap
        }
        b.barrier();
        b.set(self.ir + 24, b.pa(EVENTS + self.event.pos * 16) | 8);
        b.set(self.ir + 28, 0);
        Some((flag, stat, addr))
    }

    fn connected(&self, b: &impl Bus) -> bool {
        // A connection change invalidates the old file even if a replacement
        // adapter appeared between two polls.
        b.reg(self.op + PORT) & (3 | (1 << 17)) == 3 && b.reg(self.op + STATUS) & 0x1005 == 0
    }

    pub fn service(&mut self, b: &mut impl Bus, link: Link<'_>, id: u32) -> Result<()> {
        let req = link.request;
        let ack = link.reply;
        if !self.connected(b) || link.current() != id {
            return Err(());
        }
        for _ in 0..32 {
            let Some((flag, stat, addr)) = self.event(b) else {
                break;
            };
            let kind = (flag >> 10) & 63;
            if kind == 34 && self.connected(b) {
                continue;
            }
            if kind != 32 || flag >> 24 != 1 {
                return Err(());
            }
            match (flag >> 16) & 31 {
                3 if self.receiving.take() == Some(addr) => {
                    // FTDI puts modem and line status before every packet.
                    let residual = (stat & 0xffffff) as usize;
                    if !matches!(stat >> 24, 1 | 13)
                        || residual > PACKET - 2
                        || b.dma(RX_DATA) & 0x1e00 != 0
                    {
                        return Err(());
                    }
                    let mut bytes = [0u8; PACKET - 2];
                    let n = PACKET - 2 - residual;
                    for (i, byte) in bytes[..n].iter_mut().enumerate() {
                        let k = i + 2;
                        *byte = (b.dma(RX_DATA + (k & !3)) >> (8 * (k % 4))) as u8;
                    }
                    if n != 0 {
                        ack.input.put(&bytes[..n]);
                        ack.rx.fetch_add(1, Release);
                    }
                }
                4 if self.sending.take().map(|v| v.0) == Some(addr) && stat == 1 << 24 => {
                    ack.sent.fetch_add(1, Release);
                }
                _ => return Err(()),
            }
        }
        if self
            .sending
            .is_some_and(|(_, deadline)| b.now() >= deadline)
        {
            return Err(());
        }
        if self.sending.is_none() && req.tx.load(Acquire) != ack.sent.load(Relaxed) {
            let mut bytes = [0; PACKET];
            let n = req.output.get(0, &mut bytes);
            if n == 0 || link.current() != id {
                return Err(());
            }
            for (i, chunk) in bytes.chunks_exact(4).enumerate() {
                b.put(
                    DATA + 4 * i,
                    u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]),
                );
            }
            let addr = self.tx.push(b, OUT, [b.pa(DATA), 0, n as u32, TYPE | IOC]);
            self.sending = Some((addr, b.now() + 500));
            b.barrier();
            b.set(self.db + 4, 4);
        }
        // An idle serial link can legitimately NAK forever. Keep IN posted
        // and allow OUT to proceed independently, without a read timeout.
        if self.receiving.is_none() && req.consumed.load(Acquire) == ack.rx.load(Relaxed) {
            self.receiving = Some(self.rx.push(
                b,
                IN,
                [b.pa(RX_DATA), 0, PACKET as u32, TYPE | IOC | (1 << 2)],
            ));
            b.barrier();
            b.set(self.db + 4, 3);
        }
        Ok(())
    }
}

fn ftdi_config(d: &[u8; 32]) -> bool {
    d[..6] == [9, 2, 32, 0, 1, 1]
        && d[9..15] == [9, 4, 0, 0, 2, 255]
        && matches!((d[20], d[27]), (0x81, 2) | (2, 0x81))
        && [18, 25]
            .iter()
            .all(|&p| d[p..p + 2] == [7, 5] && d[p + 3..p + 6] == [2, 64, 0])
}

#[cfg(not(test))]
mod phone {
    use super::*;
    use core::ptr::{read_volatile, write_volatile};
    extern "C" {
        fn serial_ms() -> u64;
        fn serial_wait();
        fn serial_permitted() -> bool;
    }
    struct Hardware {
        pages: [u32; 2],
    }
    impl Bus for Hardware {
        fn reg(&self, off: usize) -> u32 {
            unsafe { read_volatile((0xe080000 + off) as *const u32) }
        }
        fn set(&mut self, off: usize, v: u32) {
            unsafe { write_volatile((0xe080000 + off) as *mut u32, v) }
        }
        fn dma(&self, off: usize) -> u32 {
            unsafe { read_volatile((0xe004000 + off) as *const u32) }
        }
        fn put(&mut self, off: usize, v: u32) {
            unsafe { write_volatile((0xe004000 + off) as *mut u32, v) }
        }
        fn pa(&self, off: usize) -> u32 {
            self.pages[off / 4096] + (off % 4096) as u32
        }
        fn now(&self) -> u64 {
            unsafe { serial_ms() }
        }
        fn pause(&mut self) {
            unsafe { serial_wait() }
        }
        fn barrier(&self) {
            unsafe { core::arch::asm!("dsb sy") }
        }
    }

    #[no_mangle]
    pub unsafe extern "C" fn serial_worker(
        evt: u32,
        ep: u32,
        scratch: *const [u32; 4],
        request: *const wire::Request,
        reply: *const wire::Reply,
    ) -> ! {
        let link = Link {
            request: &*request,
            reply: &*reply,
        };
        let mut hw = Hardware { pages: [evt, ep] };
        link.reply.magic.store(wire::MAGIC, Release);
        let mut last = 0;
        loop {
            let id = link.current();
            if id == 0 || id == last {
                serial_wait();
                continue;
            }
            last = id;
            let mut host = Host::default();
            if serial_permitted()
                && host.start(&mut hw, &*scratch).is_ok()
                && serial_permitted()
                && link.current() == id
            {
                link.connect(id);
                while serial_permitted() && host.service(&mut hw, link, id).is_ok() {
                    serial_wait()
                }
            }
            link.fail(id);
            // Never reuse outstanding DMA buffers before halt and reset.
            if host.op >= 32 {
                hw.set(host.op, 0);
                if wait(&mut hw, host.op + STATUS, 1, 1, 100).is_err() {
                    link.reply.magic.store(0, Release);
                    loop {
                        serial_wait()
                    }
                }
            }
        }
    }
}
