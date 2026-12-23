//! Settings › Fingerprint: side sensor enrollment, verification, finger management,
//! and lock-screen unlock toggle, backed by `/dev/violet/bio` and `fp.unlock`.
use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::time::{Duration, Instant};

use violet::device::{TOUCH_DOWN, TOUCH_MOVE, TOUCH_UP};
use violet::faceplate::{
    self as fp,
    parts::{self, FULL, H, W},
    spring::Glide,
    studio as fpst,
    tokens::layout,
    Typography,
};
use violet::keyboard::{Key, Keyboard};
use violet::{mix, Canvas, Color, Fonts};

use super::faceplate::{Dialog, Notice};
use super::studio;

pub const DEVICE: &str = "/dev/violet/bio";
const LABELS_PATH: &str = "/data/settings.fingers";
pub const MAX_FINGERS: usize = 5;
const MAX_NAME_LEN: usize = 24;
const MATCH_FLASH: Duration = Duration::from_secs(3);

/// Snapshot parsed from `/dev/violet/bio` `status` output.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BioStatus {
    pub ready: bool,
    pub hwid: u32,
    pub svc_state: String,
    pub touch_down: bool,
    pub touch_seq: u32,
    pub gesture: u32,
    pub hold_ms: u32,
    pub enrolled: u32,
    pub ids: Vec<u32>,
    pub op_kind: String,
    pub op_status: String,
    pub enrol_rem: u32,
    pub enrol_steps: u32,
    pub last_id: u32,
    pub score: u32,
    pub db_bytes: u32,
    pub saved: bool,
    pub km_ready: bool,
    pub hat_ready: bool,
    pub event_seq: u32,
    pub last_err: u32,
}

impl BioStatus {
    pub fn parse(text: &str) -> Self {
        let f = violet::fields(text);
        if f.is_empty() || text.trim_start().starts_with("error") {
            return Self::default();
        }
        let get_str = |k: &str| f.get(k).cloned().unwrap_or_default();
        let get_u = |k: &str| -> u32 { f.get(k).and_then(|v| v.parse().ok()).unwrap_or(0) };
        let get_hex = |k: &str| -> u32 {
            let s = f.get(k).map(|v| v.as_str()).unwrap_or("");
            let hex = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")).unwrap_or(s);
            u32::from_str_radix(hex, 16).unwrap_or_else(|_| s.parse().unwrap_or(0))
        };
        let mut ids: Vec<u32> = get_str("ids")
            .split(',')
            .filter_map(|s| s.trim().parse::<u32>().ok())
            .filter(|&id| id != 0)
            .collect();
        ids.sort_unstable();
        ids.dedup();
        let enrolled = get_u("enrolled").max(ids.len() as u32);
        Self {
            ready: f.get("ready").is_some_and(|v| v == "1"),
            hwid: get_hex("hwid"),
            svc_state: get_str("state"),
            touch_down: f.get("touch").is_some_and(|v| v == "1"),
            touch_seq: get_u("touch_seq"),
            gesture: get_u("gesture"),
            hold_ms: get_u("hold_ms"),
            enrolled,
            ids,
            op_kind: get_str("op"),
            op_status: get_str("op_status"),
            enrol_rem: get_u("rem"),
            enrol_steps: get_u("steps"),
            last_id: get_u("last_id"),
            score: get_u("score"),
            db_bytes: get_u("db_bytes"),
            saved: f.get("saved").is_some_and(|v| v == "1"),
            km_ready: f.get("km").is_some_and(|v| v == "1"),
            hat_ready: f.get("hat").is_some_and(|v| v == "1"),
            event_seq: get_u("event_seq"),
            last_err: get_hex("err"),
        }
    }
}

/// Hardware `/dev/violet/bio` transport (real device or host test mock).
pub trait Bio {
    fn status(&mut self) -> Option<BioStatus>;
    fn cmd(&mut self, line: &str) -> bool;
}

/// System setting + label storage transport (real `/dev/violet/sys` + `/data` or mock).
pub trait Sys {
    fn unlock_get(&self) -> bool;
    fn unlock_set(&mut self, on: bool) -> bool;
    fn load_labels(&self) -> String;
    fn save_labels(&mut self, text: &str) -> bool;
}

#[derive(Default)]
pub struct DeviceBio;

impl DeviceBio {
    fn io(line: &str) -> Option<String> {
        let mut f = OpenOptions::new().read(true).write(true).open(DEVICE).ok()?;
        f.write_all(line.as_bytes()).ok()?;
        let mut buf = [0u8; 1024];
        let n = f.read(&mut buf).ok()?;
        Some(String::from_utf8_lossy(&buf[..n]).into_owned())
    }
}

impl Bio for DeviceBio {
    fn status(&mut self) -> Option<BioStatus> {
        let raw = Self::io("status\n")?;
        let st = BioStatus::parse(&raw);
        st.ready.then_some(st)
    }

    fn cmd(&mut self, line: &str) -> bool {
        Self::io(&format!("{line}\n")).is_some_and(|r| r.trim_start().starts_with("ok"))
    }
}

#[derive(Default)]
pub struct DeviceSys;

impl Sys for DeviceSys {
    fn unlock_get(&self) -> bool {
        matches!(violet::sys("get fp.unlock").trim(), "1" | "on" | "true")
    }

    fn unlock_set(&mut self, on: bool) -> bool {
        violet::sys(if on { "set fp.unlock 1" } else { "set fp.unlock 0" }) == "ok"
    }

    fn load_labels(&self) -> String {
        std::fs::read_to_string(LABELS_PATH).unwrap_or_default()
    }

    fn save_labels(&mut self, text: &str) -> bool {
        std::fs::write(LABELS_PATH, text).is_ok()
    }
}

/// Fast summary tuple queried for top-level Settings & Passcode rows: `(ready, enrolled, unlock_on)`.
pub fn probe_summary() -> (bool, u32, bool) {
    let bio = DeviceBio::io("status\n").map(|s| BioStatus::parse(&s)).unwrap_or_default();
    let unlock = DeviceSys.unlock_get();
    (bio.ready, bio.enrolled, unlock)
}

/// Parse persisted finger labels (`<id>\t<name>\n`).
pub fn parse_labels(text: &str) -> BTreeMap<u32, String> {
    let mut map = BTreeMap::new();
    for line in text.lines() {
        let Some((id_s, name)) = line.split_once('\t') else { continue };
        let Ok(id) = id_s.trim().parse::<u32>() else { continue };
        let clean = sanitize_name(name);
        if id != 0 && !clean.is_empty() {
            map.insert(id, clean);
        }
    }
    map
}

pub fn format_labels(labels: &BTreeMap<u32, String>) -> String {
    let mut out = String::new();
    for (id, name) in labels {
        out.push_str(&format!("{id}\t{name}\n"));
    }
    out
}

fn sanitize_name(raw: &str) -> String {
    let filtered: String = raw
        .chars()
        .filter(|&c| c != '\t' && c != '\n' && c != '\r' && !c.is_control())
        .collect();
    filtered.trim().chars().take(MAX_NAME_LEN).collect()
}

