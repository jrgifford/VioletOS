//! Wi-Fi for open apps: the "wifi" commands in /dev/violet/sys.
//!
//!   wifi                    state=idle|scanning|joining|leaving connected=ID
//!                           ssid=HEX hosting=0|1 last=scan|join|leave|-
//!                           result=ok|failed|- reason=N
//!                           (hosting: Radio hosts Phone Internet, not a network)
//!   wifi scan               start a scan (answers at once; poll "wifi")
//!   wifi list               one line per network from the last scan:
//!                           id=ID channel=N security=S ssid=HEX, S one of
//!                           wpa2, wpa3 (SAE only), wpa2-wpa3 (transition),
//!                           enterprise (802.1X), open, other
//!   wifi join ID [PMK|-] [CRED]
//!                           join a network; PMK is 64 hex digits (WPA2, and
//!                           WPA3 transition mode), CRED the network's
//!                           credential in hex (WPA3's password, or the
//!                           802.1X sign-in: targets/moto-g-pure/credential.rs)
//!   wifi leave              leave the joined network
//!   wifi forget             drop the credential Radio holds (Settings'
//!                           Forget; a leave and every join do it too)
//!
//! The state also says how the joined network was joined: keys=N (the key
//! management: 0 open, 2 or 6 PSK, 8 SAE, 1 or 5 802.1X) and td=N (the
//! Transition Disable bits the access point sent), so Settings can remember
//! that a network takes WPA3.
//!
//! A credential goes to Radio before the join, in WIFI_SECRET pieces of 40
//! bytes (runtime/protocol.rs). Radio answers them at once unless it is busy,
//! so each piece is waited for briefly (`poll`). A join without one (WPA2,
//! open) and a leave first drop the one Radio holds (WIFI_SECRET with arg 0),
//! so a WPA2 join is never taken for an earlier WPA3 one and no password
//! stays in Radio after the network is left. Radio also uses a credential
//! only for the join request right after it.
//!
//! Saved networks rejoin on their own: the Wi-Fi app keeps them in
//! /data/networks (most recently joined first), and the auto-connector here
//! scans and joins the first one in range a few seconds after boot, and again
//! with a growing wait (30 s up to 10 min) while none is in range or the link
//! is gone. A leave from the Wi-Fi app pauses it until the app joins again.
//! It never changes the saved keys: only the Wi-Fi app does.
//!
//! Radio's requests can take seconds on the handset (it boots the Wi-Fi chip,
//! scans and runs the WPA2 handshake), so they run as Runtime tickets polled
//! from here, and other apps keep running meanwhile. Only /apps/wifi may join
//! or leave a network: the others can look but not change it.
use super::{request, sys, Files};
use crate::log;
use crate::protocol::*;
#[cfg(any(fogona_board, test))]
#[path="cell_meter.rs"]
mod cell_meter;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// The program allowed to change the network.
pub const SETTINGS_APP: &str = "/apps/settings";

#[derive(Clone, Copy, PartialEq)]
enum Step {
    Scan,
    Join,
    Leave,
    /// The auto-connector asks which network is joined (GET PROFILE), as a
    /// ticket like the others: Radio may be busy rejoining for many seconds.
    Check,
    /// Read active profile and switch capability before queuing a legacy leave/scan.
    PrepareJoin,
    /// Background status refresh without changing the last user result.
    Snapshot,
    /// Phone Internet (RELAY): turn it on or off, or ask how it is.
    Relay,
    /// One piece of a network's credential (WIFI_SECRET), before its join.
    Secret,
    /// Drop the credential Radio holds (WIFI_SECRET, arg 0). Its failure
    /// ends nothing: the join or leave after it goes on.
    Forget,
}

impl Step {
    fn name(self) -> &'static str {
        match self {
            Step::Snapshot => "state",
            Step::Scan => "scan",
            Step::Join => "join",
            Step::Leave => "leave",
            Step::Check => "check",
            Step::Relay => "relay",
            Step::Secret | Step::PrepareJoin => "join",
            Step::Forget => "forget",
        }
    }
}

#[derive(Default)]
pub struct Wifi {
    /// The request Runtime is working on: what it is, and its ticket.
    job: Option<(Step, u32)>,
    /// Requests still to send once it finishes (leave, scan, then join).
    queue: VecDeque<(Step, Message)>,
    /// The outcome of the last request the app asked for: (what, ok, reason).
    last: Option<(Step, bool, u32)>,
    connected: u32,
    /// The joined network's SSID, by profile ID.
    name: (u32, Vec<u8>),
    /// The running chain was started by the auto-connector, not by an app.
    auto_job: bool,
    superseded: bool,
    observed_at: Option<u64>,
    scan_rows: Vec<Message>,
    has_scan: bool,
    diagnostic: Option<[u8; 13]>,
    radio_enabled: bool,
    auto: Auto,
    /// Phone Internet: Radio's last answer (op, state, failure code), and
    /// whether the saved choice was restored after boot.
    relay: Option<(u32, u32, u32)>,
    relay_restored: bool,
    /// How the joined network was joined (Radio's join answer): its key
    /// management and Transition Disable bits.
    keys: (u8, u8),
    /// The wall clock at the last tick (Unix seconds), for 802.1X joins.
    wall_s: u64,
    /// Cellular modem, auto-APN, and status snapshot.
    #[cfg(any(test, not(target_arch = "arm")))]
    cell: Cellular,
}

/// Persisted cellular configuration: enabled=0|1|2, manual=0|1, apn=NAME, ip=4|6|46.
#[cfg(any(test, not(target_arch = "arm")))]
pub const CELLULAR_SAVED: &str = "/data/cellular";
#[cfg(any(test, not(target_arch = "arm")))]
const CELLULAR_POLL_NS: u64 = 2_000_000_000;
#[cfg(any(test, not(target_arch = "arm")))]
const CELLULAR_UNSUPPORTED_BACKOFF_NS: u64 = 30_000_000_000;
#[cfg(any(test, not(target_arch = "arm")))]
const CELLULAR_FALLBACK_NS: u64 = 8_000_000_000;

#[cfg(any(test, not(target_arch = "arm")))]
#[derive(Clone, Copy, PartialEq)]
enum CellStep {
    #[cfg(any(fogona_board, test))]
    Meter,
    Page0,
    Page1,
    Page2,
    SetEnable,
    SetApn,
}

#[cfg(any(test, not(target_arch = "arm")))]
struct Cellular {
    #[cfg(any(fogona_board, test))]
    meter: cell_meter::Meter,
    available: bool,
    bg_enabled: bool,
    enabled: bool,
    probe_only: bool,
    default_route: bool,
    clat: bool,
    nas_reg: u8,
    ps_attached: bool,
    roaming: bool,
    slot_present: bool,
    /// The modem has read the card's status (CELL_FLAG_SIM_KNOWN): sim_state 0 is then no SIM.
    sim_known: bool,
    sim_state: u8,
    state: u8,
    rat: u8,
    bars: u8,
    wds_up: u8,
    ip_family: u8,
    rsrp_dbm: i16,
    rssi_dbm: i16,
    mtu: u16,
    last_wds_err: u16,
    ipv4: u32,
    mcc: [u8; 4],
    mnc: [u8; 4],
    mnc_len: u8,
    op_name: String,
    apn: String,
    iccid: String,
    restored: bool,
    pending_actions: bool,
    desired_enabled: u8,
    manual_apn: Option<(String, u8)>,
    auto_applied_plmn: Option<String>,
    fallback_used: bool,
    fallback_since_ns: u64,
    next_poll_ns: u64,
    job: Option<(CellStep, u32)>,
    queue: VecDeque<(CellStep, Message)>,
}

#[cfg(any(test, not(target_arch = "arm")))]
impl Default for Cellular {
    fn default() -> Self {
        Self {
            available: false,
            #[cfg(any(fogona_board, test))]
            meter: Default::default(),
            bg_enabled: false,
            enabled: false,
            probe_only: false,
            default_route: false,
            clat: false,
            nas_reg: 0,
            ps_attached: false,
            roaming: false,
            slot_present: false,
            sim_known: false,
            sim_state: 0,
            state: 0,
            rat: 0,
            bars: 0,
            wds_up: 0,
            ip_family: 0,
            rsrp_dbm: 0,
            rssi_dbm: 0,
            mtu: 0,
            last_wds_err: 0,
            ipv4: 0,
            mcc: [0; 4],
            mnc: [0; 4],
            mnc_len: 0,
            op_name: String::new(),
            apn: String::new(),
            iccid: String::new(),
            restored: false,
            pending_actions: false,
            desired_enabled: 1,
            manual_apn: None,
            auto_applied_plmn: None,
            fallback_used: false,
            fallback_since_ns: 0,
            next_poll_ns: 0,
            job: None,
            queue: VecDeque::new(),
        }
    }
}

