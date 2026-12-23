//! Radio owns the byte gate, including when every open app is suspended.
//! The raw-IP callbacks and the IPC handler run on the same Radio thread.
use crate::protocol::*;
const LIMIT: u32 = 100_000_000;
#[derive(Default)]
struct Gate {
    day: u32,
    ceiling: Option<u32>,
    down: u32,
    up: u32,
    full: bool,
    resume: bool,
}
impl Gate {
    fn set(&mut self, day: u32, ceiling: u32, floor: u32) {
        if day > self.day {
            self.day = day;
            self.down = 0;
            self.up = 0;
            self.full = false;
        }
        if day == self.day {
            self.ceiling = (ceiling != u32::MAX).then_some(ceiling.min(LIMIT));
            if self.down + self.up < floor {
                self.down = floor - self.up;
            }
            if self.ceiling.is_none() {
                self.full = false;
            } else if self.down + self.up >= LIMIT {
                self.full = true;
            }
        }
    }
    fn admit(&mut self, len: u32, tx: bool) -> bool {
        let Some(ceiling) = self.ceiling else {
            return true;
        };
        let left = ceiling.saturating_sub(self.down + self.up);
        if !self.full && len <= left {
            if tx {
                self.up += len
            } else {
                self.down += len
            }
            self.full = ceiling == LIMIT && left == len;
            true
        } else {
            // Never split an IP datagram. At intermediate reservations wait
            // for the runtime to confirm more durable credit.
            if ceiling == LIMIT {
                self.full = true;
            }
            false
        }
    }
}
static mut GATE: Gate = Gate {
    day: 0,
    ceiling: Some(0),
    down: 0,
    up: 0,
    full: false,
    resume: false,
};
fn gate() -> &'static mut Gate {
    unsafe { &mut *core::ptr::addr_of_mut!(GATE) }
}
#[no_mangle]
pub extern "C" fn fg_admit_ip(len: u32, tx: i32) -> i32 {
    gate().admit(len, tx != 0) as i32
}
pub fn command(m: &Message) -> Message {
    let g = gate();
    let day = u32::from_le_bytes(m.data[..4].try_into().unwrap());
    let floor = u32::from_le_bytes(m.data[4..8].try_into().unwrap());
    if day == 0 || floor > LIMIT {
        return Message::error(INVALID);
    }
    g.set(day, m.arg, floor);
    let mut r = Message::result(g.down);
    r.arg = g.up;
    r.data[0] = g.full as u8;
    r.data[1] = g.resume as u8;
    r
}
pub fn enable(mode: u32) -> u32 {
    let g = gate();
    g.resume = mode == 1 && g.full;
    if g.resume {
        0
    } else {
        mode
    }
}
pub fn transition() -> Option<i32> {
    let g = gate();
    if !g.full && g.resume {
        g.resume = false;
        return Some(1);
    }
    None
}
pub fn stop_if_full(enabled: bool) -> bool {
    let g = gate();
    if enabled && g.full {
        g.resume = true;
        true
    } else {
        false
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn both_directions_share_one_ceiling() {
        let mut g = Gate::default();
        g.set(40, LIMIT, LIMIT - 1500);
        assert!(g.admit(1000, true));
        assert!(!g.admit(501, false));
        assert!(g.full);
        assert!(!g.admit(1, true));
        g.set(39, LIMIT, 0);
        assert!(g.full);
        g.set(41, 500_000, 0);
        assert!(g.admit(1000, false));
        assert_eq!((g.down, g.up), (1000, 0));
        assert!(!g.admit(500_000, true));
        assert!(!g.full);
        g.set(41, LIMIT, 0);
        assert!(g.admit(LIMIT - 1000, true));
        assert!(g.full);
        g.set(41, u32::MAX, 0);
        assert!(g.admit(100, true));
    }
}
