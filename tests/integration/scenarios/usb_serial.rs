#[path = "../../../targets/moto-g-play-2024/usb_host.rs"]
mod host;
use host::{
    wire::{Link, Reply, Request},
    Bus, Host,
};

// Emulate just the controller registers, DMA and an attached FT232R.
// The model consumes the driver's actual TRBs when a doorbell is rung.
struct Controller {
    mem: [u32; 2048],
    now: u64,
    running: bool,
    port: u32,
    consumed: [usize; 5],
    events: usize,

    response: Vec<u8>,
    unknown: bool,
    silence: bool,
}

impl Controller {
    fn new() -> Self {
        Self {
            mem: [0; 2048],
            now: 0,
            running: false,
            port: 0,
            consumed: [0; 5],
            events: 0,
            response: vec![],
            unknown: false,
            silence: false,
        }
    }
    fn bytes(&mut self, data: &[u8]) {
        for (k, &v) in data.iter().enumerate() {
            let off = 2560 + k / 4 * 4;
            let shift = 8 * (k % 4);
            self.put(
                off,
                (self.dma(off) & !(255 << shift)) | ((v as u32) << shift),
            );
        }
    }
    fn trb(&mut self, ep: usize) -> usize {
        let base = [0, 1024, 0, 2048, 1536][ep];
        let n = self.consumed[ep];
        let ptr = base + (n % 31) * 16;
        if n != 0 && n % 31 == 0 {
            assert_eq!(self.dma(base + 496), self.pa(base));
            assert_eq!(self.dma(base + 508) & !1, 6 << 10 | 2);
        }
        assert_eq!(self.dma(ptr + 12) & 1, 1 - (n / 31 % 2) as u32);
        self.consumed[ep] += 1;
        ptr
    }
    fn ring(&mut self, ep: usize) {
        let mut ptr = self.trb(ep);
        let mut result = 1 << 24;
        match ep {
            0 => assert!(matches!(self.dma(ptr + 12) >> 10 & 63, 9 | 11 | 12 | 13)),
            1 => {
                let setup = self.dma(ptr);
                let size = (self.dma(ptr + 4) >> 16) as usize;
                if size != 0 {
                    let data = self.trb(ep);
                    assert_eq!(self.dma(data + 8), size as u32);
                    if setup == 0x01000680 {
                        let mut dev = [18, 1, 0, 2, 0, 0, 0, 8, 3, 4, 1, 96, 0, 6, 1, 2, 3, 1];
                        if self.unknown {
                            dev[8] = 1
                        }
                        self.bytes(&dev[..size]);
                    } else {
                        assert_eq!(setup, 0x02000680);
                        self.bytes(&[
                            9, 2, 32, 0, 1, 1, 0, 128, 50, 9, 4, 0, 0, 2, 255, 255, 255, 2, 7, 5,
                            129, 2, 64, 0, 0, 7, 5, 2, 2, 64, 0, 0,
                        ]);
                    }
                } else {
                    assert!(matches!(
                        setup,
                        0x10900 | 0x40 | 0x80440 | 0xc04e0340 | 0x20940 | 0x3030140
                    ));
                }
                ptr = self.trb(ep);
                assert_eq!(self.dma(ptr + 12) >> 10 & 63, 4);
            }
            4 => {
                let mut data = Vec::new();
                for i in 0..self.dma(ptr + 8) as usize {
                    data.push((self.dma(2560 + i / 4 * 4) >> (8 * (i % 4))) as u8);
                }
                self.response = data;
            }
            3 => {
                if self.silence {
                    return;
                }
                let mut data = vec![1, 0x60];
                data.extend(self.response.drain(..self.response.len().min(5)));
                result = 13 << 24 | (64 - data.len() as u32);
                assert_eq!(self.dma(ptr), self.pa(2624));
                for (i, &v) in data.iter().enumerate() {
                    let at = 2624 + (i / 4) * 4;
                    let shift = 8 * (i % 4);
                    self.put(at, (self.dma(at) & !(255 << shift)) | ((v as u32) << shift));
                }
            }
            _ => panic!(),
        }
        let at = 512 + (self.events % 32) * 16;
        self.put(at, self.pa(ptr));
        self.put(at + 8, result);
        let ty = if ep == 0 { 33 } else { 32 };
        self.put(
            at + 12,
            1 << 24 | (ep as u32) << 16 | ty << 10 | (1 - (self.events / 32 % 2) as u32),
        );
        self.events += 1;
    }
}
impl Bus for Controller {
    fn reg(&self, off: usize) -> u32 {
        match off {
            0 => 32,
            4 => 1 << 24,
            20 => 0x1000,
            24 => 0x2000,
            36 => (!self.running) as u32,
            40 => 1,
            0x420 => self.port,
            _ => 0,
        }
    }
    fn set(&mut self, off: usize, v: u32) {
        match off {
            32 => self.running = v == 1,
            0x420 => self.port = 0x603,
            0x1000 | 0x1004 => self.ring(v as usize),
            _ => {}
        }
    }
    fn dma(&self, off: usize) -> u32 {
        self.mem[off / 4]
    }
    fn put(&mut self, off: usize, v: u32) {
        self.mem[off / 4] = v
    }
    fn pa(&self, off: usize) -> u32 {
        0x100000 + off as u32
    }
    fn now(&self) -> u64 {
        self.now
    }
    fn pause(&mut self) {
        self.now += 1;
    }
    fn barrier(&self) {}
}