/// Auto-APN lookup table by SIM MCC/MNC: returns (primary_apn, primary_ip_family, fallback_apn, fallback_ip_family).
#[cfg(any(test, not(target_arch = "arm")))]
pub fn lookup_apn(mcc: &str, mnc: &str) -> (&'static str, u8, &'static str, u8) {
    match (mcc, mnc) {
        ("310", "260" | "240" | "160" | "200" | "210" | "220" | "230" | "250" | "270" | "310" | "490" | "580" | "660" | "800") => {
            ("fast.t-mobile.com", 6, "wholesale", 4)
        }
        ("310", "410" | "280" | "380" | "560" | "170") => ("nxtgenphone", 46, "phone", 4),
        ("311", "480") | ("310", "012") => ("vzwinternet", 46, "vzwinternet", 4),
        ("001", "01" | "001") => ("fast.t-mobile.com", 6, "wholesale", 4),
        _ => ("fast.t-mobile.com", 46, "wholesale", 4),
    }
}

#[cfg(any(test, not(target_arch = "arm")))]
pub fn parse_cellular_saved(text: &str) -> (u8, Option<(String, u8)>) {
    let mut enabled = 1u8;
    let mut manual = false;
    let mut apn = String::new();
    let mut ip = 6u8;
    for line in text.lines() {
        let Some((k, v)) = line.split_once('=') else { continue };
        let v = v.trim();
        match k.trim() {
            "enabled" => enabled = v.parse::<u8>().ok().filter(|&x| x <= 2).unwrap_or(1),
            "manual" => manual = v == "1" || v == "true",
            "apn" => apn = String::from(v),
            "ip" => {
                ip = match v {
                    "4" | "v4" => 4,
                    "6" | "v6" => 6,
                    "46" | "v4v6" | "dual" => 46,
                    _ => ip,
                };
            }
            _ => {}
        }
    }
    let override_apn = (manual && !apn.is_empty()).then_some((apn, ip));
    (enabled, override_apn)
}

#[cfg(any(test, not(target_arch = "arm")))]
fn format_cellular_saved(enabled: u8, manual_apn: Option<&(String, u8)>) -> String {
    match manual_apn {
        Some((apn, ip)) => format!("enabled={}\nmanual=1\napn={}\nip={}\n", enabled, apn, ip),
        None => format!("enabled={}\nmanual=0\n", enabled),
    }
}

#[cfg(any(test, not(target_arch = "arm")))]
fn cstr_trim(bytes: &[u8]) -> &str {
    let n = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    core::str::from_utf8(&bytes[..n]).unwrap_or("")
}

#[cfg(any(test, not(target_arch = "arm")))]
fn cell_apn_msg(apn: &str, fam: u8) -> Message {
    let mut m = Message::new(EXECUTE, CELLULAR, CELL_CMD_SET_APN).with_arg(u32::from(fam));
    m.put_text(&apn.as_bytes()[..apn.len().min(39)]);
    m
}

#[cfg(any(test, not(target_arch = "arm")))]
fn cell_enable_msg(mode: u8) -> Message {
    Message::new(EXECUTE, CELLULAR, CELL_CMD_SET_ENABLED).with_arg(u32::from(mode))
}

#[cfg(any(test, not(target_arch = "arm")))]
fn request_msg(m: Message) -> Message {
    let r = m.call(sys::SLOT_RUNTIME);
    if r.op != OK {
        return Message::error(r.op);
    }
    loop {
        let p = Message::new(POLL, 0, r.value).call(sys::SLOT_RUNTIME);
        if p.op != BUSY {
            return p;
        }
        sys::pause();
    }
}

/// The Phone Internet pairing Settings keeps: "on CODE" or "off CODE".
pub const RELAY_SAVED: &str = "/data/relay";
/// When after boot to turn a saved Phone Internet back on (before the
/// auto-connector looks, so it wins over a saved network).
const RELAY_RESTORE_NS: u64 = 3_000_000_000;

/// Where the auto-connector is (see the module comment).
#[derive(Default)]
struct Auto {
    /// When it looks next (ns since boot); 0 until the first tick.
    next_ns: u64,
    /// Failed attempts in a row, for the growing wait.
    tries: u32,
    /// The Wi-Fi app left the network on purpose: wait for it to join again.
    paused: bool,
    /// Saved networks (SSID in hex) that failed since the last scan round.
    /// A refused handshake (JOIN_AUTH) is retried on later rounds too: an access
    /// point also repeats its first message when our answer was lost, so one 52
    /// does not prove the key is wrong (seen on the handset after a reboot).
    skip: Vec<String>,
    /// Profile ID and hex SSID of the saved network being joined.
    target: (u32, String),
    /// An auto scan finished: choose a network on the next tick.
    scanned: bool,
}

/// How many scan results Radio reports (targets/moto-g-pure/passive_scan.rs).
const SCAN_ROWS: u32 = 64;

/// Saved networks, as the Wi-Fi app writes them: one per line, most recently
/// joined first, the SSID in hex then
///   KEY                 WPA2: the PMK in hex
///   open                an open network
///   sae PMK|- CRED      WPA3-Personal: the PMK (for transition mode) and the
///                       credential with the password, in hex
///   eap CRED            802.1X: the credential, in hex
pub const SAVED: &str = "/data/networks";
/// How long after boot before the first look: Home turns Phone Internet back
/// on in its first seconds, and that wins over a saved network.
const FIRST_LOOK_NS: u64 = 8_000_000_000;
/// While joined, how often to check the link is still there.
const WATCH_NS: u64 = 30_000_000_000;

/// The wait after `tries` failed attempts in a row: 30 s, 60 s, ... up to 10 min.
fn backoff_ns(tries: u32) -> u64 {
    (30_000_000_000u64 << tries.saturating_sub(1).min(5)).min(600_000_000_000)
}

/// The profile ID Radio reports while it hosts Phone Internet (targets/moto-g-pure/radio.rs).
const HOSTING: u32 = 0x5245_4c59;

fn submit(m: Message) -> Result<u32, u32> {
    let r = m.call(sys::SLOT_RUNTIME);
    if r.op == OK {
        Ok(r.value)
    } else {
        Err(r.op)
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{:02x}", b)).collect()
}

fn bytes(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok()).collect()
}

/// The WIFI_SECRET pieces that hand `credential` to Radio.
fn pieces(credential: &[u8]) -> Vec<(Step, Message)> {
    credential
        .chunks(40)
        .enumerate()
        .map(|(i, chunk)| {
            let mut m = Message::new(EXECUTE, WIFI_SECRET, (i * 40) as u32);
            m.arg = credential.len() as u32;
            let n = chunk.len().min(32);
            m.data[..n].copy_from_slice(&chunk[..n]);
            if chunk.len() > 32 {
                m.tail[..chunk.len() - 32].copy_from_slice(&chunk[32..]);
            }
            (Step::Secret, m)
        })
        .collect()
}

/// Drop the credential Radio holds.
fn forget() -> (Step, Message) {
    (Step::Forget, Message::new(EXECUTE, WIFI_SECRET, 0))
}

/// What goes to Radio before a join: the credential's pieces, or the drop
/// of whatever Radio holds.
fn before_join(credential: Option<&[u8]>) -> Vec<(Step, Message)> {
    match credential {
        Some(c) => pieces(c),
        None => alloc::vec![forget()],
    }
}

/// The join request for `id`: its PMK (or none) and the wall clock.
fn join_message(id: u32, pmk: Option<[u8; 32]>, wall_s: u64) -> Message {
    let mut join = Message::new(EXECUTE, PROFILE, id);
    join.data = pmk.unwrap_or([0; 32]);
    join.tail = wall_s.to_le_bytes();
    join
}

/// The largest credential (targets/moto-g-pure/credential.rs MAX).
const CREDENTIAL_MAX: usize = 6144;

