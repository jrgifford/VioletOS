//! MT6765 WACS2 and MT6357 channel 0 (battery voltage).
use crate::process::policy::{percent_from_millivolts, Board, DvfsStep, Field, Opp, Reading, Regs, Sequence, Snapshot, Zone};
use crate::protocol::*;

const WRAPPER: usize = 0x09000000;
const COMMAND: usize = 0xc20;
const STATUS: usize = 0xc24;
const CLEAR: usize = 0xc28;
const ADC0: u16 = 0x1088;
const REQUEST0: u16 = 0x1110;
const POWER_CONTROL: u16 = 0x0a08;

fn read_reg(offset: usize) -> u32 {
    unsafe { ((WRAPPER + offset) as *const u32).read_volatile() }
}
fn write_reg(offset: usize, value: u32) {
    unsafe {
        ((WRAPPER + offset) as *mut u32).write_volatile(value);
        core::arch::asm!("dsb sy", options(nostack, preserves_flags));
    }
}
/// WACS2's state machine: idle, and holding a read's answer until CLEAR.
const IDLE: u32 = 0;
const VALID: u32 = 6;
fn wait(state: u32) -> Option<u32> {
    let start = unsafe { ticks() };
    loop {
        let status = read_reg(STATUS);
        let now = (status >> 16) & 7;
        if now == state {
            return Some(status);
        }
        // A read whose answer was never collected (it timed out) leaves the
        // wrapper waiting for CLEAR, and every later request would fail until
        // a restart. Collect it, as Linux's pwrap_read does.
        if state == IDLE && now == VALID {
            write_reg(CLEAR, 1);
            continue;
        }
        if unsafe { ticks().wrapping_sub(start) >= ticks_per_ms * 2 } {
            // This thread may have been preempted past the deadline: look once more.
            let status = read_reg(STATUS);
            return ((status >> 16) & 7 == state).then_some(status);
        }
    }
}
/// The watch words (platform/sel4/include/watch.h), slot 10: each access's
/// phase (1 a read asked, 2 answered, 3 a write asked, 4 done, 5 failed)
/// and address, and the wrapper's status.
fn note(phase: u32, addr: u16, status: u32) {
    watch(10, WATCH_STEP, phase << 16 | u32::from(addr), status);
}
fn pmic_read(addr: u16) -> Option<u16> {
    note(1, addr, 0);
    let Some(_) = wait(0) else {
        note(5, addr, read_reg(STATUS));
        return None;
    };
    write_reg(COMMAND, (addr as u32) << 15);
    let Some(value) = wait(VALID) else {
        note(5, addr, read_reg(STATUS));
        return None;
    };
    write_reg(CLEAR, 1);
    note(2, addr, value);
    Some(value as u16)
}
fn pmic_write(addr: u16, value: u16) -> Option<()> {
    note(3, addr, u32::from(value));
    let Some(_) = wait(0) else {
        note(5, addr, read_reg(STATUS));
        return None;
    };
    write_reg(COMMAND, 1 << 31 | (addr as u32) << 15 | value as u32);
    let done = wait(0);
    note(if done.is_some() { 4 } else { 5 }, addr, done.unwrap_or(0));
    done.map(|_| ())
}
fn ready() -> bool {
    read_reg(0xa0) & 1 != 0
        && read_reg(STATUS) & (1 << 22) != 0
        && pmic_read(0x0a).map(|id| id >> 8) == Some(0x57)
}
fn millivolts() -> Option<u32> {
    if !ready() {
        return None;
    }
    pmic_write(REQUEST0, 1)?;
    // The factory device tree requests 128 samples at 10 us per sample.
    unsafe { delay_ms(2) };
    for _ in 0..32 {
        let sample = pmic_read(ADC0)?;
        if sample & 0x8000 != 0 {
            return Some(u32::from(sample & 0x7fff) * 5400 / 32768);
        }
        unsafe { delay_ms(1) };
    }
    None
}
// Only the service thread accesses the sample cache.
static mut SAMPLE: Option<(u32, Message)> = None;
pub fn read() -> Message {
    let now = unsafe { ticks() };
    if let Some((when, previous)) = unsafe { SAMPLE } {
        if now.wrapping_sub(when) < unsafe { ticks_per_ms } * 1000 {
            return previous;
        }
    }
    let mut reply = Message::result(0);
    reply.arg = POWER_MILLIVOLTS;
    if let Some(mv) = millivolts() {
        reply.value = mv;
        let mut text = *b"BATTERY 0000 MV";
        for (i, scale) in [1000, 100, 10, 1].iter().enumerate() {
            text[i + 8] += ((mv / scale) % 10) as u8;
        }
        reply.put_text(&text);
    } else {
        reply.put_text(b"BATTERY READ FAILED");
    }
    unsafe {
        (0x09201000 as *mut u32).write_volatile(reply.value);
        SAMPLE = Some((now, reply));
    }
    reply
}
/// An estimate from the cell voltage (policy::percent_from_millivolts: a
/// generic curve, uncorrected for load), or -1 when the read failed.
pub fn battery_percent() -> i32 {
    let reply = read();
    if reply.value == 0 {
        return -1;
    }
    percent_from_millivolts(reply.value).map_or(-1, |p| p as i32)
}

// ------------------------------------------------------------ governors