fn default_finger_name(labels: &BTreeMap<u32, String>, id: u32) -> String {
    for k in 1..=MAX_FINGERS {
        let cand = format!("Finger {k}");
        if !labels.iter().any(|(&existing_id, v)| existing_id != id && v == &cand) {
            return cand;
        }
    }
    format!("Finger {id}")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Screen {
    Main,
    Enroll,
    Detail(u32),
    Rename(u32),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Hit {
    Back,
    Unlock,
    Add,
    Finger(u32),
    PasscodeSetup,
    DetailRename,
    DetailDelete,
    EnrollPrimary,
    EnrollSecondary,
    RenameField,
    RenameClear,
    RenameSave,
}

pub type App = FingerprintApp<DeviceBio, DeviceSys>;

pub struct FingerprintApp<B: Bio, S: Sys> {
    bio: B,
    sys: S,
    fonts: Typography,
    pub screen: Screen,
    pub status: BioStatus,
    pub passcode_set: bool,
    pub unlock_enabled: bool,
    pub labels: BTreeMap<u32, String>,
    /// Set when the user navigates back from the root Fingerprint screen.
    pub exit: bool,
    /// Pending passcode flow triggered from inside Fingerprint (e.g. "set").
    pub pending_passcode: Option<&'static str>,
    last_event_seq: u32,
    last_enrol_steps: u32,
    pub matched: Option<(u32, u32, Instant)>,
    pub verify_note: Option<(&'static str, bool, Instant)>,
    pub enroll_done: Option<u32>,
    pub enroll_error: Option<String>,
    enrol_seen_active: bool,
    progress_anim: Glide,
    switch_anim: Glide,
    rename_text: String,
    keyboard: Keyboard,
    scroll: f32,
    scroll_down: Option<(f32, f32, bool)>,
    pressed: Option<Hit>,
    presses: fp::parts::Presses,
    dialog: Option<(Dialog, u32)>,
    closing: Option<(Dialog, Option<u32>)>,
    notice: Option<Notice>,
    last_poll: Instant,
    behind: bool,
    identifying: bool,
}

impl Default for FingerprintApp<DeviceBio, DeviceSys> {
    fn default() -> Self {
        Self::new()
    }
}

impl FingerprintApp<DeviceBio, DeviceSys> {
    pub fn new() -> Self {
        Self::with_backends(DeviceBio, DeviceSys)
    }
}

impl<B: Bio, S: Sys> FingerprintApp<B, S> {
    pub fn with_backends(bio: B, sys: S) -> Self {
        let mut kb = Keyboard::with_action("Save");
        kb.stand();
        let mut app = Self {
            bio,
            sys,
            fonts: Typography::load(),
            screen: Screen::Main,
            status: BioStatus::default(),
            passcode_set: false,
            unlock_enabled: false,
            labels: BTreeMap::new(),
            exit: false,
            pending_passcode: None,
            last_event_seq: 0,
            last_enrol_steps: 0,
            matched: None,
            verify_note: None,
            enroll_done: None,
            enroll_error: None,
            enrol_seen_active: false,
            progress_anim: Glide::at(0.0),
            switch_anim: Glide::at(0.0),
            rename_text: String::new(),
            keyboard: kb,
            scroll: 0.0,
            scroll_down: None,
            pressed: None,
            presses: fp::parts::Presses::default(),
            dialog: None,
            closing: None,
            notice: None,
            last_poll: Instant::now(),
            behind: false,
            identifying: false,
        };
        app.labels = parse_labels(&app.sys.load_labels());
        app
    }

    pub fn at_top(&self) -> bool {
        matches!(self.screen, Screen::Main) && self.dialog.is_none() && self.closing.is_none()
    }

    pub fn enter(&mut self, passcode_set: bool) {
        self.exit = false;
        self.pending_passcode = None;
        self.behind = false;
        self.screen = Screen::Main;
        self.scroll = 0.0;
        self.pressed = None;
        self.scroll_down = None;
        self.dialog = None;
        self.closing = None;
        self.matched = None;
        self.verify_note = None;
        self.passcode_set = passcode_set;
        self.labels = parse_labels(&self.sys.load_labels());
        self.unlock_enabled = self.sys.unlock_get();
        self.refresh_status();
        self.switch_anim.set(if self.can_unlock() && self.unlock_enabled { 1.0 } else { 0.0 });
        self.sync_sensor_mode();
    }

    pub fn leave(&mut self) {
        self.keyboard.cancel_emoji_touch();
        if self.screen == Screen::Enroll && self.enroll_done.is_none() && self.enroll_error.is_none() {
            let _ = self.bio.cmd("enrol cancel");
        }
        if self.identifying {
            let _ = self.bio.cmd("identify stop");
            self.identifying = false;
        }
        if self.status.ready {
            let _ = self.bio.cmd("wakeup");
        }
        self.scroll_down = None;
        self.pressed = None;
    }

    pub fn set_behind(&mut self, behind: bool, passcode_set: bool) {
        self.behind = behind;
        if behind {
            self.leave();
        } else {
            self.passcode_set = passcode_set;
            self.unlock_enabled = self.sys.unlock_get();
            self.refresh_status();
            self.sync_sensor_mode();
        }
    }

    pub fn cancel_touch(&mut self) {
        self.pressed = None;
        self.scroll_down = None;
    }

    pub fn moving(&self) -> bool {
        self.presses.moving()
            || self.progress_anim.moving()
            || self.switch_anim.moving()
            || self.dialog.as_ref().is_some_and(|(d, _)| d.moving())
            || self.closing.as_ref().is_some_and(|(d, _)| d.moving())
            || self.notice.as_ref().is_some_and(Notice::moving)
    }

    pub fn animating(&self) -> bool {
        self.status.ready && matches!(self.screen, Screen::Main | Screen::Detail(_) | Screen::Enroll)
    }

    pub fn finger_name(&self, id: u32) -> String {
        self.labels.get(&id).cloned().unwrap_or_else(|| format!("Finger {id}"))
    }

    fn can_unlock(&self) -> bool {
        self.status.ready && self.passcode_set && !self.status.ids.is_empty()
    }

    fn reconcile_labels(&mut self) {
        let mut changed = false;
        let known: Vec<u32> = self.status.ids.clone();
        self.labels.retain(|id, _| {
            let keep = known.contains(id);
            changed |= !keep;
            keep
        });
        for &id in &known {
            if !self.labels.contains_key(&id) {
                let name = default_finger_name(&self.labels, id);
                self.labels.insert(id, name);
                changed = true;
            }
        }
        if changed {
            let _ = self.sys.save_labels(&format_labels(&self.labels));
        }
    }

    fn refresh_status(&mut self) {
        let st = self.bio.status().unwrap_or_default();
        let prev_seq = self.last_event_seq;
        let was_empty = self.status.ids.is_empty();
        self.status = st;
        if self.status.ready {
            self.reconcile_labels();
        }
        if self.status.event_seq != prev_seq {
            self.last_event_seq = self.status.event_seq;
            self.handle_sensor_event(was_empty);
        } else if self.screen == Screen::Enroll {
            self.handle_enroll_progress();
        }
        self.last_poll = Instant::now();
    }

    fn handle_enroll_progress(&mut self) {
        let st = &self.status;
        if st.svc_state == "enrolling" {
            self.enrol_seen_active = true;
            let total = (st.enrol_steps + st.enrol_rem).max(1) as f32;
            let frac = (st.enrol_steps as f32 / total).clamp(0.0, 0.99);
            if st.enrol_steps > self.last_enrol_steps {
                self.last_enrol_steps = st.enrol_steps;
                violet::faceplate::feel::haptic("tick");
            }
            self.progress_anim.to(frac, true, 0.0, Instant::now());
        }
    }

    fn handle_sensor_event(&mut self, was_empty: bool) {
        let now = Instant::now();
        let st = self.status.clone();
        match self.screen {
            Screen::Enroll => {
                if st.svc_state == "enrolling" {
                    self.handle_enroll_progress();
                }
                match st.op_status.as_str() {
                    "done" if st.last_id != 0 => {
                        self.progress_anim.to(1.0, true, 0.0, now);
                        self.enroll_done = Some(st.last_id);
                        self.enroll_error = None;
                        self.reconcile_labels();
                        // Automatically enable fingerprint unlock on first enrolled print when passcode is set.
                        if self.passcode_set && (was_empty || !self.unlock_enabled) && self.sys.unlock_set(true) {
                            self.unlock_enabled = true;
                            self.switch_anim.to(1.0, true, 0.0, now);
                        }
                        violet::faceplate::feel::haptic("commit");
                    }
                    "bad_quality" => {
                        self.verify_note = Some(("Move finger slightly and cover sensor", true, now));
                    }
                    "canceled" if self.enrol_seen_active => {
                        self.enroll_error = Some("Enrollment canceled.".into());
                    }
                    "error" => {
                        let code = st.last_err;
                        self.enroll_error = Some(if code != 0 {
                            format!("Enrollment failed (err 0x{code:x}).")
                        } else {
                            "Enrollment failed. Try again.".into()
                        });
                    }
                    _ => {}
                }
            }
            Screen::Main | Screen::Detail(_) => match st.op_status.as_str() {
                "match" if st.last_id != 0 => {
                    self.matched = Some((st.last_id, st.score, now));
                    self.verify_note = Some(("Fingerprint recognized", false, now));
                    violet::faceplate::feel::haptic("tick");
                }
                "nomatch" => {
                    self.verify_note = Some(("Not recognized \u{2014} try again", true, now));
                }
                "bad_quality" => {
                    self.verify_note = Some(("Touch the sensor firmly", true, now));
                }
                _ => {}
            },
            Screen::Rename(_) => {}
        }
    }

    fn sync_sensor_mode(&mut self) {
        if self.behind || !self.status.ready {
            return;
        }
        let want_identify = matches!(self.screen, Screen::Main | Screen::Detail(_))
            && self.dialog.is_none()
            && !self.status.ids.is_empty();
        if want_identify {
            if self.status.svc_state != "identifying" && self.status.svc_state != "enrolling" {
                self.identifying = self.bio.cmd("identify start");
            } else {
                self.identifying = self.status.svc_state == "identifying";
            }
        } else if self.identifying {
            let _ = self.bio.cmd("identify stop");
            self.identifying = false;
        }
    }

    pub fn tick(&mut self) -> bool {
        if self.behind {
            return false;
        }
        let now = Instant::now();
        let mut dirty = false;
        if let Some(n) = &mut self.notice {
            dirty |= n.step(now);
            if n.gone() {
                self.notice = None;
                dirty = true;
            }
        }
        if let Some((d, choice)) = self.closing.take() {
            if d.gone() {
                if let Some(id) = choice {
                    self.delete_finger(id);
                }
                dirty = true;
            } else {
                self.closing = Some((d, choice));
                dirty = true;
            }
        }
        if let Some((_, _, at)) = self.matched {
            if now.duration_since(at) >= MATCH_FLASH {
                self.matched = None;
                dirty = true;
            }
        }
        if let Some((_, _, at)) = self.verify_note {
            if now.duration_since(at) >= MATCH_FLASH {
                self.verify_note = None;
                dirty = true;
            }
        }
        let interval = if self.screen == Screen::Enroll {
            Duration::from_millis(80)
        } else {
            Duration::from_millis(200)
        };
        if self.last_poll.elapsed() >= interval {
            let prev = self.status.clone();
            self.refresh_status();
            self.sync_sensor_mode();
            if prev != self.status {
                dirty = true;
            }
        }
        let want_sw = if self.can_unlock() && self.unlock_enabled { 1.0 } else { 0.0 };
        if (self.switch_anim.target - want_sw).abs() > 1e-3 {
            self.switch_anim.to(want_sw, true, 0.0, now);
        }
        if self.switch_anim.moving() {
            self.switch_anim.advance(now);
            dirty = true;
        }
        if self.progress_anim.moving() {
            self.progress_anim.advance(now);
            dirty = true;
        }
        dirty
    }

    fn tell(&mut self, heading: impl Into<String>, message: impl Into<String>) {
        self.notice = Some(Notice::new(heading, message, self.notice.take()));
    }

    fn start_enroll(&mut self) {
        if !self.status.ready {
            self.tell("Fingerprint unavailable", "Sensor is not present");
            return;
        }
        if !self.passcode_set {
            self.pending_passcode = Some("set");
            return;
        }
        if self.status.ids.len() >= MAX_FINGERS {
            self.tell("Maximum reached", "Remove a fingerprint before adding another");
            return;
        }
        if self.identifying {
            let _ = self.bio.cmd("identify stop");
            self.identifying = false;
        }
        self.screen = Screen::Enroll;
        self.pressed = None;
        self.matched = None;
        self.verify_note = None;
        self.enroll_done = None;
        self.enroll_error = None;
        self.enrol_seen_active = false;
        self.last_enrol_steps = 0;
        self.last_event_seq = self.status.event_seq;
        self.progress_anim.set(0.0);
        if !self.bio.cmd("enrol start") {
            self.enroll_error = Some("Could not start fingerprint enrollment.".into());
        } else {
            self.refresh_status();
        }
    }

    fn finish_enroll(&mut self, back: bool) {
        if back && self.enroll_done.is_none() && self.enroll_error.is_none() {
            let _ = self.bio.cmd("enrol cancel");
        }
        self.screen = Screen::Main;
        self.pressed = None;
        self.scroll = 0.0;
        self.enroll_done = None;
        self.enroll_error = None;
        self.refresh_status();
        self.sync_sensor_mode();
    }

    fn delete_finger(&mut self, id: u32) {
        let name = self.finger_name(id);
        if self.identifying {
            let _ = self.bio.cmd("identify stop");
            self.identifying = false;
        }
        let ok = self.bio.cmd(&format!("delete {id}"));
        if ok {
            self.labels.remove(&id);
            let _ = self.sys.save_labels(&format_labels(&self.labels));
            self.screen = Screen::Main;
            self.scroll = 0.0;
            self.refresh_status();
            if self.status.ids.is_empty() && self.unlock_enabled {
                let _ = self.sys.unlock_set(false);
                self.unlock_enabled = false;
                self.switch_anim.to(0.0, true, 0.0, Instant::now());
            }
            self.tell(format!("Removed {name}"), "");
        } else {
            self.tell("Could not remove fingerprint", "Try again");
        }
        self.sync_sensor_mode();
    }

    fn toggle_unlock(&mut self) {
        if !self.passcode_set {
            self.tell("Passcode required", "Set a passcode first");
            return;
        }
        if self.status.ids.is_empty() {
            self.tell("No fingerprints", "Add a fingerprint first");
            return;
        }
        let next = !self.unlock_enabled;
        if self.sys.unlock_set(next) {
            self.unlock_enabled = next;
            self.switch_anim.to(if next { 1.0 } else { 0.0 }, true, 0.0, Instant::now());
            violet::faceplate::feel::haptic("commit");
        } else {
            self.tell("Could not update setting", "");
        }
    }

    pub fn hardware_key(&mut self, key: Key) {
        if let Screen::Rename(id) = self.screen {
            if self.keyboard.emoji_search_input(key) { return; }
            if key == Key::Go {
                self.commit_rename(id);
            } else {
                self.keyboard.press(key, &mut self.rename_text, MAX_NAME_LEN);
            }
        }
    }

    fn commit_rename(&mut self, id: u32) {
        let clean = sanitize_name(&self.rename_text);
        if clean.is_empty() {
            self.tell("Enter a name", "");
            return;
        }
        self.labels.insert(id, clean.clone());
        let _ = self.sys.save_labels(&format_labels(&self.labels));
        self.screen = Screen::Detail(id);
        self.pressed = None;
        self.tell(format!("Renamed to {clean}"), "");
        self.sync_sensor_mode();
    }

    fn key_travel(&self, hit: Hit) -> f32 {
        let held = self.pressed == Some(hit);
        let id = match hit {
            Hit::Back => 1,
            Hit::Unlock => 2,
            Hit::Add => 3,
            Hit::Finger(fid) => 10 + fid as u64,
            Hit::PasscodeSetup => 20,
            Hit::DetailRename => 21,
            Hit::DetailDelete => 22,
            Hit::EnrollPrimary => 23,
            Hit::EnrollSecondary => 24,
            Hit::RenameField => 25,
            Hit::RenameClear => 26,
            Hit::RenameSave => 27,
        };
        self.presses.travel(id, held)
    }

    fn row_tone(&self, hit: Hit) -> f32 {
        let held = self.pressed == Some(hit);
        let id = match hit {
            Hit::Unlock => 102,
            Hit::Add => 103,
            Hit::Finger(fid) => 110 + fid as u64,
            Hit::PasscodeSetup => 120,
            Hit::DetailRename => 121,
            Hit::DetailDelete => 122,
            _ => 199,
        };
        self.presses.tone(id, held)
    }

    fn row_fill(&self, hit: Hit) -> Color {
        mix(fp::b().key, fp::b().key_pressed, self.row_tone(hit))
    }

    fn main_rects(&self) -> MainLayout {
        let f = &self.fonts;
        let off = self.scroll;
        let x = if studio::on() { studio::X } else { layout::MARGIN };
        let w = if studio::on() { studio::W } else { FULL };
        let gap = if studio::on() { studio::seam() } else { layout::SEAM };
        let section_gap = layout::STACK_LG;
        let mut y = (if studio::on() { studio::PAGE_TOP } else { parts::title_top(true) + fp::t().readout_md.line + layout::STACK_MD }) - off;

        let banner_h = if !self.status.ready || !self.passcode_set || !self.status.ids.is_empty() {
            86.0
        } else {
            0.0
        };
        let banner = (banner_h > 0.0).then_some((x, y, w, banner_h));
        if banner_h > 0.0 {
            y += banner_h + section_gap;
        }

        let unlock_h = 86.0;
        let unlock = self.status.ready.then_some((x, y, w, unlock_h));
        if self.status.ready {
            y += unlock_h + section_gap;
        }

        let label_y = y + studio::label_top();
        let label_h = if self.status.ready { studio::label_height() } else { 0.0 };
        if self.status.ready {
            y += label_h;
        }

        let mut finger_rects = Vec::new();
        if self.status.ready {
            if self.status.ids.is_empty() {
                y += 64.0 + gap;
            } else {
                for &id in &self.status.ids {
                    finger_rects.push((id, (x, y, w, 64.0)));
                    y += 64.0 + gap;
                }
            }
        }
        let add_h = if self.status.ready { 86.0 } else { 0.0 };
        let add = self.status.ready.then_some((x, y, w, add_h));
        if self.status.ready {
            y += add_h + section_gap;
        }
        let note_h = if self.status.ready {
            let note = main_note_text(&self.status);
            parts::wrap(f, parts::caption_style(), &note, w - 2.0 * studio::LABEL_IN).len() as f32 * parts::caption_style().line + 16.0
        } else {
            0.0
        };
        let content_end = y + note_h + off;
        let base_top = if studio::on() { studio::PAGE_TOP } else { parts::title_top(true) + fp::t().readout_md.line + layout::STACK_MD };
        let view_h = (H - studio::PAGE_FOOT - base_top).max(1.0);
        let max_scroll = (content_end - base_top - view_h).max(0.0);
        MainLayout { x, w, banner, unlock, label_y, finger_rects, add, note_y: y, max_scroll }
    }

    fn detail_rects(&self) -> (f32, f32, f32, f32, f32) {
        let x = if studio::on() { studio::X } else { layout::MARGIN };
        let w = if studio::on() { studio::W } else { FULL };
        let top = if studio::on() { studio::PAGE_TOP } else { parts::title_top(true) + fp::t().readout_md.line + layout::STACK_MD };
        let card_h = 86.0;
        let gap = if studio::on() { studio::seam() } else { layout::SEAM };
        let rename_y = top + card_h + layout::STACK_LG;
        let remove_y = rename_y + 64.0 + gap;
        (x, w, top, rename_y, remove_y)
    }

    fn hit_at(&self, lx: f32, ly: f32) -> Option<Hit> {
        if studio::back_hit_any(lx, ly) {
            return Some(Hit::Back);
        }
        match self.screen {
            Screen::Main => {
                let lay = self.main_rects();
                let in_rect = |r: (f32, f32, f32, f32)| (r.0..r.0 + r.2).contains(&lx) && (r.1..r.1 + r.3).contains(&ly);
                if let Some(r) = lay.banner {
                    if in_rect(r) && self.status.ready && !self.passcode_set {
                        return Some(Hit::PasscodeSetup);
                    }
                }
                if let Some(r) = lay.unlock {
                    if in_rect(r) {
                        return Some(Hit::Unlock);
                    }
                }
                for &(id, r) in &lay.finger_rects {
                    if in_rect(r) {
                        return Some(Hit::Finger(id));
                    }
                }
                if let Some(r) = lay.add {
                    if in_rect(r) {
                        return Some(Hit::Add);
                    }
                }
                None
            }
            Screen::Enroll => {
                let (x, w) = (if studio::on() { studio::X } else { layout::MARGIN }, if studio::on() { studio::W } else { FULL });
                let foot_y = H - fpst::FOOT_BOTTOM - studio::KEY_H;
                if (x..x + w).contains(&lx) && (foot_y..foot_y + studio::KEY_H).contains(&ly) {
                    return Some(Hit::EnrollPrimary);
                }
                if self.enroll_done.is_some() && self.status.ids.len() < MAX_FINGERS {
                    let sec_y = foot_y - studio::seam() - studio::KEY_H;
                    if (x..x + w).contains(&lx) && (sec_y..sec_y + studio::KEY_H).contains(&ly) {
                        return Some(Hit::EnrollSecondary);
                    }
                }
                None
            }
            Screen::Detail(_) => {
                let (x, w, _, rename_y, remove_y) = self.detail_rects();
                if !(x..x + w).contains(&lx) {
                    return None;
                }
                if (rename_y..rename_y + 64.0).contains(&ly) {
                    return Some(Hit::DetailRename);
                }
                if (remove_y..remove_y + 64.0).contains(&ly) {
                    return Some(Hit::DetailDelete);
                }
                None
            }
            Screen::Rename(_) => {
                let (x, w) = (if studio::on() { studio::X } else { layout::MARGIN }, if studio::on() { studio::W } else { FULL });
                let fy = if studio::on() { studio::PAGE_TOP + 12.0 } else { parts::title_top(true) + fp::t().readout_md.line + layout::STACK_MD };
                let fh = 52.0;
                if (x..x + w).contains(&lx) && (fy..fy + fh).contains(&ly) {
                    return Some(if !self.rename_text.is_empty() && lx >= x + w - 52.0 { Hit::RenameClear } else { Hit::RenameField });
                }
                let sy = fy + fh + layout::STACK_LG;
                if (x..x + w).contains(&lx) && (sy..sy + studio::KEY_H).contains(&ly) {
                    return Some(Hit::RenameSave);
                }
                None
            }
        }
    }

    pub fn touch(&mut self, kind: u16, px: i32, py: i32) {
        let (lx, ly) = (px as f32 / fp::SCALE, py as f32 / fp::SCALE);
        if let Some((mut dialog, id)) = self.dialog.take() {
            if let Some(yes) = dialog.touch(&self.fonts, kind, lx, ly) {
                dialog.close();
                self.closing = Some((dialog, yes.then_some(id)));
            } else {
                self.dialog = Some((dialog, id));
            }
            return;
        }
        if self.closing.is_some() {
            return;
        }
        if let Screen::Rename(id) = self.screen {
            let kt = (violet::keyboard::TOP as f32 / fp::SCALE) - 4.0;
            if ly >= kt {
                let ctx = self.rename_text.clone();
                let keys = self.keyboard.touch(kind, px, py, &ctx);
                if keys.is_empty() && kind == TOUCH_UP && self.pressed.is_some() {
                    self.pressed = None;
                }
                for key in keys {
                    self.hardware_key(key);
                }
                let _ = id;
                return;
            }
        }
        match kind {
            TOUCH_DOWN => {
                self.pressed = self.hit_at(lx, ly);
                if self.screen == Screen::Main && ly >= if studio::on() { studio::PAGE_TOP } else { 140.0 } {
                    self.scroll_down = Some((ly, self.scroll, false));
                }
            }
            TOUCH_MOVE => {
                let max = if self.screen == Screen::Main { self.main_rects().max_scroll } else { 0.0 };
                if let Some((sy, start_scroll, moved)) = self.scroll_down.as_mut() {
                    let dy = ly - *sy;
                    if !*moved && dy.abs() > 8.0 {
                        *moved = true;
                        self.pressed = None;
                    }
                    if *moved {
                        self.scroll = (*start_scroll - dy).clamp(0.0, max);
                        return;
                    }
                }
                if let Some(p) = self.pressed {
                    if self.hit_at(lx, ly) != Some(p) {
                        self.pressed = None;
                    }
                }
            }
            TOUCH_UP => {
                let scrolled = self.scroll_down.take().is_some_and(|(_, _, moved)| moved);
                let held = self.pressed.take();
                if scrolled {
                    return;
                }
                let Some(hit) = held else { return };
                if self.hit_at(lx, ly) != Some(hit) {
                    return;
                }
                match hit {
                    Hit::Back => match self.screen {
                        Screen::Main => {
                            self.leave();
                            self.exit = true;
                        }
                        Screen::Enroll => self.finish_enroll(true),
                        Screen::Detail(_) => {
                            self.screen = Screen::Main;
                            self.scroll = 0.0;
                            self.sync_sensor_mode();
                        }
                        Screen::Rename(id) => {
                            self.screen = Screen::Detail(id);
                            self.sync_sensor_mode();
                        }
                    },
                    Hit::Unlock => self.toggle_unlock(),
                    Hit::Add => self.start_enroll(),
                    Hit::PasscodeSetup => {
                        self.pending_passcode = Some("set");
                    }
                    Hit::Finger(id) => {
                        self.screen = Screen::Detail(id);
                        self.pressed = None;
                        self.sync_sensor_mode();
                    }
                    Hit::DetailRename => {
                        if let Screen::Detail(id) = self.screen {
                            self.rename_text = self.finger_name(id);
                            self.keyboard.stand();
                            self.screen = Screen::Rename(id);
                            self.sync_sensor_mode();
                        }
                    }
                    Hit::DetailDelete => {
                        if let Screen::Detail(id) = self.screen {
                            let name = self.finger_name(id);
                            let ask = Dialog::new(
                                format!("Remove {name}?"),
                                "This fingerprint will no longer unlock the phone.",
                                "Remove",
                                fp::parts::Tone::Fault,
                            );
                            self.dialog = Some((ask, id));
                            self.sync_sensor_mode();
                        }
                    }
                    Hit::EnrollPrimary => {
                        if self.enroll_error.is_some() {
                            self.start_enroll();
                        } else if self.enroll_done.is_some() {
                            self.finish_enroll(false);
                        } else {
                            self.finish_enroll(true);
                        }
                    }
                    Hit::EnrollSecondary => self.start_enroll(),
                    Hit::RenameField => {}
                    Hit::RenameClear => self.rename_text.clear(),
                    Hit::RenameSave => {
                        if let Screen::Rename(id) = self.screen {
                            self.commit_rename(id);
                        }
                    }
                }
            }
            _ => {}
        }
    }

    pub fn draw(&self, cv: &mut Canvas, fonts: &Fonts) {
        let f = &self.fonts;
        parts::ground(cv);
        match self.screen {
            Screen::Main => self.draw_main(cv, f),
            Screen::Enroll => self.draw_enroll(cv, f),
            Screen::Detail(id) => self.draw_detail(cv, f, id),
            Screen::Rename(id) => self.draw_rename(cv, f, id, fonts),
        }
        if let Some(d) = self.dialog.as_ref().map(|(d, _)| d).or(self.closing.as_ref().map(|(d, _)| d)) {
            d.draw(cv, f);
        }
        if let Some(n) = &self.notice {
            n.draw(cv, f);
        }
        fp::home_indicator(cv);
    }

    fn draw_head(&self, cv: &mut Canvas, f: &Typography, title: &str) {
        if studio::on() {
            studio::back(cv, self.pressed == Some(Hit::Back), self.key_travel(Hit::Back));
            let s = fp::t().title;
            let fitted = f.fit(s, title, studio::W - 2.0 * 56.0);
            let tw = f.width(s, &fitted);
            f.label(cv, s, &fitted, ((W - tw) / 2.0).round(), 92.0, fp::g().ink_1);
        } else {
            parts::back_moving(cv, self.pressed == Some(Hit::Back), self.key_travel(Hit::Back));
            parts::title(cv, f, &f.fit(fp::t().readout_md, title, FULL - layout::INSET), true);
        }
    }

    fn tile_rect(cv: &mut Canvas, x: f32, y: f32, w: f32, h: f32, fill: Color) {
        let r = if studio::on() { fpst::ROW_RADIUS } else { fp::look().corner.tile };
        cv.round_rect(fp::bounds(x, y, w, h), r * fp::SCALE, fill);
    }

    fn draw_main(&self, cv: &mut Canvas, f: &Typography) {
        let lay = self.main_rects();
        let reach = if studio::on() { studio::PAGE_TOP - 8.0 } else { 132.0 };
        let clip = cv.clip();
        cv.set_clip(clip.intersect(fp::bounds(0.0, reach, W, H - reach)));

        let bx = fp::b();
        let gx = fp::g();
        let pad_x = if studio::on() { 26.0 } else { layout::PAD_LG };

        // 1. Live sensor / requirement card
        if let Some((rx, ry, rw, rh)) = lay.banner {
            if !self.status.ready {
                Self::tile_rect(cv, rx, ry, rw, rh, bx.key);
                draw_two_line_row(cv, f, rx, ry, rw, rh, pad_x, Some("finger"), "Sensor unavailable", "Fingerprint hardware is inactive on this build", bx.ink_2, bx.ink_3);
            } else if !self.passcode_set {
                let fill = self.row_fill(Hit::PasscodeSetup);
                Self::tile_rect(cv, rx, ry, rw, rh, fill);
                draw_two_line_row(cv, f, rx, ry, rw, rh, pad_x, Some("lock"), "Set a passcode first", "Tap to create a passcode", bx.ink_1, bx.ink_2);
            } else if !self.status.ids.is_empty() {
                let (title, sub, icon_col) = if let Some((id, score, _)) = &self.matched {
                    (format!("Recognized \u{b7} {}", self.finger_name(*id)), format!("Matched (score {score})"), bx.active)
                } else if let Some((msg, bad, _)) = &self.verify_note {
                    ((*msg).to_string(), "Side power-button sensor".into(), if *bad { bx.fault } else { bx.active })
                } else {
                    ("Touch side sensor to test".into(), format!("{} of {} fingerprints enrolled", self.status.ids.len(), MAX_FINGERS), bx.ink_1)
                };
                Self::tile_rect(cv, rx, ry, rw, rh, bx.key);
                draw_two_line_row(cv, f, rx, ry, rw, rh, pad_x, Some("finger"), &title, &sub, icon_col, bx.ink_2);
            }
        }

        // 2. Unlock toggle
        if let Some((rx, ry, rw, rh)) = lay.unlock {
            let enabled = self.can_unlock();
            let fill = if enabled { self.row_fill(Hit::Unlock) } else { bx.key };
            Self::tile_rect(cv, rx, ry, rw, rh, fill);
            let sub = if !self.passcode_set {
                "Set a passcode to enable unlock"
            } else if self.status.ids.is_empty() {
                "Add a fingerprint first"
            } else if self.unlock_enabled {
                "Passcode needed after restart"
            } else {
                "Turned off"
            };
            let sw_x = rx + rw - pad_x - 48.0;
            let sw_y = ry + (rh - 28.0) / 2.0;
            let text_w = sw_x - (rx + pad_x) - 12.0;
            let (t_col, s_col) = if enabled { (bx.ink_1, bx.ink_2) } else { (bx.ink_4, bx.ink_4) };
            let top = ry + (rh - 40.0) / 2.0;
            fp::parts::clip(cv, f, fp::t().label, "Unlock with fingerprint", rx + pad_x, top, text_w, t_col);
            fp::parts::clip(cv, f, fp::t().caption, sub, rx + pad_x, top + 20.0, text_w, s_col);
            draw_theme_switch(cv, sw_x, sw_y, self.switch_anim.value, self.pressed == Some(Hit::Unlock));
        }

        // 3. Enrolled fingers list
        if self.status.ready {
            f.label(cv, fp::t().caption, "Enrolled fingerprints", lay.x + studio::LABEL_IN, lay.label_y, gx.ink_2);
            if self.status.ids.is_empty() {
                let top_empty = lay.label_y - studio::label_top() + studio::label_height();
                Self::tile_rect(cv, lay.x, top_empty, lay.w, 64.0, bx.key);
                fp::parts::clip(cv, f, fp::t().label, "No fingerprints enrolled", lay.x + pad_x, top_empty + 22.0, lay.w - 2.0 * pad_x, bx.ink_3);
            } else {
                for (idx, &(id, (rx, ry, rw, rh))) in lay.finger_rects.iter().enumerate() {
                    let hit = Hit::Finger(id);
                    Self::tile_rect(cv, rx, ry, rw, rh, self.row_fill(hit));
                    let is_matched = self.matched.is_some_and(|(m, _, _)| m == id);
                    let name = self.finger_name(id);
                    let icon_col = if is_matched { bx.active } else { bx.ink_1 };
                    fp::icon(cv, "finger", rx + pad_x, ry + (rh - 24.0) / 2.0, 24.0, icon_col);
                    fp::icon(cv, "chevron-right", rx + rw - pad_x - 16.0, ry + (rh - 16.0) / 2.0, 16.0, bx.ink_2);
                    let val = if is_matched { "Matched".to_string() } else { format!("Slot {}", idx + 1) };
                    let vw = f.width(fp::t().label, &val);
                    let right_edge = rx + rw - pad_x - 16.0 - 12.0;
                    f.label(cv, fp::t().label, &val, right_edge - vw, ry + 22.0, if is_matched { bx.active } else { bx.ink_2 });
                    let left = rx + pad_x + 36.0;
                    fp::parts::clip(cv, f, fp::t().label, &name, left, ry + 22.0, (right_edge - vw - 12.0 - left).max(40.0), bx.ink_1);
                }
            }

            if let Some((rx, ry, rw, rh)) = lay.add {
                let can_add = self.passcode_set && self.status.ids.len() < MAX_FINGERS;
                let fill = if can_add { self.row_fill(Hit::Add) } else { bx.key };
                Self::tile_rect(cv, rx, ry, rw, rh, fill);
                let sub = if !self.passcode_set {
                    "Requires a passcode first"
                } else if self.status.ids.len() >= MAX_FINGERS {
                    "Maximum 5 fingerprints stored"
                } else {
                    "Use the side power button"
                };
                let (c1, c2) = if can_add { (bx.ink_1, bx.ink_2) } else { (bx.ink_4, bx.ink_4) };
                draw_two_line_row(cv, f, rx, ry, rw, rh, pad_x, Some("plus"), "Add a fingerprint", sub, c1, c2);
            }

            let note = main_note_text(&self.status);
            let style = parts::caption_style();
            for (i, line) in parts::wrap(f, style, &note, lay.w - 2.0 * studio::LABEL_IN).iter().enumerate() {
                f.label(cv, style, line, lay.x + studio::LABEL_IN, lay.note_y + i as f32 * style.line, gx.ink_2);
            }
        }

        cv.set_clip(clip);
        self.draw_head(cv, f, "Fingerprint");
    }

    fn draw_enroll(&self, cv: &mut Canvas, f: &Typography) {
        self.draw_head(cv, f, "Add a fingerprint");
        let bx = fp::b();
        let gx = fp::g();
        let x = if studio::on() { studio::X } else { layout::MARGIN };
        let w = if studio::on() { studio::W } else { FULL };

        let (cx, cy) = (W / 2.0, 290.0);
        let frac = if self.enroll_done.is_some() { 1.0 } else { self.progress_anim.value.clamp(0.0, 1.0) };
        draw_enroll_ring(cv, cx, cy, 56.0, frac, self.status.touch_down, self.enroll_done.is_some(), self.enroll_error.is_some());

        let (headline, body): (String, String) = if let Some(err) = &self.enroll_error {
            ("Couldn\u{2019}t capture fingerprint".into(), err.clone())
        } else if let Some(id) = self.enroll_done {
            ("Fingerprint added".into(), format!("Saved as {}", self.finger_name(id)))
        } else if let Some((msg, true, _)) = &self.verify_note {
            ("Move slightly".into(), (*msg).into())
        } else if self.status.enrol_steps > 0 {
            let total = (self.status.enrol_steps + self.status.enrol_rem).max(1);
            (format!("Keep going \u{b7} {} of {total}", self.status.enrol_steps), "Lift your finger and touch the side sensor at slightly different angles.".into())
        } else {
            ("Touch the side sensor".into(), "Place your finger on the power key sensor, then lift and repeat.".into())
        };

        let tw = f.width(fp::t().title, &headline);
        f.label(cv, fp::t().title, &headline, ((W - tw) / 2.0).round(), 392.0, if self.enroll_error.is_some() { bx.fault } else { gx.ink_1 });
        let body_lines = parts::wrap(f, fp::t().label, &body, w - 32.0);
        for (i, line) in body_lines.iter().enumerate() {
            let lw = f.width(fp::t().label, line);
            f.label(cv, fp::t().label, line, ((W - lw) / 2.0).round(), 426.0 + i as f32 * 20.0, gx.ink_2);
        }

        let foot_y = H - fpst::FOOT_BOTTOM - studio::KEY_H;
        if self.enroll_done.is_some() && self.status.ids.len() < MAX_FINGERS {
            let sec_y = foot_y - studio::seam() - studio::KEY_H;
            draw_pill_button(cv, f, x, sec_y, w, studio::KEY_H, "Add another", false, self.pressed == Some(Hit::EnrollSecondary), self.key_travel(Hit::EnrollSecondary));
        }
        let (btn_label, primary) = if self.enroll_error.is_some() {
            ("Try again", true)
        } else if self.enroll_done.is_some() {
            ("Done", true)
        } else {
            ("Cancel", false)
        };
        draw_pill_button(cv, f, x, foot_y, w, studio::KEY_H, btn_label, primary, self.pressed == Some(Hit::EnrollPrimary), self.key_travel(Hit::EnrollPrimary));
    }

    fn draw_detail(&self, cv: &mut Canvas, f: &Typography, id: u32) {
        let name = self.finger_name(id);
        self.draw_head(cv, f, &name);
        let bx = fp::b();
        let (x, w, top, rename_y, remove_y) = self.detail_rects();
        let pad_x = if studio::on() { 26.0 } else { layout::PAD_LG };
        let is_matched = self.matched.is_some_and(|(m, _, _)| m == id);
        let slot = self.status.ids.iter().position(|&x| x == id).map_or(id, |p| p as u32 + 1);
        Self::tile_rect(cv, x, top, w, 86.0, bx.key);
        let (title, sub, icon_col) = if is_matched {
            (format!("Verified \u{b7} {name}"), format!("Slot {slot} matched on side sensor"), bx.active)
        } else {
            (name, format!("Slot {slot} \u{b7} Touch side sensor to test"), bx.ink_1)
        };
        draw_two_line_row(cv, f, x, top, w, 86.0, pad_x, Some("finger"), &title, &sub, icon_col, bx.ink_2);

        Self::tile_rect(cv, x, rename_y, w, 64.0, self.row_fill(Hit::DetailRename));
        draw_one_line_nav(cv, f, x, rename_y, w, 64.0, pad_x, Some("edit"), "Rename", None, bx.ink_1, bx.ink_2);

        Self::tile_rect(cv, x, remove_y, w, 64.0, self.row_fill(Hit::DetailDelete));
        draw_one_line_nav(cv, f, x, remove_y, w, 64.0, pad_x, Some("trash"), "Remove fingerprint", None, bx.fault, bx.ink_2);
    }

    fn draw_rename(&self, cv: &mut Canvas, f: &Typography, _id: u32, old_fonts: &Fonts) {
        self.draw_head(cv, f, "Rename fingerprint");
        let bx = fp::b();
        let x = if studio::on() { studio::X } else { layout::MARGIN };
        let w = if studio::on() { studio::W } else { FULL };
        let fy = if studio::on() { studio::PAGE_TOP + 12.0 } else { parts::title_top(true) + fp::t().readout_md.line + layout::STACK_MD };
        let fh = 52.0;
        let field_bg = if fp::look().dark { bx.key_field } else { 0xFFE8E8E8 };
        cv.round_rect(fp::bounds(x, fy, w, fh), fpst::KEY_RADIUS * fp::SCALE, field_bg);
        let style = fp::t().label;
        let top = fy + (fh - 20.0) / 2.0;
        if self.rename_text.is_empty() {
            f.label(cv, style, "Finger name", x + 18.0, top, bx.ink_3);
        } else {
            let shown = f.fit(style, &self.rename_text, w - 70.0);
            f.label(cv, style, &shown, x + 18.0, top, bx.ink_1);
            let at = x + 18.0 + f.width(style, &shown);
            cv.fill(fp::bounds(at, top - 1.0, 1.5, 22.0), bx.ink_1);
            let (cx, cy) = (x + w - 26.0, fy + fh / 2.0);
            cv.circle(cx * fp::SCALE, cy * fp::SCALE, 10.0 * fp::SCALE, bx.ink_3);
            let d = 3.2;
            cv.line((cx - d) * fp::SCALE, (cy - d) * fp::SCALE, (cx + d) * fp::SCALE, (cy + d) * fp::SCALE, 1.5 * fp::SCALE, bx.key);
            cv.line((cx - d) * fp::SCALE, (cy + d) * fp::SCALE, (cx + d) * fp::SCALE, (cy - d) * fp::SCALE, 1.5 * fp::SCALE, bx.key);
        }
        let sy = fy + fh + layout::STACK_LG;
        draw_pill_button(cv, f, x, sy, w, studio::KEY_H, "Save", true, self.pressed == Some(Hit::RenameSave), self.key_travel(Hit::RenameSave));
        if fp::look().dark {
            self.keyboard.draw_dark(cv, old_fonts);
        } else {
            self.keyboard.draw(cv, old_fonts);
        }
    }
}

struct MainLayout {
    x: f32,
    w: f32,
    banner: Option<(f32, f32, f32, f32)>,
    unlock: Option<(f32, f32, f32, f32)>,
    label_y: f32,
    finger_rects: Vec<(u32, (f32, f32, f32, f32))>,
    add: Option<(f32, f32, f32, f32)>,
    note_y: f32,
    max_scroll: f32,
}

fn main_note_text(st: &BioStatus) -> String {
    let trust = if st.km_ready && st.hat_ready {
        "TrustZone keys ready"
    } else if st.km_ready {
        "Keymaster ready"
    } else {
        "Enclave active"
    };
    format!(
        "Fingerprint templates stay sealed in TrustZone and are never shared with applications. Hardware ID 0x{:x} \u{b7} {} \u{b7} {} / {} slots \u{b7} {} B.",
        st.hwid, trust, st.ids.len(), MAX_FINGERS, st.db_bytes
    )
}

#[allow(clippy::too_many_arguments)]
fn draw_two_line_row(cv: &mut Canvas, f: &Typography, rx: f32, ry: f32, rw: f32, rh: f32, pad_x: f32, icon: Option<&'static str>, title: &str, sub: &str, title_ink: Color, sub_ink: Color) {
    let mut left = rx + pad_x;
    if let Some(ic) = icon {
        fp::icon(cv, ic, left, ry + (rh - 24.0) / 2.0, 24.0, title_ink);
        left += 36.0;
    }
    let room = (rx + rw - pad_x - left).max(40.0);
    let top = ry + (rh - 40.0) / 2.0;
    fp::parts::clip(cv, f, fp::t().label, title, left, top, room, title_ink);
    fp::parts::clip(cv, f, fp::t().caption, sub, left, top + 20.0, room, sub_ink);
}

#[allow(clippy::too_many_arguments)]
fn draw_one_line_nav(cv: &mut Canvas, f: &Typography, rx: f32, ry: f32, rw: f32, rh: f32, pad_x: f32, icon: Option<&'static str>, title: &str, value: Option<&str>, title_ink: Color, sub_ink: Color) {
    let mut left = rx + pad_x;
    if let Some(ic) = icon {
        fp::icon(cv, ic, left, ry + (rh - 24.0) / 2.0, 24.0, title_ink);
        left += 36.0;
    }
    let right = rx + rw - pad_x - 28.0;
    fp::icon(cv, "chevron-right", rx + rw - pad_x - 16.0, ry + (rh - 16.0) / 2.0, 16.0, sub_ink);
    let mut room = (right - left).max(40.0);
    if let Some(val) = value {
        let vw = f.width(fp::t().label, val);
        f.label(cv, fp::t().label, val, right - vw, ry + (rh - 20.0) / 2.0, sub_ink);
        room = (room - vw - 12.0).max(40.0);
    }
    fp::parts::clip(cv, f, fp::t().label, title, left, ry + (rh - 20.0) / 2.0, room, title_ink);
}

fn draw_theme_switch(cv: &mut Canvas, x: f32, y: f32, on: f32, held: bool) {
    let on = on.clamp(0.0, 1.0);
    let s = fp::SCALE;
    let bx = fp::b();
    let dark = fp::look().dark;
    let off_track = if dark { mix(bx.key, bx.ink_1, 0.25) } else { 0xFFD4D4D4 };
    let track = mix(off_track, bx.strong, on);
    let knob = if dark {
        mix(bx.ink_1, bx.on_strong, on)
    } else if held {
        0xFFE8E8E8
    } else {
        0xFFFFFFFF
    };
    cv.round_rect(fp::bounds(x, y, 48.0, 28.0), 14.0 * s, track);
    let kx = x + 14.0 + 20.0 * on;
    cv.circle(kx * s, (y + 14.0) * s, if held { 11.0 } else { 10.0 } * s, knob);
}

#[allow(clippy::too_many_arguments)]
fn draw_pill_button(cv: &mut Canvas, f: &Typography, x: f32, y: f32, w: f32, h: f32, word: &str, primary: bool, pressed: bool, travel: f32) {
    let bx = fp::b();
    let t = travel;
    let (fill, ink) = if primary {
        (if pressed { bx.strong_pressed } else { bx.strong }, bx.on_strong)
    } else {
        (if pressed { bx.key_pressed } else { bx.key }, bx.ink_1)
    };
    cv.round_rect(fp::bounds(x + t, y + t, w - 2.0 * t, h - 2.0 * t), (fpst::KEY_RADIUS - t) * fp::SCALE, fill);
    let style = fp::t().title;
    let tw = f.width(style, word);
    f.label(cv, style, word, (x + (w - tw) / 2.0).round(), y + ((h - style.line) / 2.0).round(), ink);
}

fn draw_enroll_ring(cv: &mut Canvas, cx: f32, cy: f32, radius: f32, frac: f32, touch_down: bool, done: bool, error: bool) {
    let s = fp::SCALE;
    let bx = fp::b();
    let disc = if error {
        bx.fault_soft
    } else if done {
        bx.active_soft
    } else if touch_down {
        mix(bx.key, bx.strong, 0.14)
    } else {
        bx.key
    };
    cv.circle(cx * s, cy * s, radius * s, disc);
    cv.ring(cx * s, cy * s, (radius - 2.5) * s, 3.0 * s, bx.line_strong);
    let ring_col = if error {
        bx.fault
    } else if done {
        bx.active
    } else {
        bx.strong
    };
    if frac > 0.01 {
        let start = -std::f32::consts::FRAC_PI_2;
        let span = std::f32::consts::TAU * frac.clamp(0.0, 1.0);
        cv.arc(cx * s, cy * s, (radius - 2.5) * s, 3.5 * s, start, start + span, ring_col);
    }
    let icon_col = if error {
        bx.fault
    } else if done {
        bx.active
    } else if touch_down || frac > 0.05 {
        bx.ink_1
    } else {
        bx.ink_2
    };
    if done {
        fp::icon(cv, "check", cx - 22.0, cy - 22.0, 44.0, icon_col);
    } else {
        fp::icon(cv, "finger", cx - 24.0, cy - 24.0, 48.0, icon_col);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;
    use violet::faceplate::look;

    #[derive(Default)]
    struct MockState {
        status: BioStatus,
        cmds: Vec<String>,
        unlock: bool,
        labels: String,
    }

    struct MockBio(Rc<RefCell<MockState>>);
    impl Bio for MockBio {
        fn status(&mut self) -> Option<BioStatus> {
            let s = self.0.borrow().status.clone();
            s.ready.then_some(s)
        }
        fn cmd(&mut self, line: &str) -> bool {
            self.0.borrow_mut().cmds.push(line.to_string());
            true
        }
    }

    struct MockSys(Rc<RefCell<MockState>>);
    impl Sys for MockSys {
        fn unlock_get(&self) -> bool {
            self.0.borrow().unlock
        }
        fn unlock_set(&mut self, on: bool) -> bool {
            self.0.borrow_mut().unlock = on;
            true
        }
        fn load_labels(&self) -> String {
            self.0.borrow().labels.clone()
        }
        fn save_labels(&mut self, text: &str) -> bool {
            self.0.borrow_mut().labels = text.to_string();
            true
        }
    }

    fn ready_status(ids: &[u32]) -> BioStatus {
        BioStatus {
            ready: true,
            hwid: 0x1520,
            svc_state: "wakeup".into(),
            enrolled: ids.len() as u32,
            ids: ids.to_vec(),
            km_ready: true,
            hat_ready: true,
            db_bytes: 1024,
            saved: true,
            ..BioStatus::default()
        }
    }

    fn tap<B: Bio, S: Sys>(app: &mut FingerprintApp<B, S>, lx: f32, ly: f32) {
        let px = fp::px(lx);
        let py = fp::px(ly);
        app.touch(TOUCH_DOWN, px, py);
        app.touch(TOUCH_UP, px, py);
    }

    #[test]
    fn parses_bio_status_and_handles_empty_or_error() {
        let parsed = BioStatus::parse("ready=1 hwid=0x1520 state=identifying gpio83=0 touch=1 touch_seq=4 gesture=1 hold_ms=120 enrolled=2 ids=3,1 op=4 op_status=match rem=0 steps=8 last_id=3 score=94 db_bytes=2048 saved=1 km=1 hat=1 event_seq=9 err=0x0\n");
        assert!(parsed.ready);
        assert_eq!(parsed.hwid, 0x1520);
        assert_eq!(parsed.ids, vec![1, 3]);
        assert_eq!(parsed.enrolled, 2);
        assert_eq!(parsed.last_id, 3);
        assert_eq!(parsed.score, 94);
        assert_eq!(parsed.op_status, "match");
        assert!(parsed.km_ready && parsed.hat_ready);
        assert!(!BioStatus::parse("error no hardware\n").ready);
        assert!(!BioStatus::parse("").ready);
    }

    #[test]
    fn enroll_adds_default_name_and_auto_enables_unlock() {
        let _held = look::hold_worn();
        look::wear(look::settings_from(&[("form", "studio"), ("look", "Studio"), ("theme", "studio")]));
        let shared = Rc::new(RefCell::new(MockState {
            status: ready_status(&[]),
            ..MockState::default()
        }));
        let mut app = FingerprintApp::with_backends(MockBio(shared.clone()), MockSys(shared.clone()));
        app.enter(true);
        assert!(!app.unlock_enabled);
        let lay = app.main_rects();
        let (ax, ay, aw, ah) = lay.add.unwrap();
        tap(&mut app, ax + aw / 2.0, ay + ah / 2.0);
        assert_eq!(app.screen, Screen::Enroll);
        assert!(shared.borrow().cmds.contains(&"enrol start".to_string()));

        // Progress then completion
        {
            let mut st = shared.borrow_mut();
            st.status.svc_state = "enrolling".into();
            st.status.enrol_steps = 4;
            st.status.enrol_rem = 4;
            st.status.op_status = "progress".into();
            st.status.event_seq = 1;
        }
        app.last_poll = Instant::now() - Duration::from_secs(1);
        app.tick();
        assert_eq!(app.enroll_done, None);

        {
            let mut st = shared.borrow_mut();
            st.status.svc_state = "wakeup".into();
            st.status.ids = vec![1];
            st.status.enrolled = 1;
            st.status.last_id = 1;
            st.status.enrol_steps = 8;
            st.status.enrol_rem = 0;
            st.status.op_status = "done".into();
            st.status.event_seq = 2;
        }
        app.last_poll = Instant::now() - Duration::from_secs(1);
        app.tick();
        assert_eq!(app.enroll_done, Some(1));
        assert!(app.unlock_enabled, "first enrollment enables lock-screen unlock");
        assert_eq!(app.finger_name(1), "Finger 1");
        assert!(shared.borrow().labels.contains("1\tFinger 1"));
    }

    #[test]
    fn toggle_rename_and_delete_individual_finger_work() {
        let _held = look::hold_worn();
        look::wear(look::settings_from(&[("form", "studio"), ("look", "Studio"), ("theme", "studio")]));
        let shared = Rc::new(RefCell::new(MockState {
            status: ready_status(&[1, 2]),
            unlock: true,
            labels: "1\tRight Thumb\n2\tLeft Index\n".into(),
            ..MockState::default()
        }));
        let mut app = FingerprintApp::with_backends(MockBio(shared.clone()), MockSys(shared.clone()));
        app.enter(true);
        assert_eq!(app.finger_name(1), "Right Thumb");
        assert!(shared.borrow().cmds.contains(&"identify start".to_string()));

        // Toggle unlock off then verify state
        let lay = app.main_rects();
        let (ux, uy, uw, uh) = lay.unlock.unwrap();
        tap(&mut app, ux + uw / 2.0, uy + uh / 2.0);
        assert!(!app.unlock_enabled);

        // Open Finger 1 detail & delete via confirmation dialog
        let (_, fr) = lay.finger_rects[0];
        tap(&mut app, fr.0 + fr.2 / 2.0, fr.1 + fr.3 / 2.0);
        assert_eq!(app.screen, Screen::Detail(1));
        let (dx, _, _, _, remove_y) = app.detail_rects();
        tap(&mut app, dx + 60.0, remove_y + 20.0);
        assert!(app.dialog.is_some());
        app.dialog.take();
        app.delete_finger(1);
        assert!(shared.borrow().cmds.contains(&"delete 1".to_string()));
        assert!(!shared.borrow().labels.contains("Right Thumb"));
    }

    #[test]
    fn renders_cleanly_in_studio_light_and_dark() {
        let _held = look::hold_worn();
        let fonts = Fonts::faceplate();
        for appearance in ["light", "dark"] {
            look::wear(look::settings_from(&[
                ("form", "studio"),
                ("look", "Studio"),
                ("theme", "studio"),
                ("appearance", appearance),
            ]));
            let shared = Rc::new(RefCell::new(MockState {
                status: ready_status(&[1, 2]),
                unlock: true,
                labels: "1\tRight Thumb\n2\tLeft Thumb\n".into(),
                ..MockState::default()
            }));
            let mut app = FingerprintApp::with_backends(MockBio(shared.clone()), MockSys(shared));
            app.enter(true);
            let mut cv = Canvas::new(violet::W, violet::H);
            app.draw(&mut cv, &fonts);
            let bg = cv.px[0];
            let card = cv.px[fp::px(studio::PAGE_TOP + 20.0) as usize * violet::W + fp::px(40.0) as usize];
            assert_ne!(bg, card, "{appearance}: card must contrast against ground");
            if appearance == "dark" {
                assert_ne!(bg & 0x00ff_ffff, 0x00ff_ffff, "Studio Dark background must be dark");
            }
            app.screen = Screen::Enroll;
            let mut cv_enroll = Canvas::new(violet::W, violet::H);
            app.draw(&mut cv_enroll, &fonts);
            let foot_btn = cv_enroll.px[fp::px(H - fpst::FOOT_BOTTOM - 20.0) as usize * violet::W + fp::px(180.0) as usize];
            assert_ne!(foot_btn, bg, "{appearance}: CTA button must be distinct from ground");
        }
    }

    #[test]
    fn requires_passcode_flow_and_rename_dialog_work() {
        let _held = look::hold_worn();
        look::wear(look::settings_from(&[("form", "studio"), ("look", "Studio"), ("theme", "studio")]));
        let shared = Rc::new(RefCell::new(MockState {
            status: ready_status(&[1]),
            labels: "1\tFinger 1\n".into(),
            ..MockState::default()
        }));
        let mut app = FingerprintApp::with_backends(MockBio(shared.clone()), MockSys(shared.clone()));
        // Without passcode: tapping the passcode setup card requests passcode("set")
        app.enter(false);
        let lay = app.main_rects();
        let (bx, by, bw, bh) = lay.banner.unwrap();
        tap(&mut app, bx + bw / 2.0, by + bh / 2.0);
        assert_eq!(app.pending_passcode, Some("set"));

        // With passcode set: rename Finger 1 -> Thumb via hardware keyboard + Save
        app.enter(true);
        let (_, fr) = app.main_rects().finger_rects[0];
        tap(&mut app, fr.0 + fr.2 / 2.0, fr.1 + fr.3 / 2.0);
        assert_eq!(app.screen, Screen::Detail(1));
        let (dx, dw, _, rename_y, _) = app.detail_rects();
        tap(&mut app, dx + dw / 2.0, rename_y + 20.0);
        assert_eq!(app.screen, Screen::Rename(1));
        for _ in 0..10 {
            app.hardware_key(Key::Back);
        }
        for c in "Right Thumb".chars() {
            app.hardware_key(Key::Typed(c));
        }
        app.hardware_key(Key::Go);
        assert_eq!(app.screen, Screen::Detail(1));
        assert_eq!(app.finger_name(1), "Right Thumb");
        assert!(shared.borrow().labels.contains("1\tRight Thumb"));
    }
}