fn unhex(s: &str) -> Option<[u8; 32]> {
    if s.len() != 64 {
        return None;
    }
    let mut key = [0u8; 32];
    for (i, b) in key.iter_mut().enumerate() {
        *b = u8::from_str_radix(s.get(2 * i..2 * i + 2)?, 16).ok()?;
    }
    Some(key)
}

impl Wifi {
    pub(super) fn linked(&self) -> bool { self.connected != 0 && self.connected != HOSTING }

    fn read_scan(&mut self) {
        self.scan_rows.clear();
        for i in 0..SCAN_ROWS {
            let row = request(GET, SCAN, i);
            if row.op != OK || row.value == 0 { break; }
            self.scan_rows.push(row);
        }
        self.has_scan = true;
    }

    fn observe_profile(&mut self, p: &Message) {
        self.connected = p.value;
        self.radio_enabled = p.arg & 1 != 0;
        self.diagnostic = (p.arg & PROFILE_SWITCH != 0).then(|| p.data[..13].try_into().unwrap());
        self.observed_at = Some(sys::now_ns());
    }

    fn profile_stale(&self) -> bool {
        self.observed_at.is_none_or(|t| sys::now_ns().saturating_sub(t) >= 1_000_000_000)
    }

    /// Advance the running request and start the next one.
    fn poll(&mut self) {
        loop {
            if let Some((step, ticket)) = self.job {
                let key = if self.superseded && step == Step::Join {
                    RADIO_CANCEL
                } else if matches!(step, Step::Scan | Step::Join | Step::Leave)
                    && self.diagnostic.is_some() && self.profile_stale()
                {
                    PROFILE
                } else {
                    0
                };
                let mut p = Message::new(POLL, key, ticket).call(sys::SLOT_RUNTIME);
                // A credential piece is answered at once unless Radio is busy
                // (joining or rejoining): wait a little for it, not a loop turn.
                let mut spins = 0;
                while p.op == BUSY && matches!(step, Step::Secret | Step::Forget) && spins < 40 {
                    sys::pause();
                    spins += 1;
                    p = Message::new(POLL, 0, ticket).call(sys::SLOT_RUNTIME);
                }
                if p.op == BUSY {
                    if key == PROFILE && p.arg & PROFILE_SWITCH != 0 { self.observe_profile(&p); }
                    return;
                }
                self.job = None;
                if core::mem::take(&mut self.superseded) {
                    // The background ticket still owned its reply. The new
                    // user chain reads current Radio state before switching.
                    continue;
                }
                if matches!(step, Step::Check | Step::Snapshot | Step::PrepareJoin) && p.op == OK {
                    self.observe_profile(&p);
                }
                if step == Step::Snapshot { continue; }
                if step == Step::Scan && p.op == OK { self.read_scan(); }
                if matches!(step, Step::Join | Step::Leave | Step::Scan) {
                    self.observed_at = None;
                }
                if step == Step::PrepareJoin && p.op == OK {
                    if let Some((_, target)) = self.queue.back() {
                        if p.value != 0 && p.value != target.value && p.arg & PROFILE_SWITCH == 0 {
                            self.queue.push_front((Step::Scan, Message::new(EXECUTE, RADIO, 1)));
                            self.queue.push_front((Step::Leave, Message::new(EXECUTE, PROFILE, 0)));
                        }
                    }
                }
                // Dropping the credential is housekeeping: go on with the
                // chain whatever Radio said (none left: say nothing).
                if step == Step::Forget && (p.op != OK || self.queue.is_empty()) {
                    if self.queue.is_empty() && self.auto_job {
                        self.auto_job = false;
                        self.auto_done(step, p.op == OK, p.value);
                    }
                    continue;
                }
                if step == Step::Relay {
                    self.relay = Some((p.op, p.value, p.arg));
                    continue;
                }
                let ok = p.op == OK;
                if step == Step::Join && ok {
                    self.keys = (p.data[0], p.data[1]);
                }
                match step {
                    Step::Join if ok => self.connected = p.value,
                    Step::Leave if ok => self.connected = 0,
                    _ => {}
                }
                // A failed step ends the chain: a join after a failed leave would be refused.
                if !ok {
                    self.queue.clear();
                }
                if self.queue.is_empty() {
                    if self.auto_job {
                        self.auto_job = false;
                        self.auto_done(step, ok, if ok { 0 } else { p.value });
                    } else {
                        self.last = Some((step, ok, if ok { 0 } else { p.value }));
                    }
                }
            }
            #[cfg(any(test, not(target_arch = "arm")))]
            if self.cell.job.is_some() {
                return;
            }
            let Some((step, m)) = self.queue.pop_front() else { return };
            match submit(m) {
                Ok(ticket) => self.job = Some((step, ticket)),
                Err(_) if step == Step::Snapshot => return,
                Err(_) if step == Step::Forget && !self.queue.is_empty() => continue,
                Err(code) => {
                    self.queue.clear();
                    if core::mem::take(&mut self.auto_job) {
                        self.auto_done(step, false, code);
                    } else {
                        self.last = Some((step, false, code));
                    }
                    return;
                }
            }
        }
    }

    fn start(&mut self, preempt: bool, steps: &[(Step, Message)]) -> String {
        self.poll();
        if let Some((step, _)) = self.job {
            if self.superseded || (step != Step::Snapshot && (!preempt || !self.auto_job)) {
                return String::from("error busy\n");
            }
            self.queue.clear();
            self.superseded = true;
            self.auto.target = Default::default();
            self.auto.next_ns = sys::now_ns() + WATCH_NS;
        }
        self.last = None;
        self.auto_job = false;
        self.auto.scanned = false;
        self.queue.extend(steps.iter().copied());
        self.poll();
        String::from("ok\n")
    }

    /// The auto-connector's turn, from the runtime's poll (every 50 ms or so).
    pub fn tick(&mut self, fs: &Files, now: u64, wall_s: u64) {
        self.wall_s = wall_s;
        self.poll();
        if self.auto.next_ns == 0 {
            self.auto.next_ns = now + FIRST_LOOK_NS;
        }
        if !self.relay_restored && now >= RELAY_RESTORE_NS && self.job.is_none() {
            self.relay_restored = true;
            let saved = fs.with(RELAY_SAVED, |d| String::from(core::str::from_utf8(d).unwrap_or(""))).unwrap_or_default();
            let mut w = saved.split_whitespace();
            if let (Some("on"), Some(code)) = (w.next(), w.next()) {
                if valid_relay_code(code.as_bytes()) {
                    log!("phone internet: turning it back on");
                    let mut m = Message::new(EXECUTE, RELAY, 1);
                    m.put_text(code.as_bytes());
                    self.queue.push_back((Step::Relay, m));
                    self.poll();
                }
            }
        }
        self.tick_cellular(fs, now);
        if self.job.is_some() || self.auto.paused || now < self.auto.next_ns {
            return;
        }
        let saved = fs.with(SAVED, |d| String::from(core::str::from_utf8(d).unwrap_or(""))).unwrap_or_default();
        let saved = saved.as_str();
        if core::mem::take(&mut self.auto.scanned) {
            self.auto_join(saved, now);
        } else if saved.trim().is_empty() {
            self.auto.next_ns = now + WATCH_NS;
        } else {
            self.auto_start(Step::Check, Message::new(GET, PROFILE, 0));
        }
        self.poll();
    }

    /// Queue an auto-connector request; poll() sends it.
    fn auto_start(&mut self, step: Step, m: Message) {
        self.auto_job = true;
        self.auto.next_ns = u64::MAX; // auto_done sets the next look
        self.queue.push_back((step, m));
    }