// The SoC windows the supervisor maps for Power (system/supervisor/supervisor.c).
const APMIXED: usize = 0x09001000;
const MCUCFG: usize = 0x09002000;
const EFUSE: usize = 0x09003000;
const SPM: usize = 0x09004000;
/// The loader's last page (0x43fff000; the supervisor's HANDOFF_VA).
const HANDOFF: usize = 0x09fff000;
/// Power's status page; the supervisor's load meters write at 0xf00 (core 0),
/// 0xf20 (core 1, with more than one core), 0xf40 and 0xf60 (cores 2 and 3,
/// with four or more) in it.
const STATUS_PAGE: usize = 0x09201000;
fn mmio(base: usize, offset: usize) -> u32 {
    unsafe { ((base + offset) as *const u32).read_volatile() }
}

/// The CPU's clocks and supply (cpufreq.rs: the vendor's tables and
/// sequence; tested on the host by targets/moto-g-pure/test_cpufreq.rs).
#[path = "cpufreq.rs"]
pub mod cpufreq;
/// The battery thermistor's conversion.
#[path = "sensors.rs"]
pub mod sensors;
/// Suspend to RAM (the 64-bit image; the 32-bit catalog has no room).
#[cfg(target_arch = "aarch64")]
#[path = "suspend.rs"]
pub mod suspend;
/// The external bq25601 charger's policy (tested on the host by
/// targets/moto-g-pure/test_charger.rs).
#[cfg(target_arch = "aarch64")]
#[path = "charger.rs"]
pub mod charger;
#[cfg(target_arch = "aarch64")]
static mut CHARGER: charger::Charger = charger::Charger::new();
/// When the charger was last held to its rule (ticks), 0 never.
#[cfg(target_arch = "aarch64")]
static mut CHARGER_AT: u32 = 0;
/// I2C5 as the bq25601 sees it.
#[cfg(target_arch = "aarch64")]
struct I2c5;
#[cfg(target_arch = "aarch64")]
impl charger::Regs for I2c5 {
    fn read(&mut self, reg: u8) -> Option<u8> {
        let mut b = [0u8];
        i2c_xfer(I2C5, charger::ADDRESS, &[reg], &mut b).then_some(b[0])
    }
    fn write(&mut self, reg: u8, value: u8) -> bool {
        i2c_xfer(I2C5, charger::ADDRESS, &[reg, value], &mut [])
    }
}
/// Hold the charger to its rule, at most every ten seconds.
#[cfg(target_arch = "aarch64")]
fn charger_pass(temp_mc: Option<i32>) {
    let now = unsafe { ticks() };
    unsafe {
        if CHARGER_AT != 0 && now.wrapping_sub(CHARGER_AT) < ticks_per_ms * 10_000 {
            return;
        }
        CHARGER_AT = now.max(1);
        (*core::ptr::addr_of_mut!(CHARGER)).maintain(&mut I2c5, temp_mc);
    }
}
#[cfg(target_arch = "aarch64")]
pub use suspend::{execute as suspend_execute, page as suspend_page, tick as suspend_tick};
#[cfg(not(target_arch = "aarch64"))]
pub fn suspend_page(_: u32) -> Message { Message::error(EMPTY) }
#[cfg(not(target_arch = "aarch64"))]
pub fn suspend_execute(_: u32, _: u32, _: u64) -> Message { Message::error(OFFLINE) }
/// Presses the board latched: key wakes from suspend to RAM.
#[cfg(target_arch = "aarch64")]
fn key_presses() -> u32 { suspend::key_wakes() }
#[cfg(not(target_arch = "aarch64"))]
fn key_presses() -> u32 { 0 }
#[cfg(not(target_arch = "aarch64"))]
pub fn suspend_tick(_: u64, _: fn() -> u64, _: bool, _: Option<u64>) -> Option<u64> { None }
/// The factory tree's tables (tools/power_tables.py): its idle states. Its
/// operating points are the MT6765's (bin 3), not this phone's; cpufreq.rs
/// uses the vendor kernel's for the bin the eFuse names.
#[allow(dead_code)]
#[path = "power_tables.rs"]
pub mod tables;
use cpufreq::{Cpufreq, Hw, VsramRule};

/// The registers cpufreq.rs drives, through the windows above and the PMIC wrapper.
struct Soc;
impl Hw for Soc {
    fn apmixed(&mut self, offset: usize) -> u32 {
        mmio(APMIXED, offset)
    }
    fn set_apmixed(&mut self, offset: usize, value: u32) {
        unsafe {
            ((APMIXED + offset) as *mut u32).write_volatile(value);
            core::arch::asm!("dsb sy", "isb", options(nostack, preserves_flags));
        }
    }
    fn mcucfg(&mut self, offset: usize) -> u32 {
        mmio(MCUCFG, offset)
    }
    fn set_mcucfg(&mut self, offset: usize, value: u32) {
        unsafe {
            ((MCUCFG + offset) as *mut u32).write_volatile(value);
            core::arch::asm!("dsb sy", "isb", options(nostack, preserves_flags));
        }
    }
    fn pmic(&mut self, addr: u16) -> Option<u16> {
        pmic_read(addr)
    }
    fn set_pmic(&mut self, addr: u16, value: u16) -> Option<()> {
        pmic_write(addr, value)
    }
    fn delay_us(&mut self, us: u32) {
        // The 13 MHz counter, whatever the CPU's clock (it may be on the crystal).
        let start = crate::process::counter();
        let ticks = u64::from(us) * 13 + 1;
        while crate::process::counter().wrapping_sub(start) < ticks {}
    }
}

