//! Meter is an optional built-in app. Only Settings can grant or revoke its
//! narrow control. Credit is persisted BEFORE Radio can spend it.
use super::*;
const FILE: &str = "/data/.cellmeter";
const LIMIT: u32 = 100_000_000;
const BLOCK: u32 = 500_000;

#[derive(Default)]
pub(super) struct Meter {
    installed: Option<bool>,
    loaded: bool,
    synced: bool,
    allowed: bool,
    day: u32,
    floor: u32,
    ceiling: u32,
    pending: Option<(String, u32)>,
    used: u32,
    full: bool,
    applied: bool,
    next: u64,
    failed: bool,
}
impl Meter {
    fn load(&mut self, fs: &Files, day: u32) {
        if !*self
            .installed
            .get_or_insert_with(|| fs.stat("/etc/cell-meter").is_some())
            || self.loaded
        {
            return;
        }
        let saved = fs.with(FILE, |d| String::from_utf8_lossy(d).into_owned());
        if let Some(line) = saved {
            let mut w = line.split_whitespace();
            let (Some(allow @ ("0" | "1")), Some(d), Some(n), None) = (
                w.next(),
                w.next().and_then(|v| v.parse::<u32>().ok()),
                w.next().and_then(|v| v.parse::<u32>().ok()),
                w.next(),
            ) else {
                self.failed = true;
                return;
            };
            if n > LIMIT || d == 0 {
                self.failed = true;
                return;
            }
            self.allowed = allow == "1";
            self.day = d;
            self.floor = n;
            self.ceiling = n;
            self.used = n;
        } else if {
            #[cfg(target_os = "none")]
            let absent = fs.absent(FILE);
            #[cfg(not(target_os = "none"))]
            let absent = fs.stat(FILE).is_none();
            absent
        } {
            self.day = day;
        } else {
            return;
        }
        self.loaded = true;
    }
    fn persist(&mut self, fs: &mut Files, next: u32, now: u32) -> bool {
        let text = format!("{} {} {}\n", self.allowed as u8, self.day, next);
        if !fs.replace(FILE, text.as_bytes(), now) {
            self.failed = true;
            return false;
        }
        self.pending = Some((text, next));
        true
    }
    fn credit(&mut self, fs: &mut Files, day: u32, now: u32, synced: bool) {
        if let Some((text, next)) = &self.pending {
            if !fs.saved(FILE, text.as_bytes()) {
                return;
            }
            self.ceiling = *next;
            self.pending = None;
        }
        if synced && day > self.day {
            self.day = day;
            self.floor = 0;
            self.used = 0;
            self.ceiling = 0;
            self.full = false;
            self.applied = false;
        }
        if self.allowed && self.ceiling < LIMIT && self.ceiling.saturating_sub(self.used) < 125_000
        {
            self.persist(fs, (self.ceiling + BLOCK).min(LIMIT), now);
        }
    }
}

impl Wifi {
    pub fn meter_due(&self, now: u64) -> bool {
        self.cell.meter.installed != Some(false) && now >= self.cell.meter.next
    }
    pub fn tick_meter(&mut self, fs: &mut Files, now: u64, day: u32, synced: bool) {
        let m = &mut self.cell.meter;
        m.next = now + 250_000_000;
        m.load(fs, day);
        m.synced = synced;
        if !m.loaded || !self.cell.restored || m.failed {
            return;
        }
        m.credit(fs, day, self.wall_s as u32, synced);
        if m.pending.is_some()
            || (!m.allowed && m.applied)
            || self.cell.job.is_some()
            || !self.cell.queue.is_empty()
        {
            return;
        }
        let mut msg = Message::new(EXECUTE, CELLULAR, CELL_CMD_METER).with_arg(if m.allowed {
            m.ceiling
        } else {
            u32::MAX
        });
        msg.data[..4].copy_from_slice(&m.day.to_le_bytes());
        msg.data[4..8].copy_from_slice(&m.floor.to_le_bytes());
        self.cell.queue.push_back((CellStep::Meter, msg));
        self.poll_cell();
    }
    pub fn meter_reply(&mut self, r: &Message) {
        let m = &mut self.cell.meter;
        if r.op != OK {
            m.applied = false;
            return;
        }
        m.used = r.value.saturating_add(r.arg);
        m.full = r.data[0] != 0;
        m.applied = true;
    }
    pub fn meter_cmd(&mut self, fs: &mut Files, settings: bool, verb: Option<&str>) -> String {
        let m = &mut self.cell.meter;
        if m.installed != Some(true) {
            return String::from("error unavailable\n");
        }
        match verb {
            None => format!(
                "allowed={} ready={} used={} limit={} full={} enabled={} failed={} synced={}\n",
                m.allowed as u8,
                (m.loaded && m.applied && !m.failed) as u8,
                m.used,
                LIMIT,
                m.full as u8,
                self.cell.enabled as u8,
                m.failed as u8,
                m.synced as u8
            ),
            Some(v @ ("allow" | "revoke"))
                if settings && m.loaded && !m.failed && m.pending.is_none() =>
            {
                let old = m.allowed;
                m.allowed = v == "allow";
                if old != m.allowed && !m.persist(fs, m.ceiling, self.wall_s as u32) {
                    m.allowed = old;
                    return String::from("error storage\n");
                }
                m.applied = false;
                m.next = 0;
                String::from("ok\n")
            }
            Some(v @ ("on" | "off"))
                if !settings
                    && m.allowed
                    && m.loaded
                    && (v == "off" || (m.applied && !m.failed && !m.full)) =>
            {
                self.cellular_cmd(fs, true, &mut v.split_whitespace(), self.wall_s as u32)
            }
            _ => String::from("error denied\n"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn permission_and_credit_survive_restart_without_extra_allowance() {
        let mut fs = Files::new(&[]);
        let mut wifi = Wifi::default();
        wifi.cell.meter.installed = Some(true);
        wifi.cell.meter.load(&fs, 20);
        for verb in ["allow", "on", "off", "revoke"] {
            assert_eq!(wifi.meter_cmd(&mut fs, false, Some(verb)), "error denied\n");
        }
        assert_eq!(wifi.meter_cmd(&mut fs, true, Some("allow")), "ok\n");
        let m = &mut wifi.cell.meter;
        m.credit(&mut fs, 20, 1, true);
        assert_eq!(m.ceiling, 0);
        fs.stored.insert(FILE.into(), b"1 20 0\n".to_vec());
        m.credit(&mut fs, 20, 2, true);
        assert_eq!(m.ceiling, 0);
        fs.stored.insert(FILE.into(), b"1 20 500000\n".to_vec());
        m.credit(&mut fs, 20, 3, true);
        assert_eq!(m.ceiling, BLOCK);
        let mut boot = Meter {
            installed: Some(true),
            ..Default::default()
        };
        boot.load(&fs, 20);
        assert!(boot.allowed);
        assert_eq!(boot.used, BLOCK);
        boot.credit(&mut fs, 21, 4, false);
        assert_eq!(boot.day, 20);
        fs.stored.insert(FILE.into(), b"1 20 1000000\n".to_vec());
        boot.credit(&mut fs, 21, 5, true);
        assert_eq!((boot.day, boot.floor, boot.used), (21, 0, 0));
        assert_eq!(wifi.meter_cmd(&mut fs, true, Some("revoke")), "ok\n");
        assert_eq!(
            wifi.meter_cmd(&mut fs, false, Some("off")),
            "error denied\n"
        );
    }
}