    /// After an auto scan: join the first saved network in range. `saved` is
    /// the Wi-Fi app's file (SAVED), most recently joined first.
    fn auto_join(&mut self, saved: &str, now: u64) {
        let pick = saved.lines().find_map(|line| {
            let mut w = line.split_whitespace();
            let ssid = w.next()?;
            let (key, credential, flags) = match w.next()? {
                "open" => (None, None, SCAN_OPEN),
                "sae" => {
                    let pmk = w.next().and_then(unhex);
                    (pmk, Some(bytes(w.next()?)?), SCAN_SAE | if pmk.is_some() { SCAN_WPA2 } else { 0 })
                }
                "eap" => (None, Some(bytes(w.next()?)?), SCAN_EAP),
                key => (Some(unhex(key)?), None, SCAN_WPA2),
            };
            if self.auto.skip.iter().any(|r| r == ssid) || credential.as_ref().is_some_and(|c| c.len() > CREDENTIAL_MAX) {
                return None;
            }
            self.scan_rows.iter()
                .find(|r| {
                    let text = r.text();
                    let n = text.iter().position(|&b| b == 0).unwrap_or(text.len()).min(32);
                    r.arg & flags != 0 && hex(&text[..n]) == ssid
                })
                .map(|r| (r.value, ssid, key, credential))
        });
        let Some((id, ssid, key, credential)) = pick else {
            self.auto.skip.clear();
            self.auto.tries += 1;
            self.auto.next_ns = now + backoff_ns(self.auto.tries);
            return;
        };
        self.auto.target = (id, String::from(ssid));
        self.queue.extend(before_join(credential.as_deref()));
        self.auto_start(Step::Join, join_message(id, key, self.wall_s).with_arg(RADIO_AUTO_JOIN));
    }

    /// An auto-connector request finished.
    fn auto_done(&mut self, step: Step, ok: bool, reason: u32) {
        let now = sys::now_ns();
        let (_, name) = core::mem::take(&mut self.auto.target);
        if matches!(step, Step::Join | Step::Secret) {
            log!("wifi: auto-join result {}", reason);
        }
        if step == Step::Check {
            if ok && self.connected == 0 && !self.diagnostic.is_some_and(|d| d[2] != 0) {
                // Nothing joined: scan first, as the handset joins only what its
                // last scan found.
                return self.auto_start(Step::Scan, Message::new(EXECUTE, RADIO, 1));
            }
            // Joined (or hosting Phone Internet, or Radio is busy): look again later.
            self.auto.next_ns = now + WATCH_NS;
            return;
        }
        if ok {
            // A scan: choose a network on the next tick. A join: watch the link.
            self.auto.scanned = step == Step::Scan;
            if step != Step::Scan {
                self.auto.tries = 0;
            }
            self.auto.next_ns = if step == Step::Scan { now } else { now + WATCH_NS };
            return;
        }
        if matches!(step, Step::Join | Step::Secret) {
            self.auto.skip.push(name);
            // Try the next saved network the last scan found.
            self.auto.scanned = true;
            self.auto.next_ns = now;
            return;
        }
        self.auto.tries += 1;
        self.auto.next_ns = now + backoff_ns(self.auto.tries);
    }

    /// Answer one "wifi ..." command; `admin`: from an app with the
    /// wifi-admin capability (policy.rs; Settings).
    pub fn command(&mut self, admin: bool, words: &mut core::str::SplitWhitespace) -> String {
        let sub = words.next();
        if matches!(sub, Some("join" | "leave" | "forget")) && !admin {
            return String::from("error denied: only Settings changes the network\n");
        }
        match sub {
            None | Some("state" | "info") => {
                self.poll();
                if self.job.is_none() && self.profile_stale() {
                    self.queue.push_back((Step::Snapshot, Message::new(GET, PROFILE, 0)));
                    self.poll();
                }
                if sub == Some("info") {
                    return match self.diagnostic {
                        Some(d) => format!("channel={} rssi={} rekeys={} reason={} gtk_install_seen={}\n", d[0], d[1] as i8,
                            u32::from_le_bytes(d[4..8].try_into().unwrap()), u32::from_le_bytes(d[8..12].try_into().unwrap()), d[12]),
                        None => String::from("unavailable\n"),
                    };
                }
                let visible = if self.superseded { self.queue.back().map(|q| q.0) } else { self.job.map(|j| j.0) };
                let state = match visible {
                    None | Some(Step::Check | Step::Snapshot) => "idle",
                    Some(Step::Scan) => "scanning",
                    Some(Step::Join | Step::Secret | Step::PrepareJoin) => "joining",
                    Some(Step::Forget) if self.queue.iter().any(|q| q.0 == Step::Join) => "joining",
                    Some(Step::Forget) if self.queue.iter().any(|q| q.0 == Step::Leave) => "leaving",
                    Some(Step::Forget) => "idle",
                    Some(Step::Leave) => "leaving",
                    Some(Step::Relay) => "idle",
                };
                let (last, result, reason) = match self.last {
                    None => ("-", "-", 0),
                    Some((s, ok, r)) => (s.name(), if ok { "ok" } else { "failed" }, r),
                };
                if self.connected != 0 && self.connected != HOSTING && self.name.0 != self.connected {
                    if let Some(n) = self.scan_rows.iter().find(|r| r.value == self.connected) {
                        let text = n.text();
                        let len = text.iter().position(|&b| b == 0).unwrap_or(text.len()).min(32);
                        self.name = (self.connected, text[..len].to_vec());
                    }
                }
                let ssid = if self.connected != 0 && self.name.0 == self.connected { hex(&self.name.1) } else { String::new() };
                let (keys, td) = if self.connected != 0 { self.keys } else { (0, 0) };
                let link = if self.diagnostic.is_some_and(|d| d[3] == 0) { "unavailable" }
                    else if self.diagnostic.is_some_and(|d| d[2] != 0) { "reconnecting" }
                    else if state == "joining" { "connecting" }
                    else if self.connected != 0 { "up" }
                    else if self.diagnostic.is_some() && !self.radio_enabled { "off" }
                    else { "down" };
                let target = if admin && self.auto_job && state == "joining" { self.auto.target.0 } else { 0 };
                let d = self.diagnostic.unwrap_or_default();
                let install = match self.diagnostic {
                    Some(d) if d[12] == 1 => " gtk_install_seen=1",
                    Some(_) => " gtk_install_seen=0",
                    None => "",
                };
                format!(
                    "state={} connected={} ssid={} hosting={} last={} result={} reason={} keys={} td={} auto={} link={} channel={} rssi={} rekeys={} deauth={} target={}{}\n",
                    state, self.connected, ssid, (self.connected == HOSTING) as u32, last, result, reason, keys, td, self.auto_job as u8, link,
                    d[0], d[1] as i8, u32::from_le_bytes(d[4..8].try_into().unwrap()), u32::from_le_bytes(d[8..12].try_into().unwrap()), target, install
                )
            }
            Some("scan") => self.start(admin, &[(Step::Scan, Message::new(EXECUTE, RADIO, 1))]),
            Some("list") => {
                self.poll();
                if !self.has_scan && self.job.is_none() { self.read_scan(); }
                let mut out = String::new();
                for r in &self.scan_rows {
                    let text = r.text();
                    let n = text.iter().position(|&b| b == 0).unwrap_or(text.len()).min(32);
                    let security = match (r.arg & SCAN_WPA2 != 0, r.arg & SCAN_SAE != 0) {
                        (true, true) => "wpa2-wpa3",
                        (true, false) => "wpa2",
                        (false, true) => "wpa3",
                        _ if r.arg & SCAN_EAP != 0 => "enterprise",
                        _ if r.arg & SCAN_OPEN != 0 => "open",
                        _ => "other",
                    };
                    out += &format!("id={} channel={} security={} ssid={}", r.value, r.arg & 0xff, security, hex(&text[..n]));
                    let signal = (r.arg >> 8) & 255;
                    if signal != 0 { out += &format!(" rssi={}", signal as i32 - 128); }
                    out.push('\n');
                }
                if out.is_empty() {
                    out.push('\n');
                }
                out
            }
            Some("join") => {
                let Some(id) = words.next().and_then(|w| w.parse::<u32>().ok()).filter(|&id| id != 0) else {
                    return String::from("error usage: wifi join ID [PMK|-] [CRED]\n");
                };
                let pmk = match words.next() {
                    None | Some("-") => None,
                    Some(k) => match unhex(k) {
                        Some(key) => Some(key),
                        None => return String::from("error the key is 64 hex digits\n"),
                    },
                };
                let credential = match words.next().map(bytes) {
                    None => None,
                    Some(Some(c)) if !c.is_empty() && c.len() <= CREDENTIAL_MAX => Some(c),
                    Some(_) => return String::from("error the credential is hex, at most 6144 bytes\n"),
                };
                let mut join = join_message(id, pmk, self.wall_s);
                let secret = before_join(credential.as_deref());
                let mut steps = Vec::new();
                steps.push((Step::PrepareJoin, Message::new(GET, PROFILE, 0)));
                steps.extend(secret);
                steps.push((Step::Join, join));
                let answer = self.start(admin, &steps);
                for step in &mut steps {
                    (step.1.data, step.1.tail) = ([0; 32], [0; 8]);
                }
                join.data = [0; 32];
                if answer == "ok\n" {
                    // The app chose a network: rejoin on its own again from now on.
                    self.auto.paused = false;
                    self.auto.skip.clear();
                    self.auto.tries = 0;
                }
                answer
            }
            Some("leave") => {
                let answer = self.start(admin, &[forget(), (Step::Leave, Message::new(EXECUTE, PROFILE, 0))]);
                if answer == "ok\n" {
                    self.auto.paused = true;
                }
                answer
            }
            Some("forget") => self.start(admin, &[forget()]),
            Some(_) => String::from("error usage: wifi [state|info|scan|list|join ID [PMK|-] [CRED]|leave|forget]\n"),
        }
    }