extern "C" {
    /// runtime/transport.c: Power's own priority (it may go up to 200).
    fn set_own_priority(prio: u32) -> i32;
}
/// Run `f` above every other thread (the Open Runtime and Touch wake at 150,
/// Radio holds the CPU at 160): a clock change runs a domain from the
/// crystal for about 25 us and must not be preempted there, where whatever
/// ran next would crawl at 13 MHz. Back to 155, Power's priority (above the
/// Open Runtime and apps, so the governor runs while they are busy;
/// supervisor.c), after.
fn held<T>(f: impl FnOnce() -> T) -> T {
    unsafe { set_own_priority(200) };
    let r = f();
    unsafe { set_own_priority(155) };
    r
}

/// VSRAM_PROC follows VPROC 100 mV above it, never below where the
/// bootloader keeps it (0.9 V with VPROC at 0.8 V, read on this phone) and
/// never above 1.125 V.
pub const VSRAM: VsramRule = VsramRule { above_uv: 100_000, min_uv: 900_000, max_uv: 1_125_000 };

/// The battery's trip points, milli-degrees C: throttle from 42 C, hard
/// from 47 C, power off at 60 C (where MediaTek's battery driver stops). The
/// SoC's own sensors are not read (README: Thermal).
pub const ZONE: Zone = Zone { warm: 42_000, hot: 47_000, critical: 60_000, hysteresis: 3_000 };

/// Why the handset has no frequency scaling this boot, for `power hw 5`.
pub const NO_DEVINFO: u32 = 1;
pub const REFUSED: u32 = 0x10; // + cpufreq::Refusal as u32
pub const LL_NOT_PARKED: u32 = 2;
pub const START_FAILED: u32 = 3;
pub const NOT_IN_THIS_IMAGE: u32 = 4;
/// The eFuse words name no bin, or one whose tables have not run on hardware.
pub const UNCHECKED_BIN: u32 = 5;

// Only the service thread touches the governor's state.
static mut OPPS: [Opp; 16] = [Opp { khz: 0, uv: 0 }; 16];
static mut USABLE: usize = 0;

pub struct Hardware {
    pub dvfs: Option<Cpufreq>,
    /// 0, or why there is no scaling (NO_DEVINFO, REFUSED + reason, ...).
    pub why: u32,
    pub level: u32,
    /// The load meters' counts at the last look (sensors.rs `Meter`): core 0's,
    /// core 1's (the app in front's; none with one core), cores 2 and 3's
    /// (Storage and Radio; none with fewer than four).
    meter: [sensors::Meter; sensors::METERS],
    pub last_temp_sample: u32,
    /// Milliseconds spent at each point, frequency changes made, and when
    /// the current point was entered (`power hw 8`, `9`).
    residency: [u32; 16],
    changes: u32,
    entered: u64,
}

/// The two eFuse words the speed bin comes from, from the devinfo words the
/// loader keeps (cpufreq.rs `devinfo_bin_words`), or None without them.
fn bin_words() -> Option<(u32, u32)> {
    let mut w = [0u32; 16];
    for (i, v) in w.iter_mut().enumerate() {
        *v = unsafe { ((HANDOFF + 0xf60 + 4 * i) as *const u32).read_volatile() };
    }
    cpufreq::devinfo_bin_words(&w)
}

impl Hardware {
    /// Read what the bootloader left, and if it all checks out, take the
    /// clocks and supply to the slowest point; the governor goes from there.
    pub fn start() -> Self {
        let mut hw = Hardware { dvfs: None, why: 0, level: 0, meter: core::array::from_fn(|_| sensors::Meter::new()), last_temp_sample: 0, residency: [0; 16], changes: 0, entered: 0 };
        // The 32-bit image does not scale: its catalog has no room for the
        // tables (and it has not been run with them).
        if cfg!(target_arch = "arm") {
            hw.why = NOT_IN_THIS_IMAGE;
            return hw;
        }
        let Some((segment, ly)) = bin_words() else {
            hw.why = NO_DEVINFO;
            return hw;
        };
        let Some(level) = cpufreq::checked_level(segment, ly) else {
            hw.why = UNCHECKED_BIN;
            hw.level = cpufreq::cpu_level(segment, ly).map_or(0xff, |l| l as u32);
            return hw;
        };
        hw.level = level as u32;
        let mut regs = Soc;
        let mut c = match Cpufreq::start(&mut regs, level, Some(VSRAM)) {
            Ok(c) => c,
            Err(e) => {
                hw.why = REFUSED + e as u32;
                return hw;
            }
        };
        if !held(|| c.park_ll(&mut regs)) {
            hw.why = LL_NOT_PARKED;
            return hw;
        }
        let slowest = c.l_table()[0];
        if !held(|| c.set_point(&mut regs, 0)) || !c.set_supply(&mut regs, slowest.uv) {
            // Wherever it stopped, the supply carries the clocks; leave it there.
            hw.why = START_FAILED;
            return hw;
        }
        unsafe {
            let opps = &mut *core::ptr::addr_of_mut!(OPPS);
            for (o, p) in opps.iter_mut().zip(c.l_table()) {
                *o = Opp { khz: p.khz, uv: p.uv };
            }
            USABLE = c.top() + 1;
        }
        hw.dvfs = Some(c);
        #[cfg(target_arch = "aarch64")]
        suspend::start();
        hw
    }

    /// The point the governor starts at (the slowest, set by `start`).
    pub fn start_point(&self) -> usize {
        0
    }