#[test]
fn full_duplex_binary_data_and_ring_wrap() {
    let mut b = Controller::new();
    let mut host = Host::default();
    host.start(&mut b, &[]).unwrap();
    let (request, reply) = (Request::default(), Reply::default());
    let link = Link {
        request: &request,
        reply: &reply,
    };
    assert!(link.claim(33, 1));
    assert!(!link.claim(44, 2));
    assert_eq!(link.mask(1), 0);
    link.connect(1);
    for i in 0..80 {
        let bytes = [0, 255, 13, 62, i];
        assert_eq!(link.mask(1), 4);
        assert_eq!(link.write(&bytes), bytes.len());
        assert_eq!(link.mask(1), 0);
        host.service(&mut b, link, 1).unwrap();
        host.service(&mut b, link, 1).unwrap();
        assert_eq!(link.mask(1), 5);
        let mut got = [0; 5];
        let mut offset = 0;
        assert_eq!(link.read(&mut offset, &mut got[..2]), 2);
        assert_eq!(link.mask(1), 5);
        assert_eq!(link.read(&mut offset, &mut got[2..]), 3);
        assert_eq!(got, bytes);
    }
    b.port = 0;
    assert!(host.service(&mut b, link, 1).is_err());
    link.fail(1);
    assert_eq!(link.mask(1), 0x18);
    link.close(1);
    assert!(link.claim(44, 2));
    link.close(1);
    assert_eq!(link.current(), 2);
    link.connect(2);
    assert_eq!(link.mask(2), 4);
    assert_eq!(link.mask(1), 0x18);
}

#[test]
fn idle_rx_does_not_hold_up_tx() {
    let mut b = Controller::new();
    b.silence = true;
    let mut host = Host::default();
    host.start(&mut b, &[]).unwrap();
    let (request, reply) = (Request::default(), Reply::default());
    let link = Link {
        request: &request,
        reply: &reply,
    };
    assert!(link.claim(1, 3));
    link.connect(3);
    host.service(&mut b, link, 3).unwrap();
    b.now += 60000;
    assert_eq!(link.write(&[0x80; 80]), 64);
    host.service(&mut b, link, 3).unwrap();
    host.service(&mut b, link, 3).unwrap();
    assert_eq!(b.response, [0x80; 64]);
    assert_eq!(link.mask(3), 4);
    assert_eq!(b.consumed[3], 1);
    link.close(3);
    assert!(host.service(&mut b, link, 3).is_err());
}

#[test]
fn reject_unknown_adapter_before_bulk_transfers() {
    let mut b = Controller::new();
    b.unknown = true;
    assert!(Host::default().start(&mut b, &[]).is_err());
    assert_eq!(&b.consumed[3..], &[0, 0]);
}