    /// Phone Internet ("relay" in /dev/violet/sys): the iPhone running Violet
    /// Relay joins a network this phone hosts and lends it cellular data.
    ///
    ///   relay              state=off|starting|waiting|joined|online|unavailable|busy failure=N
    ///   relay on CODE      host the network for a 12-character pairing code
    ///   relay off          stop hosting
    ///
    /// Only an app with wifi-admin (`admin`; Settings) may turn it on or off;
    /// Settings saves the choice in /data/relay, and the runtime turns it
    /// back on after a restart.
    pub fn relay(&mut self, admin: bool, words: &mut core::str::SplitWhitespace) -> String {
        let sub = words.next();
        if sub.is_some() && !admin {
            return String::from("error denied: only Settings changes Phone Internet\n");
        }
        self.poll();
        match sub {
            None => {
                let busy = self.job.is_some_and(|j| j.0 == Step::Relay);
                if self.job.is_none() {
                    self.queue.push_back((Step::Relay, Message::new(GET, RELAY, 0)));
                    self.poll();
                }
                let state = match self.relay {
                    _ if busy => "busy",
                    None => "busy",
                    Some((op, _, _)) if op != OK => "unavailable",
                    Some((_, RELAY_STARTING, _)) => "starting",
                    Some((_, RELAY_WAITING, _)) => "waiting",
                    Some((_, RELAY_JOINED, _)) => "joined",
                    Some((_, RELAY_ONLINE, _)) => "online",
                    Some(_) => "off",
                };
                format!("state={} failure={}\n", state, self.relay.map_or(0, |r| r.2))
            }
            Some("on") => {
                let Some(code) = words.next().filter(|c| valid_relay_code(c.as_bytes())) else {
                    return String::from("error usage: relay on CODE (12 of 0-9 A-F)\n");
                };
                if self.job.is_some() {
                    return String::from("error busy\n");
                }
                let mut m = Message::new(EXECUTE, RELAY, 1);
                m.put_text(code.as_bytes());
                self.relay = Some((OK, RELAY_STARTING, 0));
                self.queue.push_back((Step::Relay, m));
                self.poll();
                String::from("ok\n")
            }
            Some("off") => {
                if self.job.is_some() {
                    return String::from("error busy\n");
                }
                self.queue.push_back((Step::Relay, Message::new(EXECUTE, RELAY, 0)));
                self.poll();
                String::from("ok\n")
            }
            Some(_) => String::from("error usage: relay [on CODE|off]\n"),
        }
    }

    /// Cellular signal state and bars (0 hidden, 1..=5 => 0..4 bars) for status_band.rs.
    #[cfg(all(not(test), target_arch = "arm"))]
    pub(super) fn cell_band_bits(&self) -> u32 { 0 }

    /// The band's "LTE" and "No SIM" (status_band.rs): no cellular on this system.
    #[cfg(all(not(test), target_arch = "arm"))]
    pub(super) fn cell_band_words(&self) -> u32 { 0 }

    #[cfg(all(not(test), target_arch = "arm"))]
    fn tick_cellular(&mut self, _fs: &Files, _now: u64) {}

    #[cfg(all(not(test), target_arch = "arm"))]
    pub fn cellular_cmd(
        &mut self,
        _fs: &mut Files,
        _admin: bool,
        _words: &mut core::str::SplitWhitespace<'_>,
        _now_s: u32,
    ) -> String {
        String::from("available=0\n")
    }
}

#[cfg(any(test, not(target_arch = "arm")))]
impl Wifi {
    /// Cellular signal state and bars (0 hidden, 1..=5 => 0..4 bars) for status_band.rs.
    pub(super) fn cell_band_bits(&self) -> u32 {
        if !self.cell.available || !self.cell.enabled {
            return 0;
        }
        if self.cell.nas_reg == 1 || self.cell.wds_up != 0 {
            1 + u32::from(self.cell.bars.min(4))
        } else if self.cell.sim_state == 4 {
            1
        } else {
            0
        }
    }

    /// The band's words for the mobile network (protocol.rs BAND_*, status_band.rs): "LTE" while
    /// the data goes over it (a bearer up on LTE and no Wi-Fi linked: Faceplate bars.js `net`),
    /// "No SIM" when the radio is on, has read the card's status and found none (`nosim`).
    pub(super) fn cell_band_words(&self) -> u32 {
        if !self.cell.available || !self.cell.enabled {
            return 0;
        }
        if self.cell.sim_known && self.cell.sim_state == 0 {
            return BAND_NO_SIM;
        }
        if self.cell.wds_up != 0 && self.cell.rat == 8 && !self.linked() {
            return BAND_LTE;
        }
        0
    }

    fn apply_cell_page0(&mut self, r0: &Message) -> bool {
        if r0.op == BUSY {
            return false;
        }
        if r0.op != OK {
            self.cell.available = false;
            return false;
        }
        self.cell.available = r0.value & CELL_FLAG_AVAILABLE != 0;
        if self.cell.available {
            self.cell.bg_enabled = true;
        }
        self.cell.sim_state = (r0.value & 0xf) as u8;
        self.cell.bars = ((r0.value >> 4) & 7) as u8;
        self.cell.enabled = r0.value & CELL_FLAG_ENABLED != 0;
        self.cell.nas_reg = if r0.value & CELL_FLAG_NAS_REG != 0 { 1 } else { 0 };
        self.cell.ps_attached = r0.value & CELL_FLAG_PS != 0;
        self.cell.wds_up = (if r0.value & CELL_FLAG_WDS_V4 != 0 { 1 } else { 0 })
            | (if r0.value & CELL_FLAG_WDS_V6 != 0 { 2 } else { 0 });
        self.cell.clat = r0.value & CELL_FLAG_CLAT != 0;
        self.cell.default_route = r0.value & CELL_FLAG_DEFAULT != 0;
        self.cell.probe_only = r0.value & CELL_FLAG_PROBE_ONLY != 0;
        self.cell.ip_family = match (r0.value >> 16) & 3 {
            1 => 4,
            2 => 6,
            3 => 46,
            _ => 0,
        };
        self.cell.state = ((r0.value >> 18) & 0xf) as u8;
        self.cell.rat = ((r0.value >> 22) & 0xf) as u8;
        self.cell.roaming = r0.value & (1 << 26) != 0;
        self.cell.slot_present = r0.value & (1 << 27) != 0;
        self.cell.sim_known = r0.value & CELL_FLAG_SIM_KNOWN != 0;
        self.cell.rsrp_dbm = (r0.arg & 0xffff) as i16;
        self.cell.mtu = (r0.arg >> 16) as u16;
        self.cell.mcc = [r0.data[0], r0.data[1], r0.data[2], 0];
        self.cell.mnc_len = r0.data[3];
        let mlen = usize::from(self.cell.mnc_len).min(3);
        self.cell.mnc = [r0.data[4], r0.data[5], r0.data[6], 0];
        if mlen > 0 && mlen < 4 {
            self.cell.mnc[mlen] = 0;
        }
        if self.cell.nas_reg == 0 {
            self.cell.nas_reg = r0.data[7];
        }
        self.cell.op_name = String::from(cstr_trim(&r0.data[8..32]));
        self.cell.ipv4 = u32::from_le_bytes(r0.tail[0..4].try_into().unwrap());
        self.cell.rssi_dbm = i16::from_le_bytes(r0.tail[4..6].try_into().unwrap());
        self.cell.last_wds_err = u16::from_le_bytes(r0.tail[6..8].try_into().unwrap());
        true
    }