    /// CPU load from the supervisor's meters (system/supervisor/loadmeter.h),
    /// each read under its sequence number; the arithmetic is sensors.rs
    /// `Meter`. The governor follows the busiest of core 0 (the services and
    /// the Open Runtime), core 1 (the app in front) and cores 2 and 3
    /// (Storage, Radio and the background apps there).
    fn meter_load(&mut self) -> Option<u32> {
        let now = crate::process::now_ms();
        let mut load = [None; sensors::METERS];
        for (i, meter) in self.meter.iter_mut().enumerate() {
            let count = sensors::meter_snapshot(|| sensors::meter_read(i, |w| unsafe { (STATUS_PAGE as *const u32).add(w).read_volatile() }));
            load[i] = meter.load(now, count);
        }
        sensors::busiest(&load)
    }
}

impl Board for Hardware {
    fn temperature(&mut self) -> Reading {
        if !ready() {
            return Reading::Failed;
        }
        let sample = auxadc(3);
        self.last_temp_sample = sample;
        let mc = sensors::battery_mc(sample as u16);
        #[cfg(target_arch = "aarch64")]
        charger_pass(mc);
        match mc {
            Some(mc) => Reading::Ok(mc),
            None => Reading::Failed,
        }
    }
    fn load_percent(&mut self) -> Option<u32> {
        self.meter_load()
    }
    fn opps(&self) -> &'static [Opp] {
        if self.dvfs.is_none() {
            return &[];
        }
        unsafe {
            let opps: &'static [Opp; 16] = &*core::ptr::addr_of!(OPPS);
            &opps[..USABLE]
        }
    }
    fn apply(&mut self, step: DvfsStep) -> bool {
        if cfg!(target_arch = "arm") {
            return false;
        }
        let Some(c) = self.dvfs.as_mut() else { return false };
        match step {
            DvfsStep::Voltage(uv) => c.set_supply(&mut Soc, uv),
            DvfsStep::Frequency(khz) => match c.l_table().iter().position(|p| p.khz == khz) {
                Some(i) => {
                    let from = c.index;
                    let ok = held(|| c.set_point(&mut Soc, i));
                    let now = crate::process::now_ms();
                    self.residency[from] = self.residency[from].wrapping_add(now.saturating_sub(self.entered) as u32);
                    self.entered = now;
                    self.changes = self.changes.wrapping_add(1);
                    ok
                }
                None => false,
            },
        }
    }
    fn dvfs_off(&mut self) -> bool {
        if cfg!(target_arch = "arm") {
            return true;
        }
        match self.dvfs.as_mut() {
            Some(c) => held(|| c.restore(&mut Soc)),
            None => true,
        }
    }
    // cpufreq.rs's count of where the clocks are (after `off`, LK's point).
    fn dvfs_point(&self) -> Option<usize> {
        self.dvfs.as_ref().map(|c| c.index)
    }
    fn power(&mut self, value: u32) -> bool { command(value).op == OK }
    // The panel, its backlight and the touch controller are Display's and
    // Touch's; nothing here is known to be safe to switch off with them.
    fn screen_peripherals(&mut self, _: bool) {}
    fn publish(&mut self, _: &Snapshot) {}
}