    fn apply_cell_page1(&mut self, r1: &Message) {
        if r1.op == OK {
            let mut apn_bytes = [0u8; 40];
            apn_bytes[..32].copy_from_slice(&r1.data);
            apn_bytes[32..].copy_from_slice(&r1.tail);
            self.cell.apn = String::from(cstr_trim(&apn_bytes));
        }
    }

    fn apply_cell_page2(&mut self, r2: &Message) {
        if r2.op == OK && r2.value & 1 != 0 {
            self.cell.iccid = String::from(cstr_trim(&r2.data[0..24]));
        }
    }

    fn drain_cell_for_sync(&mut self) -> bool {
        self.poll();
        let mut spins = 0u32;
        while self.cell.job.is_some() && spins < 200 {
            if self.poll_cell() {
                break;
            }
            sys::pause();
            spins += 1;
        }
        self.job.is_none() && self.cell.job.is_none()
    }

    fn exec_cell_cmd(&mut self, step: CellStep, m: Message) -> bool {
        if !self.drain_cell_for_sync() {
            self.cell.queue.push_back((step, m));
            return true;
        }
        let r = request_msg(m);
        if r.op == OK {
            true
        } else if r.op == BUSY {
            self.cell.queue.push_back((step, m));
            true
        } else {
            false
        }
    }

    fn refresh_cellular(&mut self) -> bool {
        if !self.drain_cell_for_sync() {
            if !self.cell.queue.iter().any(|(s, _)| *s == CellStep::Page0) {
                self.cell.queue.push_back((CellStep::Page0, Message::new(GET, CELLULAR, 0)));
            }
            return self.cell.available;
        }
        let r0 = request(GET, CELLULAR, 0);
        if r0.op == BUSY {
            return self.cell.available;
        }
        if !self.apply_cell_page0(&r0) {
            return false;
        }
        let r1 = request(GET, CELLULAR, 1);
        self.apply_cell_page1(&r1);
        if self.cell.iccid.is_empty() && self.cell.slot_present {
            let r2 = request(GET, CELLULAR, 2);
            self.apply_cell_page2(&r2);
        }
        true
    }

    /// Drive any queued non-blocking cellular IPC step without ever spinning on BUSY
    /// or colliding with Wi-Fi on Router's single RADIO_LANE job slot.
    fn poll_cell(&mut self) -> bool {
        loop {
            if let Some((step, ticket)) = self.cell.job {
                let p = Message::new(POLL, 0, ticket).call(sys::SLOT_RUNTIME);
                if p.op == BUSY {
                    return false;
                }
                self.cell.job = None;
                match step {
                    CellStep::Page0 => {
                        if p.op == BUSY {
                            return false;
                        }
                        self.cell.pending_actions = true;
                        if !self.apply_cell_page0(&p) {
                            self.cell.queue.clear();
                            return true;
                        }
                        if self.cell.available {
                            self.cell.queue.push_back((CellStep::Page1, Message::new(GET, CELLULAR, 1)));
                            if self.cell.iccid.is_empty() && self.cell.slot_present {
                                self.cell.queue.push_back((CellStep::Page2, Message::new(GET, CELLULAR, 2)));
                            }
                        }
                    }
                    #[cfg(any(fogona_board, test))]
                    CellStep::Meter => self.meter_reply(&p),
                    CellStep::Page1 => self.apply_cell_page1(&p),
                    CellStep::Page2 => self.apply_cell_page2(&p),
                    CellStep::SetEnable | CellStep::SetApn => {}
                }
            }
            if self.job.is_some() {
                return false;
            }
            let Some((step, m)) = self.cell.queue.pop_front() else {
                return true;
            };
            match submit(m) {
                Ok(ticket) => self.cell.job = Some((step, ticket)),
                Err(BUSY) => {
                    self.cell.queue.push_front((step, m));
                    return false;
                }
                Err(_) if step == CellStep::Page0 => {
                    self.cell.available = false;
                    self.cell.pending_actions = true;
                    self.cell.queue.clear();
                    return true;
                }
                Err(_) => {}
            }
        }
    }

    fn restore_cellular_from(&mut self, saved: Option<&str>, absent: bool, auto_enable_default: bool) -> bool {
        let mut pushed = false;
        if let Some(saved) = saved {
            self.cell.restored = true;
            let (en, manual) = parse_cellular_saved(saved);
            self.cell.desired_enabled = en;
            self.cell.manual_apn = manual;
            let cur_mode = if self.cell.probe_only { 2 } else if self.cell.enabled { 1 } else { 0 };
            if en != cur_mode {
                self.cell.queue.push_back((CellStep::SetEnable, cell_enable_msg(en)));
                pushed = true;
            }
            if let Some((ref apn, ip)) = self.cell.manual_apn {
                self.cell.queue.push_back((CellStep::SetApn, cell_apn_msg(apn, ip)));
                pushed = true;
            }
        } else if absent {
            self.cell.restored = true;
            if auto_enable_default {
                self.cell.desired_enabled = 1;
                let cur_mode = if self.cell.probe_only { 2 } else if self.cell.enabled { 1 } else { 0 };
                if cur_mode != 1 {
                    self.cell.queue.push_back((CellStep::SetEnable, cell_enable_msg(1)));
                    pushed = true;
                }
            }
        }
        pushed
    }

    fn tick_cellular(&mut self, fs: &Files, now: u64) {
        if !cfg!(fogona_board) && !self.cell.bg_enabled {
            if fs.with(CELLULAR_SAVED, |_| ()).is_none() {
                return;
            }
            self.cell.bg_enabled = true;
        }
        if !self.poll_cell() {
            return;
        }
        if !self.cell.pending_actions && now >= self.cell.next_poll_ns {
            self.cell.next_poll_ns = now + CELLULAR_POLL_NS;
            self.cell.queue.push_back((CellStep::Page0, Message::new(GET, CELLULAR, 0)));
            if !self.poll_cell() {
                return;
            }
        }
        if !core::mem::take(&mut self.cell.pending_actions) {
            return;
        }
        if !self.cell.available {
            self.cell.next_poll_ns = now + CELLULAR_UNSUPPORTED_BACKOFF_NS;
            return;
        }
        self.cell.next_poll_ns = now + CELLULAR_POLL_NS;
        let mut pushed = false;
        if !self.cell.restored {
            let saved = fs.with(CELLULAR_SAVED, |d| core::str::from_utf8(d).ok().map(String::from)).flatten();
            #[cfg(all(target_os = "none", target_arch = "aarch64"))]
            let absent = saved.is_none() && fs.absent(CELLULAR_SAVED);
            #[cfg(not(all(target_os = "none", target_arch = "aarch64")))]
            let absent = saved.is_none() && fs.stat(CELLULAR_SAVED).is_none();
            if self.restore_cellular_from(saved.as_deref(), absent, cfg!(fogona_board)) {
                pushed = true;
            }
        }

        if self.cell.manual_apn.is_none() && self.cell.desired_enabled == 1 {
            let mcc = cstr_trim(&self.cell.mcc);
            let mnc = cstr_trim(&self.cell.mnc);
            if !mcc.is_empty() && !mnc.is_empty() {
                let plmn = format!("{mcc}-{mnc}");
                let (apn, fam, fb_apn, fb_fam) = lookup_apn(mcc, mnc);
                if self.cell.auto_applied_plmn.as_deref() != Some(plmn.as_str()) {
                    if self.cell.apn != apn || self.cell.ip_family != fam {
                        self.cell.queue.push_back((CellStep::SetApn, cell_apn_msg(apn, fam)));
                        pushed = true;
                    }
                    self.cell.auto_applied_plmn = Some(plmn);
                    self.cell.fallback_used = false;
                    self.cell.fallback_since_ns = 0;
                } else if !self.cell.fallback_used
                    && self.cell.enabled
                    && self.cell.sim_state == 4
                    && self.cell.nas_reg == 1
                    && self.cell.wds_up == 0
                    && self.cell.last_wds_err != 0
                {
                    if self.cell.fallback_since_ns == 0 {
                        self.cell.fallback_since_ns = now;
                    } else if now.saturating_sub(self.cell.fallback_since_ns) >= CELLULAR_FALLBACK_NS {
                        self.cell.fallback_used = true;
                        self.cell.queue.push_back((CellStep::SetApn, cell_apn_msg(fb_apn, fb_fam)));
                        pushed = true;
                    }
                } else {
                    self.cell.fallback_since_ns = 0;
                }
            }
        }
        if pushed {
            self.cell.queue.push_back((CellStep::Page0, Message::new(GET, CELLULAR, 0)));
            let _ = self.poll_cell();
            self.cell.pending_actions = false;
        }
    }