/// cpu0's clock in kHz, measured: a chain of 64 dependent adds per pass (one
/// cycle each on a Cortex-A53) timed against the 13 MHz counter; the fastest
/// of `runs`, so a preemption only costs a run.
pub fn measure_khz(runs: u32) -> u32 {
    let mut best = u64::MAX;
    for _ in 0..runs {
        let start = crate::process::counter();
        let mut x: usize = 0;
        for _ in 0..1024 {
            unsafe {
                // Sixty-four adds written out, not `.rept 64`: LLVM sizes inline assembly by its
                // lines, and in Thumb a short branch it placed around three lines cannot span
                // the 256 bytes they assemble to ("out of range pc-relative fixup value").
                macro_rules! x4 { ($s:expr) => { concat!($s, $s, $s, $s) } }
                core::arch::asm!(x4!(x4!(x4!("add {x}, {x}, #1\n"))), x = inout(reg) x, options(nomem, nostack));
            }
        }
        core::hint::black_box(x);
        best = best.min(crate::process::counter().wrapping_sub(start));
    }
    (64 * 1024 * 13_000u64 / best.max(1)) as u32
}
fn auxadc(channel: u16) -> u32 {
    if pmic_write(REQUEST0, 1 << channel).is_none() {
        return 0;
    }
    for _ in 0..20 {
        unsafe { delay_ms(1) };
        if let Some(v) = pmic_read(ADC0 + 2 * channel) {
            if v & 0x8000 != 0 {
                return u32::from(v);
            }
        }
    }
    0
}
/// I2C5, the bq25601 charger's bus, as the supervisor maps it into Power.
#[cfg(target_arch = "aarch64")]
const I2C5: usize = 0x09005000;
/// One polled MediaTek I2C transaction (i2c-mtk.c, register map version 2, as
/// audio.rs drives I2C0): write `out`, then, if `input` is not empty, with a
/// repeated start read `input`.
#[cfg(target_arch = "aarch64")]
fn i2c_xfer(base: usize, addr: u8, out: &[u8], input: &mut [u8]) -> bool {
    let read = !input.is_empty();
    let w = |off: usize, v: u32| unsafe {
        ((base + off) as *mut u32).write_volatile(v);
        core::arch::asm!("dsb sy", options(nostack, preserves_flags));
    };
    let r = |off: usize| unsafe { ((base + off) as *const u32).read_volatile() };
    w(0xe8, 0x28); // DEBUGCTRL
    w(0x48, 0x0404); // CLOCK_DIV
    // CONTROL: ack error detection and clock stretching; a read adds the
    // direction change and the repeated start.
    w(0x10, 0x20 | 0x08 | if read { 0x10 | 0x02 } else { 0 });
    w(0x28, 0x8001); // EXT_CONF
    w(0x1c, 0x0a); // DELAY_LEN
    w(0x34, 0x0003); // IO_CONFIG: open drain
    w(0x20, (7 << 8) | 63); // TIMING: the slowest divider pair, under 30 kHz
    w(0x2c, (7 << 6) | 63); // LTIMING
    w(0x30, 0); // HS
    w(0x04, u32::from(addr) << 1); // SLAVE_ADDR
    w(0x0c, 0x1ff); // INTR_STAT
    w(0x38, 1); // FIFO_ADDR_CLR
    w(0x08, 0x2f | 0x100 | 0x20); // INTR_MASK
    w(0x14, out.len() as u32); // TRANSFER_LEN
    if read {
        w(0x44, input.len() as u32); // TRANSFER_LEN_AUX
        w(0x18, 2); // TRANSAC_LEN
    } else {
        w(0x18, 1);
    }
    for &b in out {
        unsafe { (base as *mut u8).write_volatile(b) };
    }
    w(0x40, 1); // MCU_INTR
    w(0x24, 1); // START
    let start = unsafe { ticks() };
    let mut stat;
    loop {
        stat = r(0x0c) & 0x1ff;
        if stat != 0 || unsafe { ticks().wrapping_sub(start) >= ticks_per_ms * 20 } {
            break;
        }
    }
    w(0x0c, 0x1ff);
    // Completion alone; any of ACKERR, HS NACK, arbitration, timeout or bus error fails.
    if stat & 0x16e != 0 || stat & 1 == 0 {
        w(0x38, 1);
        return false;
    }
    for b in input.iter_mut() {
        *b = unsafe { (base as *const u8).read_volatile() };
    }
    true
}
/// The fuel gauge's latched current and charge (MT6357 FGADC, as Linux's
/// mt6357_gauge.c reads them): raw words.
#[cfg_attr(not(target_arch = "aarch64"), allow(dead_code))]
fn gauge_raw() -> [u32; 3] {
    let mut out = [0; 3];
    if pmic_write(0xd0a, 1).is_none() {
        return out;
    }
    for _ in 0..1000 {
        if pmic_read(0xd0a).is_some_and(|v| v & 0x8000 != 0) {
            break;
        }
    }
    out[0] = pmic_read(0xd8a).map_or(0, u32::from);
    out[1] = pmic_read(0xd12).map_or(0, u32::from);
    out[2] = pmic_read(0xd14).map_or(0, u32::from);
    let _ = pmic_write(0xd0a, 8);
    for _ in 0..1000 {
        if pmic_read(0xd0a).is_some_and(|v| v & 0x8000 == 0) {
            break;
        }
    }
    let _ = pmic_write(0xd0a, 0);
    out
}
/// GET POWER POWER_HW|page: twelve raw words of the power hardware (value,
/// arg, data, tail), for `power hw` in /dev/violet/sys (Runtime passes it
/// from the Open Runtime only, which allows the cable and system apps). It
/// changes no clock or supply, but it is not free of writes: pages 3 and 7
/// start AUXADC conversions and page 3 latches the fuel gauge (PMIC
/// writes); pages 2 and 5 time the CPU in a busy loop. Pages:
/// 0 the PLLs and dividers (L, LL, CCI); 1 VPROC and VSRAM_PROC; 2 eFuse,
/// MAINPLL, SPM power status and cpu0's measured clock; 3 the AUXADC
/// channels, the fuel gauge and the battery; 4 which supplies are on; 5 the
/// governor (bin, why not, point, supplies, boot clocks, load, battery
/// temperature); 6 the load meter; 7 the charger; 8-9 the time at each
/// point and the changes made; 10-11 the loader's devinfo; 12-16 the I2C
/// devices LK's device tree names (the first fifteen); 17 the bq25601
/// charger's registers; 18 Power's hold on it (charger.rs).
pub fn hw_page(board: &mut Hardware, page: u32) -> Message {
    let words: [u32; 12] = match page {
        // Raw bring-up pages: the 64-bit image only (the 32-bit catalog is full).
        #[cfg(target_arch = "aarch64")]
        0 => [
            mmio(APMIXED, 0x21c), mmio(APMIXED, 0x220), mmio(APMIXED, 0x228),
            mmio(APMIXED, 0x20c), mmio(APMIXED, 0x210), mmio(APMIXED, 0x218),
            mmio(APMIXED, 0x22c), mmio(APMIXED, 0x230), mmio(APMIXED, 0x238),
            mmio(MCUCFG, 0x7a0), mmio(MCUCFG, 0x7a4), mmio(MCUCFG, 0x7c0),
        ],
        // Raw bring-up pages: the 64-bit image only (the 32-bit catalog is full).
        #[cfg(target_arch = "aarch64")]
        1 if ready() => {
            let mut w = [0; 12];
            for (i, a) in [0x1488u16, 0x14aa, 0x14a2, 0x14a4, 0x1490, 0x1496, 0x19b2, 0x19fa, 0x19cc, 0x19ce, 0x19ba, 0x19c0].into_iter().enumerate() {
                w[i] = pmic_read(a).map_or(0, u32::from);
            }
            w
        }
        // Raw bring-up pages: the 64-bit image only (the 32-bit catalog is full).
        #[cfg(target_arch = "aarch64")]
        2 => [
            mmio(EFUSE, 0x78), mmio(EFUSE, 0x210), mmio(EFUSE, 0x1c), mmio(EFUSE, 0x190),
            mmio(EFUSE, 0x194), mmio(EFUSE, 0x198), mmio(APMIXED, 0x23c), mmio(APMIXED, 0x240),
            mmio(APMIXED, 0x44), mmio(SPM, 0x180), mmio(SPM, 0x184), measure_khz(8),
        ],
        // Raw bring-up pages: the 64-bit image only (the 32-bit catalog is full).
        #[cfg(target_arch = "aarch64")]
        3 if ready() => {
            let g = gauge_raw();
            [
                auxadc(3), auxadc(4), auxadc(5), auxadc(6), auxadc(7), auxadc(11),
                pmic_read(0xd08).map_or(0, u32::from), g[0], g[1], g[2],
                pmic_read(0x0008).map_or(0, u32::from), millivolts().unwrap_or(0),
            ]
        }
        // Raw bring-up pages: the 64-bit image only (the 32-bit catalog is full).
        #[cfg(target_arch = "aarch64")]
        4 if ready() => {
            // Which supplies are on: bit 15 of each LDO's status word, bit 0 of each buck's.
            const LDOS: [u16; 24] = [0x1a16, 0x1916, 0x1a2a, 0x1a3e, 0x1a52, 0x1b2c, 0x1b96, 0x1a66, 0x1a7a, 0x1a96, 0x1aaa, 0x1b42, 0x192a,
                0x193e, 0x1952, 0x1966, 0x197a, 0x1abe, 0x1ad2, 0x1996, 0x1ae6, 0x1afa, 0x1b16, 0x19ac];
            const BUCKS: [u16; 5] = [0x1624, 0x15a4, 0x1524, 0x14a4, 0x1694];
            let mut on = 0u32;
            for (i, a) in LDOS.iter().enumerate() {
                on |= u32::from(pmic_read(*a).is_some_and(|v| v & 0x8000 != 0)) << i;
            }
            let mut bucks = 0u32;
            for (i, a) in BUCKS.iter().enumerate() {
                bucks |= u32::from(pmic_read(*a).is_some_and(|v| v & 1 != 0)) << i;
            }
            [on, bucks, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
        }
        5 => {
            let (index, vproc, vsram, b) = board.dvfs.as_ref().map_or((0, 0, 0, Default::default()), |c| (c.index as u32, c.vproc_uv, c.vsram_uv, c.boot));
            let b: cpufreq::Boot = b;
            [board.level, board.why, index, vproc, vsram, b.l_khz, b.cci_khz, b.ll_khz, b.vproc_uv, measure_khz(4),
             sensors::busiest(&board.meter.each_ref().map(|m| m.last())).unwrap_or(u32::MAX), board.last_temp_sample]
        }
        #[cfg(target_arch = "aarch64")]
        8 | 9 => {
            // Time at each point (ms; the current one up to now) and the changes made.
            let mut r = board.residency;
            if let Some(c) = board.dvfs.as_ref() {
                r[c.index] = r[c.index].wrapping_add(crate::process::now_ms().saturating_sub(board.entered) as u32);
            }
            let mut w = [0; 12];
            if page == 8 {
                w[0] = board.changes;
                w[1..12].copy_from_slice(&r[..11]);
            } else {
                w[..5].copy_from_slice(&r[11..]);
                w[5] = board.dvfs.as_ref().map_or(0, |c| c.index as u32);
            }
            w
        }
        6 => {
            // The supervisor's load meters (system/supervisor/loadmeter.h): core
            // 0's six words, the time, core 1's first five (seq, runs, window, busy low).
            let m = (STATUS_PAGE + sensors::METER_OFFSET) as *const u32;
            let mut w = [0; 12];
            for (i, v) in w.iter_mut().take(6).enumerate() {
                *v = unsafe { m.add(i).read_volatile() };
            }
            w[6] = crate::process::now_ms() as u32;
            for i in 0..5 {
                w[7 + i] = unsafe { m.add(8 + i).read_volatile() };
            }
            w
        }
        // Raw bring-up pages: the 64-bit image only (the 32-bit catalog is full).
        #[cfg(target_arch = "aarch64")]
        7 if ready() => {
            // The charger's control words, ISENSE and BATSNS.
            let mut w = [0; 12];
            for (i, a) in [0xb88u16, 0xb8a, 0xb8c, 0xb9a, 0xa88].into_iter().enumerate() {
                w[i] = pmic_read(a).map_or(0, u32::from);
            }
            w[5] = auxadc(1);
            w[6] = auxadc(0);
            w
        }
        // The bq25601 charger: 17 its registers 0x00-0x0b (0xffffffff where
        // the bus did not answer), 18 Power's hold on it (charger.rs).
        #[cfg(target_arch = "aarch64")]
        17 => {
            let mut w = [u32::MAX; 12];
            for (reg, v) in w.iter_mut().enumerate() {
                if let Some(b) = charger::Regs::read(&mut I2c5, reg as u8) {
                    *v = u32::from(b);
                }
            }
            w
        }
        #[cfg(target_arch = "aarch64")]
        18 => {
            let c = unsafe { &*core::ptr::addr_of!(CHARGER) };
            [c.state as u32, c.writes, c.failures, u32::from(c.reg01), u32::from(c.reg04), 0, 0, 0, 0, 0, 0, 0]
        }
        // Raw bring-up pages: the 64-bit image only (the 32-bit catalog is full).
        #[cfg(target_arch = "aarch64")]
        12..=16 => {
            // The loader's list of LK's I2C devices (boot/loader/loader.c i2c_handoff).
            let mut w = [0; 12];
            let base = HANDOFF + 0xe00 + (page as usize - 12) * 48;
            for (i, v) in w.iter_mut().enumerate() {
                *v = unsafe { ((base + 4 * i) as *const u32).read_volatile() };
            }
            w
        }
        // Raw bring-up pages: the 64-bit image only (the 32-bit catalog is full).
        #[cfg(target_arch = "aarch64")]
        10 | 11 => {
            // The loader's devinfo words, in two pages of twelve and four.
            let mut w = [0; 12];
            let base = HANDOFF + 0xf60 + if page == 10 { 0 } else { 48 };
            for (i, v) in w.iter_mut().enumerate().take(if page == 10 { 12 } else { 4 }) {
                *v = unsafe { ((base + 4 * i) as *const u32).read_volatile() };
            }
            w
        }
        _ => return Message::error(EMPTY),
    };
    let mut r = Message::result(words[0]).with_arg(words[1]);
    for (i, w) in words[2..10].iter().enumerate() {
        r.data[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
    }
    r.tail[..4].copy_from_slice(&words[10].to_le_bytes());
    r.tail[4..].copy_from_slice(&words[11].to_le_bytes());
    r
}
/// The power key: MT6357 TOPSTATUS bit 1 (PWRKEY_DEB), 0 while pressed, as in
/// Linux's mtk-pmic-keys. One wrapper read, so the Open Runtime can poll it.
const TOPSTATUS: u16 = 0x0024;
pub fn key() -> Message {
    if read_reg(0xa0) & 1 == 0 || read_reg(STATUS) & (1 << 22) == 0 {
        return Message::error(OFFLINE);
    }
    match pmic_read(TOPSTATUS) {
        Some(top) => Message::result(u32::from(top & (1 << 1) == 0)).with_arg(key_presses()),
        None => Message::error(OFFLINE),
    }
}
pub fn command(value: u32) -> Message {
    match value {
        // Runtime blanks scanout and consumes the first touch on wake.
        0 | 1 => Message::result(value),
        2 if ready() => {
            if let Some(control) = pmic_read(POWER_CONTROL) {
                if control & 1 != 0 && pmic_write(POWER_CONTROL, control & !1).is_some() {
                    return Message::result(value);
                }
            }
            Message::error(OFFLINE)
        }
        _ => Message::error(OFFLINE),
    }
}

// Radio requests are serialized by the Power process. Preserve the inherited
// state of each masked field, including rails already enabled by firmware.
// The sequence itself (order, save, verify, reverse restore) is
// policy::Sequence, tested on the host against these same fields.
const RADIO_FIELDS: [Field;5] = [
    Field {addr:0x1a58,mask:1,on:1},           // VCN18
    Field {addr:0x1c1c,mask:3 << 8,on:1 << 8}, // 3.3 V selector, as in mt6357-regulator.c
    Field {addr:0x1b1c,mask:1,on:1},           // VCN33 shared analog supply
    Field {addr:0x0788,mask:7 << 3,on:1 << 5}, // XO_WCN manual mode, enabled
    Field {addr:0x1b88,mask:1,on:1},           // VCN28
];
struct Pmic;
impl Regs for Pmic {
    fn read(&mut self, addr: u16) -> Option<u16> { pmic_read(addr) }
    fn write(&mut self, addr: u16, value: u16) -> Option<()> { pmic_write(addr, value) }
    fn settle(&mut self) { unsafe { delay_ms(1) } }
}
// Only the service thread uses the saved rail state.
static mut RAILS: Sequence = Sequence::new();
fn rails() -> &'static mut Sequence {
    unsafe { &mut *core::ptr::addr_of_mut!(RAILS) }
}
fn restore_rails() -> Option<()> {
    rails().restore(&RADIO_FIELDS, &mut Pmic)
}
fn enable_rails() -> Option<()> {
    if !ready() || rails().active() != 0 {return None;}
    // Never change an active consumer's voltage.
    if pmic_read(0x1b2c)? & 0x8000 != 0 && pmic_read(0x1c1c)? & 0x300 != 0x100 {
        return None;
    }
    rails().enable(&RADIO_FIELDS, &mut Pmic)?;
    let mut status=0;
    for (i,addr) in [0x1a66,0x1b2c,0x1b96].into_iter().enumerate() {
        status |= u32::from(pmic_read(addr)? >> 15) << i;
    }
    unsafe { (0x09201004 as *mut u32).write_volatile(status); }
    (status==7).then_some(())
}
pub fn radio_rails(enable: bool) -> Message {
    if enable && enable_rails().is_some() {return Message::result(1);}
    let restored=restore_rails().is_some();
    if !enable && restored {Message::result(0)} else {Message::error(OFFLINE)}
}

pub fn usb_supply() -> Message {
    // MT6357 VUSB33 enable and physical regulator acknowledgement.
    if let Some(original)=pmic_read(0x199c) {
        if original&1 != 0 || pmic_write(0x199c,original|1).is_some() {
            for _ in 0..20 {
                if pmic_read(0x19ac).is_some_and(|v|v&0x8000!=0) {return Message::result(1);}
                unsafe { delay_ms(1) };
            }
        }
    }
    Message::error(OFFLINE)
}

// MT6357 RTC, from Motorola's drivers/misc/mediatek/rtc/mt6357 and
// include/linux/mfd/mt6357/registers.h. The bootloader enters fastboot when
// RTC_PDN1 bit 13 is set, which is how rtc_mark_fast() requests it.
const RTC_BBPU: u16 = 0x0588;
const RTC_PDN1: u16 = 0x05b4;
const RTC_PROT: u16 = 0x05bc;
const RTC_WRTGR: u16 = 0x05c2;
const RTC_FAST_BOOT: u16 = 1 << 13;
fn rtc_commit() -> Option<()> {
    pmic_write(RTC_WRTGR, 1)?;
    for _ in 0..500 {
        if pmic_read(RTC_BBPU)? & (1 << 6) == 0 {
            return Some(());
        }
        unsafe { delay_ms(1) };
    }
    None
}
fn set_fastboot(enable: bool) -> Option<()> {
    if !ready() {
        return None;
    }
    for key in [0x586a, 0x9136] {
        pmic_write(RTC_PROT, key)?;
        rtc_commit()?;
    }
    let pdn1 = pmic_read(RTC_PDN1)?;
    let wanted = if enable { pdn1 | RTC_FAST_BOOT } else { pdn1 & !RTC_FAST_BOOT };
    pmic_write(RTC_PDN1, wanted)?;
    rtc_commit()?;
    (pmic_read(RTC_PDN1)? == wanted).then_some(())
}
pub fn fastboot_mark(enable: bool) -> Message {
    match set_fastboot(enable) {
        Some(()) => Message::result(u32::from(enable)),
        None => Message::error(OFFLINE),
    }
}

// Audio reaches the PMIC through Power, which serializes every wrapper access.
// Audio may read and write the MT6357 audio block (AUD_TOP, AUDDEC, AUDENC,
// ACCDET and ZCD at 0x2080-0x233e) and only the named bits elsewhere: the
// 26 MHz audio clock buffer, the audio link pad modes and directions, and their Schmitt
// triggers. Everything else, including every regulator, is refused.
const AUDIO_BLOCK: core::ops::RangeInclusive<u16> = 0x2080..=0x233e;
const AUDIO_FIELDS: [(u16, u16); 10] = [
    (0x0024, 0x0000), // TOPSTATUS: read only (power and home key)
    (0x07ac, 0x2000), // DCXO_CW14 XO_AUDIO_EN_M
    (0x00b6, 0xffff), // GPIO_MODE2: audio MOSI pads
    (0x00b8, 0xffff), // GPIO_MODE2_SET
    (0x00ba, 0xffff), // GPIO_MODE2_CLR
    (0x00bc, 0xffff), // GPIO_MODE3: audio MISO pads (microphone)
    (0x00be, 0xffff), // GPIO_MODE3_SET
    (0x00c0, 0xffff), // GPIO_MODE3_CLR
    (0x0088, 0xff00), // GPIO_DIR0: audio MOSI and MISO pad directions
    (0x002c, 0x0ff0), // SMT_CON1: audio pad Schmitt triggers
];
// Camera may switch the MT6357 camera LDOs and nothing else: VCAMIO (1.8 V,
// the sensors' I/O), VCAMD (the rear and front sensors' core, 1.0-1.8 V) and
// VCAMA (2.8 V analog for the third sensor), with the voltage selectors of the
// last two. Their status registers are read only.
const CAMERA_FIELDS: [(u16, u16); 8] = [
    (0x1a9c, 0x0001), // LDO_VCAMIO_CON0: enable
    (0x1aaa, 0x0000), // LDO_VCAMIO_CON1: status
    (0x1a88, 0x0001), // LDO_VCAMD_CON0: enable
    (0x1a96, 0x0000), // LDO_VCAMD_CON1: status
    (0x1c94, 0x0f00), // VCAMD_ANA_CON0: voltage
    (0x1a6c, 0x0001), // LDO_VCAMA_CON0: enable
    (0x1a7a, 0x0000), // LDO_VCAMA_CON1: status
    (0x1c8c, 0x0f00), // VCAMA_ANA_CON0: voltage
];
pub fn camera_pmic(op: u32, addr: u32, arg: u32) -> Message {
    let Ok(addr) = u16::try_from(addr) else { return Message::error(DENIED) };
    let Some(&(_, mask)) = CAMERA_FIELDS.iter().find(|f| f.0 == addr) else {
        return Message::error(DENIED);
    };
    pmic_access(op, addr, arg, mask)
}
/// GET reads `addr`. EXECUTE writes `arg & 0xffff` under the mask in its high half.
pub fn audio_pmic(op: u32, addr: u32, arg: u32) -> Message {
    let Ok(addr) = u16::try_from(addr) else { return Message::error(DENIED) };
    let allowed = if AUDIO_BLOCK.contains(&addr) && addr & 1 == 0 {
        0xffff
    } else if let Some(&(_, mask)) = AUDIO_FIELDS.iter().find(|f| f.0 == addr) {
        mask
    } else {
        return Message::error(DENIED);
    };
    pmic_access(op, addr, arg, allowed)
}
fn pmic_access(op: u32, addr: u16, arg: u32, allowed: u16) -> Message {
    if !ready() {
        return Message::error(OFFLINE);
    }
    if op == EXECUTE {
        let mask = (arg >> 16) as u16;
        if mask & !allowed != 0 || mask == 0 {
            return Message::error(DENIED);
        }
        let value = arg as u16 & mask;
        // Set and clear registers act on written ones, so write them directly.
        let write = if matches!(addr, 0x00b8 | 0x00ba | 0x00be | 0x00c0) {
            Some(value)
        } else {
            pmic_read(addr).map(|old| (old & !mask) | value)
        };
        if write.and_then(|v| pmic_write(addr, v)).is_none() {
            return Message::error(OFFLINE);
        }
    }
    match pmic_read(addr) {
        Some(v) => Message::result(u32::from(v)),
        None => Message::error(OFFLINE),
    }
}