    pub fn cellular_cmd(
        &mut self,
        fs: &mut Files,
        admin: bool,
        words: &mut core::str::SplitWhitespace,
        now_s: u32,
    ) -> String {
        let sub = words.next();
        if matches!(sub, Some("on" | "off" | "probe" | "apn" | "pin")) && !admin {
            return String::from("error denied: only Settings changes cellular\n");
        }
        match sub {
            None | Some("state") => {
                self.refresh_cellular();
                let c = &self.cell;
                let sim = match c.sim_state {
                    1 => "present",
                    2 => "pin",
                    3 => "puk",
                    4 => "ready",
                    5 => "error",
                    _ => "absent",
                };
                let state = match c.state {
                    1 => "probing",
                    2 => "pin",
                    3 => "attaching",
                    4 => "connecting",
                    5 => "online",
                    6 => "error",
                    _ => "idle",
                };
                let reg = match c.nas_reg {
                    1 => if c.roaming { "roaming" } else { "home" },
                    2 => "searching",
                    3 => "denied",
                    _ => "none",
                };
                let rat = if c.rat == 8 { "lte" } else if c.rat == 0 { "none" } else { "other" };
                let ip = match c.ip_family {
                    4 => "v4",
                    6 => "v6",
                    46 => "v4v6",
                    _ => "auto",
                };
                let mcc = cstr_trim(&c.mcc);
                let mnc = cstr_trim(&c.mnc);
                let plmn = if mcc.is_empty() { String::from("-") } else { format!("{mcc}-{mnc}") };
                let ip4 = c.ipv4;
                format!(
                    "available={} enabled={} probe={} default={} state={} sim={} reg={} ps={} rat={} bars={} rsrp={} rssi={} plmn={} carrier={} apn={} ip={} wds={} clat={} mtu={} v4={}.{}.{}.{} wds_err={} iccid={}\n",
                    c.available as u8,
                    c.enabled as u8,
                    c.probe_only as u8,
                    c.default_route as u8,
                    state,
                    sim,
                    reg,
                    c.ps_attached as u8,
                    rat,
                    c.bars,
                    c.rsrp_dbm,
                    c.rssi_dbm,
                    plmn,
                    hex(c.op_name.as_bytes()),
                    c.apn,
                    ip,
                    c.wds_up,
                    c.clat as u8,
                    c.mtu,
                    (ip4 >> 24) & 255,
                    (ip4 >> 16) & 255,
                    (ip4 >> 8) & 255,
                    ip4 & 255,
                    c.last_wds_err,
                    c.iccid,
                )
            }
            Some("info") => {
                if !self.drain_cell_for_sync() {
                    return String::from("busy\n");
                }
                if !self.refresh_cellular() {
                    return String::from("unavailable\n");
                }
                let r2 = request(GET, CELLULAR, 2);
                let r3 = request(GET, CELLULAR, 3);
                let r4 = request(GET, CELLULAR, 4);
                let (iccid, imsi) = if r2.op == OK {
                    let mut ib = [0u8; 16];
                    ib[..8].copy_from_slice(&r2.data[24..32]);
                    ib[8..].copy_from_slice(&r2.tail);
                    (
                        String::from(cstr_trim(&r2.data[0..24])),
                        String::from(cstr_trim(&ib)),
                    )
                } else {
                    (String::new(), String::new())
                };
                let v6_hex = if r3.op == OK { hex(&r3.data[0..16]) } else { String::new() };
                let dns6_hex = if r3.op == OK { hex(&r3.data[16..32]) } else { String::new() };
                let nat64_hex = if r4.op == OK { hex(&r4.data[0..16]) } else { String::new() };
                let clat_v6 = if r4.op == OK { hex(&r4.data[16..32]) } else { String::new() };
                let nat64_len = if r4.op == OK { (r4.value >> 8) & 0xff } else { 0 };
                format!(
                    "iccid={} imsi={} v6={} dns6={} nat64={}/{} clat_v6={}\n",
                    iccid, imsi, v6_hex, dns6_hex, nat64_hex, nat64_len, clat_v6
                )
            }
            Some("on") => {
                if !self.exec_cell_cmd(CellStep::SetEnable, cell_enable_msg(1)) {
                    return String::from("error unavailable\n");
                }
                self.cell.restored = true;
                self.cell.desired_enabled = 1;
                self.cell.enabled = true;
                self.cell.probe_only = false;
                let saved = format_cellular_saved(1, self.cell.manual_apn.as_ref());
                let _ = fs.replace(CELLULAR_SAVED, saved.as_bytes(), now_s);
                self.refresh_cellular();
                String::from("ok\n")
            }
            Some("off") => {
                if !self.exec_cell_cmd(CellStep::SetEnable, cell_enable_msg(0)) {
                    return String::from("error unavailable\n");
                }
                self.cell.restored = true;
                self.cell.desired_enabled = 0;
                self.cell.enabled = false;
                self.cell.probe_only = false;
                let saved = format_cellular_saved(0, self.cell.manual_apn.as_ref());
                let _ = fs.replace(CELLULAR_SAVED, saved.as_bytes(), now_s);
                self.refresh_cellular();
                String::from("ok\n")
            }
            Some("probe") => {
                if !self.exec_cell_cmd(CellStep::SetEnable, cell_enable_msg(2)) {
                    return String::from("error unavailable\n");
                }
                self.cell.restored = true;
                self.cell.desired_enabled = 2;
                self.cell.enabled = false;
                self.cell.probe_only = true;
                let saved = format_cellular_saved(2, self.cell.manual_apn.as_ref());
                let _ = fs.replace(CELLULAR_SAVED, saved.as_bytes(), now_s);
                self.refresh_cellular();
                String::from("ok\n")
            }
            Some("apn") => {
                let Some(arg) = words.next() else {
                    return String::from("error usage: cellular apn [auto|APN [v4|v6|v4v6]]\n");
                };
                if arg == "auto" {
                    self.cell.manual_apn = None;
                    self.cell.auto_applied_plmn = None;
                    self.cell.fallback_used = false;
                    self.refresh_cellular();
                    let mcc = cstr_trim(&self.cell.mcc);
                    let mnc = cstr_trim(&self.cell.mnc);
                    let (apn, fam, _, _) = lookup_apn(mcc, mnc);
                    if !self.exec_cell_cmd(CellStep::SetApn, cell_apn_msg(apn, fam)) {
                        return String::from("error unavailable\n");
                    }
                    let saved = format_cellular_saved(self.cell.desired_enabled, None);
                    let _ = fs.replace(CELLULAR_SAVED, saved.as_bytes(), now_s);
                    self.refresh_cellular();
                    return String::from("ok\n");
                }
                if arg.len() > 39 || !arg.bytes().all(|b| b.is_ascii_graphic()) {
                    return String::from("error invalid apn\n");
                }
                let fam = match words.next() {
                    Some("4" | "v4") => 4u8,
                    Some("6" | "v6") => 6u8,
                    Some("46" | "v4v6" | "dual") => 46u8,
                    Some(_) => return String::from("error usage: cellular apn APN [v4|v6|v4v6]\n"),
                    None if arg == "wholesale" => 4u8,
                    None if arg == "fast.t-mobile.com" => 6u8,
                    None => 46u8,
                };
                if !self.exec_cell_cmd(CellStep::SetApn, cell_apn_msg(arg, fam)) {
                    return String::from("error unavailable\n");
                }
                let pair = (String::from(arg), fam);
                self.cell.manual_apn = Some(pair.clone());
                let saved = format_cellular_saved(self.cell.desired_enabled, Some(&pair));
                let _ = fs.replace(CELLULAR_SAVED, saved.as_bytes(), now_s);
                self.refresh_cellular();
                String::from("ok\n")
            }
            Some("pin") => {
                let Some(pin) = words.next().filter(|p| (4..=8).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit())) else {
                    return String::from("error usage: cellular pin DIGITS\n");
                };
                if !self.drain_cell_for_sync() {
                    return String::from("error busy\n");
                }
                let mut m = Message::new(EXECUTE, CELLULAR, CELL_CMD_SET_PIN);
                m.data[..pin.len()].copy_from_slice(pin.as_bytes());
                let r = request_msg(m);
                if r.op == OK { String::from("ok\n") } else if r.op == BUSY { String::from("error busy\n") } else { String::from("error unavailable\n") }
            }
            Some(_) => String::from("error usage: cellular [state|info|on|off|probe|apn [auto|APN [v4|v6|v4v6]]|pin DIGITS]\n"),
        }
    }
}

#[cfg(test)]
mod cell_tests {
    use super::*;

    #[test]
    fn apn_lookup_maps_tmobile_mvno_att_verizon_and_unknown() {
        assert_eq!(lookup_apn("310", "260"), ("fast.t-mobile.com", 6, "wholesale", 4));
        assert_eq!(lookup_apn("310", "240"), ("fast.t-mobile.com", 6, "wholesale", 4));
        assert_eq!(lookup_apn("310", "410"), ("nxtgenphone", 46, "phone", 4));
        assert_eq!(lookup_apn("311", "480"), ("vzwinternet", 46, "vzwinternet", 4));
        assert_eq!(lookup_apn("999", "99"), ("fast.t-mobile.com", 46, "wholesale", 4));
    }

    #[test]
    fn saved_cellular_config_roundtrips_manual_and_auto_modes() {
        let manual = (String::from("wholesale"), 4);
        let text = format_cellular_saved(1, Some(&manual));
        assert_eq!(parse_cellular_saved(&text), (1, Some(manual)));

        let probe_auto = format_cellular_saved(2, None);
        assert_eq!(parse_cellular_saved(&probe_auto), (2, None));
        assert_eq!(parse_cellular_saved("enabled=0\nmanual=1\napn=fast.t-mobile.com\nip=v4v6\n"),
            (0, Some((String::from("fast.t-mobile.com"), 46))));
    }

    #[test]
    fn cell_band_bits_track_availability_sim_and_registration_bars() {
        let mut w = Wifi::default();
        assert_eq!(w.cell_band_bits(), 0);
        w.cell.available = true;
        w.cell.enabled = true;
        assert_eq!(w.cell_band_bits(), 0);
        w.cell.sim_state = 4;
        assert_eq!(w.cell_band_bits(), 1);
        w.cell.nas_reg = 1;
        w.cell.bars = 3;
        assert_eq!(w.cell_band_bits(), 4);
        w.cell.bars = 9;
        assert_eq!(w.cell_band_bits(), 5);
        w.cell.enabled = false;
        assert_eq!(w.cell_band_bits(), 0);
    }

    #[test]
    fn cell_band_words_say_lte_only_over_mobile_data_and_no_sim_only_once_the_card_is_read() {
        let mut w = Wifi::default();
        // the radio on, no card read yet: nothing (not "No SIM" while the modem starts)
        let mut page = Message::result(CELL_FLAG_AVAILABLE | CELL_FLAG_ENABLED);
        assert!(w.apply_cell_page0(&page));
        assert_eq!(w.cell_band_words(), 0);
        // the card's status read, none in the slot
        page.value |= CELL_FLAG_SIM_KNOWN;
        assert!(w.apply_cell_page0(&page));
        assert_eq!(w.cell_band_words(), BAND_NO_SIM);
        // cellular turned off: the band says nothing of it
        w.cell.enabled = false;
        assert_eq!(w.cell_band_words(), 0);
        // a SIM, registered on LTE, its bearer up: LTE
        let page = Message::result(CELL_FLAG_AVAILABLE | CELL_FLAG_ENABLED | CELL_FLAG_SIM_KNOWN | CELL_FLAG_NAS_REG | CELL_FLAG_WDS_V4 | (8 << 22) | (4 << 4) | 4);
        assert!(w.apply_cell_page0(&page));
        assert_eq!(w.cell_band_words(), BAND_LTE);
        assert_eq!(w.cell_band_bits(), 5);
        // Wi-Fi carries the data: the bars stay, the word goes
        w.connected = 1;
        assert_eq!(w.cell_band_words(), 0);
        assert_eq!(w.cell_band_bits(), 5);
        // no bearer, or not LTE: no word
        w.connected = 0;
        w.cell.wds_up = 0;
        assert_eq!(w.cell_band_words(), 0);
        w.cell.wds_up = 1;
        w.cell.rat = 5;
        assert_eq!(w.cell_band_words(), 0);
    }

    #[test]
    fn busy_page0_reply_preserves_cellular_availability_while_offline_clears_it() {
        let mut w = Wifi::default();
        let mut ok = Message::result(CELL_FLAG_AVAILABLE | CELL_FLAG_ENABLED | CELL_FLAG_NAS_REG | (3 << 4) | 4);
        ok.data[..3].copy_from_slice(b"310");
        ok.data[3] = 3;
        ok.data[4..7].copy_from_slice(b"260");
        assert!(w.apply_cell_page0(&ok));
        assert!(w.cell.available);
        assert_eq!(w.cell_band_bits(), 4);

        // Transient RADIO_LANE BUSY contention must not hide Mobile data or drop bars.
        assert!(!w.apply_cell_page0(&Message::error(BUSY)));
        assert!(w.cell.available);
        assert_eq!(w.cell_band_bits(), 4);

        // Explicit OFFLINE from Radio clears cellular availability cleanly.
        assert!(!w.apply_cell_page0(&Message::error(OFFLINE)));
        assert!(!w.cell.available);
        assert_eq!(w.cell_band_bits(), 0);
    }

    #[test]
    fn restore_cellular_handles_saved_absent_and_transient_bridge_states() {
        // 1. Saved ON + manual APN overrides boot probe mode.
        let mut w1 = Wifi::default();
        w1.cell.probe_only = true;
        assert!(w1.restore_cellular_from(Some("enabled=1\nmanual=1\napn=wholesale\nip=4\n"), false, false));
        assert!(w1.cell.restored);
        assert_eq!(w1.cell.desired_enabled, 1);
        assert_eq!(w1.cell.manual_apn, Some((String::from("wholesale"), 4)));
        assert_eq!(w1.cell.queue.len(), 2);
        assert!(matches!(w1.cell.queue[0], (CellStep::SetEnable, m) if m.arg == 1));
        assert!(matches!(w1.cell.queue[1], (CellStep::SetApn, m) if m.arg == 4));

        // 2. Saved OFF overrides boot probe mode and disables cellular.
        let mut w2 = Wifi::default();
        w2.cell.probe_only = true;
        assert!(w2.restore_cellular_from(Some("enabled=0\nmanual=0\n"), false, true));
        assert!(w2.cell.restored);
        assert_eq!(w2.cell.desired_enabled, 0);
        assert_eq!(w2.cell.queue.len(), 1);
        assert!(matches!(w2.cell.queue[0], (CellStep::SetEnable, m) if m.arg == 0));

        // 3. First boot (absent /data/cellular) on Fogona auto-enables LTE.
        let mut w3 = Wifi::default();
        w3.cell.probe_only = true;
        assert!(w3.restore_cellular_from(None, true, true));
        assert!(w3.cell.restored);
        assert_eq!(w3.cell.desired_enabled, 1);
        assert_eq!(w3.cell.queue.len(), 1);
        assert!(matches!(w3.cell.queue[0], (CellStep::SetEnable, m) if m.arg == 1));

        // 4. First boot (absent /data/cellular) on non-Fogona leaves boot probe mode alone.
        let mut w4 = Wifi::default();
        w4.cell.probe_only = true;
        assert!(!w4.restore_cellular_from(None, true, false));
        assert!(w4.cell.restored);
        assert!(w4.cell.queue.is_empty());

        // 5. Transient bridge failure (not present and not absent) retries on the next tick.
        let mut w5 = Wifi::default();
        w5.cell.probe_only = true;
        assert!(!w5.restore_cellular_from(None, false, true));
        assert!(!w5.cell.restored);
        assert!(w5.cell.queue.is_empty());
    }
}
