//! The stand-in for runtime/open/trusted_ui.rs, the Open Runtime's side of
//! the trusted system UI (its other half, the band, the lock screen, the
//! passcode pad and the prompts, is Display's: the shipped server.rs and
//! trusted.rs in crate::display, reached through the Open Runtime's Display
//! capability as on the phone). trusted_ui.rs keeps its state in a static
//! and calls fields of mod.rs's `Runtime` this stand-in does not have, so
//! its joins are copied here (each function names the one it stands in for):
//! the SYNC each pass and the events it brings back, the consent rules
//! (sysui.rs `Consent`, shipped), the prompt asked of Display, the sys
//! commands. data.rs's boot `unlock` is copied too.
use super::policy::{Cap, Decision};
use super::sysui::{self, Mode};
use super::Runtime;
use crate::display::SLOT_DISPLAY;
use crate::kernel::clock;
use crate::protocol::*;
use crate::storage::{writeback, Port};
use std::cell::RefCell;

pub const LOCK_FILE: &str = "/data/.lock";
/// The colours Display draws in (system/compositor/ui.rs).
pub use crate::display::ui::{ACCENT, BAND_BG, BG, HOME_BAND_BG, INK, PANEL, SCREEN_SHARE_PILL, SCREEN_SHARE_X0, SCREEN_SHARE_X1};

pub struct State {
    pub consent: sysui::Consent,
    pub notes: sysui::Notes,
    /// Display's state word as it last answered.
    pub word: u32,
    /// The overlay as last acted on (`ui_switch`).
    pub shown: Mode,
    /// The pid of the app on screen (0: none).
    pub front: u32,
    pub asked: Option<(u32, u32)>,
    pub screen_share: Option<(u32, String, bool)>,
    pub screen_prompt: Option<(u32, String, bool)>,
    pub screen_denied: Option<u32>,
    pub usb: bool,
    pub asleep: bool,
    /// What the disk keeps for /data (World::shutdown), held back while the
    /// volume is closed and loaded when the passcode opens it (mod.rs `open_data`).
    pub pending: Option<(Vec<String>, Vec<(String, Vec<u8>)>)>,
    /// An answer to the pairing prompt (trusted_ui.rs hands it to the
    /// Bluetooth host: `bt_prompt` here hands it to the test's).
    pub other_answer: Option<(u32, bool)>,
    /// The pid a pairing prompt is up over (trusted_ui.rs asks the host's
    /// `PairPrompt::up`; the host here lives in the test's Bench).
    pub bt_up: Option<u32>,
    /// Every answer Display handed this process (EV_ANSWER), for the tests
    /// that check one never reaches it (the Bluetooth service's).
    pub answers: u32,
    pub system: sysui::SystemAsk,
    pub usb_asking: bool,
    pub cable: sysui::CableTouches,
    /// Word 56 of the install control page: the touches the USB worker took.
    pub cable_sent: u32,
}
thread_local!(static STATE: RefCell<State> = RefCell::new(fresh()));
fn fresh() -> State {
    State { consent: sysui::Consent::default(), notes: sysui::Notes::default(), word: 0, shown: Mode::App, front: 0, asked: None, screen_share: None, screen_prompt: None, screen_denied: None, usb: false, asleep: false, pending: None, other_answer: None, bt_up: None, answers: 0, system: sysui::SystemAsk::default(), usb_asking: false, cable: sysui::CableTouches::default(), cable_sent: 0 }
}
pub fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    STATE.with(|s| f(&mut s.borrow_mut()))
}
/// A new boot: the state a restart does not keep.
pub fn reset() {
    with(|s| *s = fresh());
}

/// trusted_ui.rs `call`: a call to Display; its state word is kept.
pub fn call(m: Message) -> Message {
    let r = m.call(SLOT_DISPLAY);
    with(|s| s.word = r.value);
    if m.key == SCREEN_SYNC && r.op == OK && r.arg & EV_PROMPT_GONE != 0 {
        let gone = u32::from_le_bytes(r.data[16..20].try_into().unwrap());
        if gone != 0 {
            with(|s| {
                if s.asked.is_some_and(|(pid, _)| pid == gone) {
                    s.asked = None;
                    s.consent.cancel(gone);
                }
                if s.screen_prompt.as_ref().is_some_and(|(pid, _, _)| *pid == gone) {
                    s.screen_prompt = None;
                }
                if s.bt_up == Some(gone) {
                    s.bt_up = None;
                    s.other_answer = Some((gone, false));
                }
            });
        }
    }
    r
}
/// trusted_ui.rs `boot`: Display reads the key block.
pub fn boot() {
    call(Message::new(EXECUTE, SCREEN_SYNC, 0));
}
/// trusted_ui.rs `opened`.
pub fn opened() -> bool {
    with(|s| s.word & ST_OPENED != 0)
}
pub fn covers() -> bool {
    mode() != Mode::App
}
pub fn locked() -> bool {
    with(|s| s.word & ST_LOCKED != 0)
}
pub fn mode() -> Mode {
    Mode::from(with(|s| s.word) & SCREEN_MODE)
}
/// trusted_ui.rs `screen_off`, then Runtime's worker blanking the screen
/// (power.rs asks Runtime for POWER 1; lanes.rs sends Display POWER 1).
pub fn screen_off() {
    with(|s| {
        s.asleep = true;
        s.screen_share = None;
        s.screen_prompt = None;
        s.screen_denied = None;
        s.system.closed(false);
        s.usb_asking = false;
    });
    call(Message::new(EXECUTE, SCREEN_SYNC, SYNC_ASLEEP));
    crate::display::blank();
}
/// trusted_ui.rs `ask_system`, `system_ask`, `system_replaced` and `can_go_back`.
pub fn ask_system(by: &str, what: sysui::System) -> u32 {
    if with(|s| s.consent.prompt.is_some()) {
        return DENIED;
    }
    let r = call(Message::new(EXECUTE, SCREEN_PROMPT, what.cap()).with_arg(sysui::SystemAsk::PID));
    if r.op == OK {
        with(|s| s.system.raised(by, what));
        crate::log!("trusted ui: system prompt");
    }
    r.op
}
/// trusted_ui.rs `usb_access`, `ask_usb` and `cable_touched`.
pub fn usb_access() -> bool {
    with(|s| s.word & ST_USB != 0)
}
fn ask_usb() -> &'static str {
    if with(|s| s.consent.prompt.is_some()) {
        return "error not now\n";
    }
    match call(Message::new(EXECUTE, SCREEN_PROMPT, sysui::CAP_USB).with_arg(sysui::USB_PROMPT_PID)).op {
        OK => {
            with(|s| s.usb_asking = true);
            crate::log!("trusted ui: usb access prompt");
            "ok pending\n"
        }
        INVALID => "error no storage\n",
        _ => "error not now\n",
    }
}
fn cable_touched(now: u64) -> bool {
    cable_wait(now) != 0
}
fn cable_wait(now: u64) -> u64 {
    with(|s| {
        s.cable.seen(s.cable_sent, now);
        s.cable.wait(now)
    })
}
pub fn system_ask<R>(f: impl FnOnce(&mut sysui::SystemAsk) -> R) -> R {
    with(|s| f(&mut s.system))
}
pub fn system_replaced() {
    if with(|s| s.system.replaced()) {
        call(Message::new(EXECUTE, SCREEN_PROMPT, 0).with_arg(sysui::SystemAsk::PID));
    }
}
pub fn can_go_back() -> bool {
    call(Message::new(EXECUTE, SCREEN_OS_BACK, 0)).arg == 1
}
pub fn screen_share_active() -> Option<(u32, String, bool)> {
    with(|s| {
        if s.word & ST_SCREEN_SHARE == 0 {
            s.screen_share = None;
            return None;
        }
        s.screen_share.clone()
    })
}
pub fn screen_share_revoke() {
    let prompt_pid = with(|s| {
        s.screen_share = None;
        s.screen_prompt.take().map(|(pid, _, _)| pid)
    });
    if let Some(pid) = prompt_pid {
        call(Message::new(EXECUTE, SCREEN_PROMPT, 0).with_arg(pid));
    }
    call(Message::new(EXECUTE, SCREEN_SHARE, SHARE_REVOKE));
}
pub fn screen_share_app_gone(pid: u32) -> bool {
    let (withdraw, revoke) = with(|s| {
        if s.screen_denied == Some(pid) {
            s.screen_denied = None;
        }
        let w = if s.screen_prompt.as_ref().is_some_and(|(p, _, _)| *p == pid) {
            s.screen_prompt = None;
            true
        } else {
            false
        };
        let r = if s.screen_share.as_ref().is_some_and(|(p, _, _)| *p == pid) {
            s.screen_share = None;
            true
        } else {
            false
        };
        (w, r)
    });
    if withdraw {
        call(Message::new(EXECUTE, SCREEN_PROMPT, 0).with_arg(pid));
    }
    if revoke {
        call(Message::new(EXECUTE, SCREEN_SHARE, SHARE_REVOKE));
    }
    withdraw || revoke
}
pub fn screen_share_consume(pid: u32, owner: &str) -> Result<bool, &'static str> {
    let grant = with(|s| {
        if s.word & ST_SCREEN_SHARE == 0 {
            s.screen_share = None;
        }
        s.screen_share.clone()
    });
    match grant {
        Some((gp, gowner, one_shot)) if gp == pid && gowner == owner => {
            let r = call(Message::new(EXECUTE, SCREEN_SHARE, SHARE_CONSUME).with_arg(pid));
            if r.op == OK {
                if one_shot {
                    with(|s| s.screen_share = None);
                }
                Ok(one_shot)
            } else {
                with(|s| s.screen_share = None);
                Err("revoked")
            }
        }
        Some(_) => Err("wrong_app"),
        None => Err("none"),
    }
}
pub fn screen_on() {
    with(|s| s.asleep = false);
}

// ---- data.rs's boot open, as written there ----

/// data.rs `unlock`: the volume with the root key alone.
pub fn unlock(entropy: &mut super::entropy::Drbg) -> Option<sysui::Info> {
    use writeback::proto::ENTROPY;
    let mut data = [0u8; ENTROPY];
    let _ = entropy.fill(&mut data);
    match writeback::key_call(&mut Port, writeback::proto::UNLOCK, &data) {
        Ok((k, why)) => {
            if k.formatted {
                crate::log!("/data: volume made");
            } else if k.state == writeback::proto::CLOSED {
                crate::log!("/data: volume closed ({})", String::from_utf8_lossy(&why));
            }
            match k.seal {
                1 => crate::log!("/data: metadata checked against the integrity record"),
                2 => crate::log!("/data: integrity record made (none was there)"),
                3 => crate::log!("/data: integrity record made again: a build without integrity wrote /data since"),
                _ => {}
            }
            Some(sysui::Info { pin_set: k.pin_set, ..Default::default() })
        }
        Err(writeback::ENXIO) => None,
        Err(_) => Some(sysui::Info { state: sysui::State::Closed, ..Default::default() }),
    }
}

/// trusted_ui.rs `bt_prompt`'s call: a prompt of `cap` over `pid` with this text.
pub fn prompt(pid: u32, cap: u32, text: &[u8; 40]) -> Message {
    let mut m = Message::new(EXECUTE, SCREEN_PROMPT, cap).with_arg(pid);
    m.put_text(text);
    call(m)
}
/// trusted_ui.rs `bt_prompt`, as written there, for a Bluetooth service the
/// test holds (the shipped one is a static of btlink.rs): the gate from
/// Display's state word, the prompt asked of Display, withdrawn, refused.
pub fn bt_prompt(bt: &mut super::bluetooth::Service) {
    // trusted_ui.rs `ui_events`' EV_ANSWER for the pairing prompt (it ran in the last SYNC).
    if let Some((pid, allow)) = take_answer() {
        bt.prompt.answer(&mut bt.host, pid, allow);
    }
    let (word, asleep, consent_up, asked, front) = with(|s| (s.word, s.asleep, s.consent.prompt.is_some(), s.asked.is_some(), s.front));
    let (blocked, busy) = super::bluetooth::prompt_gate(word, asleep, consent_up, asked);
    match bt.prompt.step(&mut bt.host, front, blocked, busy) {
        super::bluetooth::PromptAct::Show { pid, text } => {
            if prompt(pid, sysui::CAP_PAIR, &text).op == OK {
                with(|s| s.bt_up = Some(pid));
                crate::log!("trusted ui: pairing prompt");
            } else {
                bt.prompt.refused(&mut bt.host);
            }
        }
        super::bluetooth::PromptAct::Withdraw { pid } => {
            with(|s| s.bt_up = None);
            call(Message::new(EXECUTE, SCREEN_PROMPT, 0).with_arg(pid));
        }
        super::bluetooth::PromptAct::Nothing => {}
    }
}
/// The last answer to a prompt that was not a consent prompt.
pub fn take_answer() -> Option<(u32, bool)> {
    with(|s| s.other_answer.take())
}

/// trusted_ui.rs `request_consent`, as written there.
pub fn request_consent(pid: u32, owner: &str, cap: Cap) -> Decision {
    with(|s| {
        let blocked = s.word & (ST_LOCKED | ST_ENTRY) != 0;
        let front = pid != 0 && s.front == pid;
        match s.consent.request(pid, owner, sysui::Cap(cap.bit() as u32), front, blocked) {
            sysui::Decision::Allow => Decision::Allow,
            sysui::Decision::Deny => Decision::Deny,
            sysui::Decision::Prompt => Decision::Ask,
        }
    })
}
pub fn pending(pid: u32, cap: Cap) -> bool {
    with(|s| s.consent.prompt.as_ref().is_some_and(|p| p.pid == pid && p.cap.0 == cap.bit() as u32))
}
pub fn user_answer(owner: &str, cap: Cap) -> Option<bool> {
    with(|s| s.consent.decided(owner, sysui::Cap(cap.bit() as u32)))
}
pub fn forget_consent(owner: &str) {
    with(|s| s.consent.forget(owner));
}

fn put_title(m: &mut Message, title: &str) {
    let mut t = [0u8; 40];
    for (d, b) in t.iter_mut().zip(title.bytes().take(sysui::TITLE)) {
        *d = b;
    }
    m.put_text(&t);
}

impl Runtime {
    /// trusted_ui.rs `caller`.
    pub fn caller(&self, i: usize) -> sysui::Caller {
        let path = self.apps[i].as_ref().map_or("", |a| a.path.as_str());
        let image = self.apps[i].as_ref().is_some_and(|a| !a.new_hash) && !self.fs.from_layer(path);
        let is = |p: &str| image && path == p;
        let (home, settings, agent) = (is(super::HOME_APP), is(super::SETTINGS_APP), is(super::INSTALLER));
        let covered = covers();
        sysui::Caller {
            front: self.focused && self.foreground == Some(i) && !covered,
            system: home || settings || agent,
            opener: home || agent,
            settings,
            home,
            usb: with(|s| s.usb),
            locked: locked(),
            covered,
        }
    }
    pub fn request_screen_share(&mut self, fg: usize, one_shot: bool) -> &'static str {
        let Some((pid, owner)) = self.apps[fg].as_ref().map(|a| (a.pid, a.owner.clone())) else {
            return "no_foreground_app";
        };
        if with(|s| if s.screen_denied == Some(pid) { s.screen_denied = None; true } else { false }) {
            return "denied";
        }
        if let Some(ppid) = with(|s| s.screen_prompt.as_ref().map(|(p, _, _)| *p)) {
            return if ppid == pid { "pending" } else { "busy" };
        }
        if with(|s| s.consent.prompt.is_some() || s.asked.is_some()) {
            return "busy";
        }
        let (title, installed) = self.app_title(fg);
        let cap = if one_shot { sysui::CAP_SCREEN_ONCE } else { sysui::CAP_SCREEN_APP };
        let mut m = Message::new(EXECUTE, SCREEN_PROMPT, cap).with_arg(pid);
        put_title(&mut m, &title);
        m.tail[0] = installed as u8;
        if call(m).op == OK {
            with(|s| s.screen_prompt = Some((pid, owner, one_shot)));
            "consent_required"
        } else {
            "busy"
        }
    }
    /// trusted_ui.rs `ui_may`.
    pub fn ui_may(&self, i: usize, line: &str) -> Result<(), &'static str> {
        let mut w = line.split_whitespace();
        let Some(verb) = w.next() else { return Ok(()) };
        let caller = self.caller(i);
        sysui::may(verb, w.next(), &caller)?;
        let agent = self.apps[i].as_ref().is_some_and(|a| a.path == super::INSTALLER);
        if sysui::needs_a_hand(line, agent) && (caller.usb || cable_touched(clock::now_ns())) {
            crate::log!("trusted ui: refused: the last touch came from the cable");
            return Err("error touch the phone\n");
        }
        Ok(())
    }
    /// trusted_ui.rs `usb_may_install`, as written there.
    pub fn usb_may_install(&self, name: &str, offset: usize, data: &[u8]) -> bool {
        let w = with(|s| s.word);
        let path = name.strip_prefix("data/").map(|rel| String::from("/data/") + rel).unwrap_or_default();
        sysui::usb_install(name, offset, data.len(), sysui::UsbState {
            on: usb_access(),
            pin_set: w & ST_PIN_SET != 0,
            opened: opened(),
            paired: self.fs.contents("/data/agent").is_some_and(|d| d.split(|&b| b == b'\n').any(|l| l.starts_with(b"peer "))),
            key_there: self.fs.contents(&path).is_some_and(|d| !d.is_empty()),
            same_key: self.fs.contents(&path).is_some_and(|d| d == data),
        })
    }
    /// trusted_ui.rs `prompt_words`, as written there.
    fn prompt_words(&self, i: Option<usize>, pid: u32) {
        let image = i.map(|i| (i, self.profile(i))).filter(|(i, p)| p.origin == super::policy::Origin::Image && !self.apps[*i].as_ref().is_some_and(|a| a.new_hash));
        let (why, n) = image.as_ref().map_or(([0; sysui::WHY], 0), |(_, p)| sysui::manifest_why(p.text()));
        let name = image.and_then(|(i, _)| self.apps[i].as_ref().map(|a| a.owner.clone())).unwrap_or_default();
        let mut m = Message::new(EXECUTE, SCREEN_PROMPT_WHY, 0).with_arg(pid);
        for (d, b) in m.data.iter_mut().zip(name.bytes().take(sysui::PICTURE_NAME)) {
            *d = b;
        }
        call(m);
        for (k, piece) in why[..n].chunks(32).enumerate() {
            let mut m = Message::new(EXECUTE, SCREEN_PROMPT_WHY, k as u32 + 1).with_arg(pid);
            m.data[..piece.len()].copy_from_slice(piece);
            call(m);
        }
    }
    /// trusted_ui.rs `app_title` (the stand-in's apps keep their name).
    fn app_title(&self, i: usize) -> (String, bool) {
        self.apps[i].as_ref().map_or((String::new(), false), |a| (a.name.to_ascii_uppercase(), a.new_hash))
    }
    /// trusted_ui.rs `ui_sys`.
    pub fn ui_sys(&mut self, i: usize, verb: &str, line: &str) -> String {
        let mut words = line.split_whitespace().skip(1);
        let ok = |b: bool| String::from(if b { "ok\n" } else { "error\n" });
        match (verb, words.next()) {
            ("passcode", None) => {
                let w = with(|s| s.word);
                String::from(if w & ST_PIN_SET != 0 { "set=1" } else { "set=0" }) + if w & ST_ENTRY != 0 { " busy=1\n" } else { " busy=0\n" }
            }
            ("passcode", Some(what @ ("set" | "off"))) => {
                let mut salts = [0u8; 32];
                if !self.entropy.fill(&mut salts) {
                    return String::from("error no entropy\n");
                }
                let mut m = Message::new(EXECUTE, SCREEN_PASSCODE, (what == "set") as u32);
                m.put_text(&salts);
                let r = call(m);
                if r.op == OK && what == "set" {
                    crate::log!("trusted ui: passcode KDF {} iterations", r.arg);
                }
                ok(r.op == OK)
            }
            ("usb", None) => format!("on={} busy={} here=1 wait={}\n", usb_access() as u8, with(|s| s.usb_asking) as u8, cable_wait(clock::now_ns())),
            ("usb", Some("on")) => String::from(ask_usb()),
            ("usb", Some("off")) => String::from(if call(Message::new(EXECUTE, SCREEN_USB, 0)).op == OK { "ok\n" } else { "error not saved\n" }),
            ("lock", _) => ok(call(Message::new(EXECUTE, SCREEN_LOCK, 0)).arg == 1),
            ("consent", Some(word)) => {
                let Some(cap) = Cap::parse(word) else { return String::from("error usage: consent net|mic|camera|bluetooth|install-apps\n") };
                String::from(match self.consent_verb(i, cap) {
                    Decision::Allow => "allow\n",
                    Decision::Deny => "deny\n",
                    Decision::Ask => "pending\n",
                })
            }
            ("notify", Some(_)) => {
                let (title, installed) = self.app_title(i);
                let text = line.trim_start().strip_prefix("notify").unwrap_or("").trim();
                with(|s| s.notes.post(&title, installed, text));
                ok(true)
            }
            ("notifications", None) => with(|s| s.notes.lines()),
            _ => ok(false),
        }
    }

    /// mod.rs `poll_runtime` and `drain_touch`: the touches Display hands
    /// this process (it keeps those of system UI and the band), each to
    /// device.rs `touch`. Returns the app that got a touch, if any did.
    pub fn display_touch(&mut self) -> Option<usize> {
        let r = call(Message::new(EXECUTE, SCREEN_TOUCH, TOUCH_SAMPLE));
        let t = r.text();
        let mut got = None;
        for k in 0..(r.arg as usize).min(TOUCH_REPORTS) {
            let down = t[k * 6 + 4] != 0;
            if down {
                self.last_touch_ns = clock::now_ns();
            }
            got = self.foreground.filter(|_| self.focused);
        }
        got
    }

    /// mod.rs `open_data`: /data comes in now, then Home starts (mod.rs
    /// `poll_runtime` starts it once /data is open).
    pub fn open_data(&mut self) {
        if let Some((dirs, data)) = with(|s| s.pending.take()) {
            load(&mut self.fs, &dirs, &data);
        }
        self.book = super::manifest::Book::load(&mut self.fs);
        if self.home.is_none() && self.fs.stat(super::HOME_APP).is_some() {
            if let Ok(home) = self.launch(super::HOME_APP, None) {
                self.home = Some(home);
                self.set_foreground(Some(home));
            }
        }
    }

    /// trusted_ui.rs `ui_tick`, `ui_prompt`, `ui_events` and `ui_switch`.
    pub fn ui_tick(&mut self) {
        let front = if self.focused { self.foreground.and_then(|i| self.apps[i].as_ref()).map_or(0, |a| a.pid) } else { 0 };
        with(|s| {
            s.front = front;
            if let Some(pid) = s.consent.prompt.as_ref().map(|p| p.pid).filter(|&p| p != s.front) {
                s.consent.cancel(pid);
            }
        });
        if let Some(pid) = with(|s| s.screen_prompt.as_ref().map(|(p, _, _)| *p).filter(|&p| p != s.front)) {
            with(|s| s.screen_prompt = None);
            call(Message::new(EXECUTE, SCREEN_PROMPT, 0).with_arg(pid));
        }
        if with(|s| s.word & ST_SCREEN_SHARE == 0 && s.screen_share.is_some()) {
            with(|s| s.screen_share = None);
            let _ = self.fs.unlink("/tmp/.agent-screen", false);
        }
        // ui_prompt
        let (want, asked) = with(|s| (s.consent.prompt.as_ref().map(|p| (p.pid, p.cap.display_word())), s.asked));
        if want != asked {
            if let Some((pid, _)) = with(|s| s.asked.take()) {
                call(Message::new(EXECUTE, SCREEN_PROMPT, 0).with_arg(pid));
            }
            if let Some((pid, cap)) = want {
                let i = self.index_of(pid);
                let (title, installed) = i.map_or((String::new(), true), |i| self.app_title(i));
                self.prompt_words(i, pid);
                let mut m = Message::new(EXECUTE, SCREEN_PROMPT, cap).with_arg(pid);
                put_title(&mut m, &title);
                m.tail[0] = installed as u8;
                if call(m).op == OK {
                    with(|s| s.asked = want);
                } else {
                    with(|s| s.consent.cancel(pid));
                }
            }
        }
        let app = self.foreground.filter(|&f| self.apps[f].is_some());
        let mut flags = (self.focused as u32) * SYNC_FOCUSED | with(|s| s.asleep as u32) * SYNC_ASLEEP;
        let (title, installed) = app.map_or((String::new(), false), |f| self.app_title(f));
        if app.is_some() {
            flags |= SYNC_APP | (installed as u32) * SYNC_INSTALLED;
        }
        let mut m = Message::new(EXECUTE, SCREEN_SYNC, flags);
        m.arg = with(|s| s.notes.list.len() as u32);
        put_title(&mut m, &title);
        // The app in front, which a pairing prompt is shown over (Display's rule).
        m.tail[..4].copy_from_slice(&front.to_le_bytes());
        let r = call(m);
        if r.op == OK {
            self.ui_events(r.arg, u32::from_le_bytes([r.data[0], r.data[1], r.data[2], r.data[3]]));
        }
        let (to, from) = (mode(), with(|s| s.shown));
        if to != from {
            with(|s| s.shown = to);
            if from == Mode::App {
                let _ = self.fs.unlink("/tmp/.agent-screen", false);
                if matches!(to, Mode::Lock | Mode::Entry) {
                    with(|s| {
                        s.screen_share = None;
                        s.screen_prompt = None;
                        s.screen_denied = None;
                    });
                }
            }
            crate::log!("trusted ui: {}", match to {
                Mode::Lock => "locked",
                Mode::Entry => "passcode pad",
                Mode::Prompt => "prompt",
                Mode::App => if from == Mode::Lock { "unlocked" } else { "closed" },
            });
        }
    }

    /// trusted_ui.rs `ui_events`.
    fn ui_events(&mut self, events: u32, answered: u32) {
        if events & EV_WRONG != 0 {
            crate::log!("trusted ui: wrong passcode");
        }
        if events & EV_WAITED != 0 {
            crate::log!("trusted ui: passcode not checked: waiting");
        }
        if events & EV_IDLE != 0 {
            crate::log!("trusted ui: idle");
        }
        if events & EV_CHANGED != 0 {
            let set = with(|s| s.word & ST_PIN_SET != 0);
            crate::log!("trusted ui: {}", if set { "passcode set" } else { "passcode off" });
        }
        if events & EV_SCREEN_REVOKED != 0 {
            with(|s| s.screen_share = None);
            let _ = self.fs.unlink("/tmp/.agent-screen", false);
            crate::log!("trusted ui: screen share revoked");
        }
        if events & EV_ANSWER != 0 {
            with(|s| s.answers += 1);
        }
        if events & EV_ANSWER != 0 && with(|s| s.bt_up == Some(answered)) {
            // trusted_ui.rs: the pairing prompt's answer goes to the host (`bt_prompt` here).
            let allow = events & EV_ALLOW != 0;
            with(|s| {
                s.bt_up = None;
                s.other_answer = Some((answered, allow));
            });
            crate::log!("trusted ui: {}", if allow { "pairing confirmed" } else { "pairing refused" });
        } else if events & EV_ANSWER != 0 && answered == sysui::SystemAsk::PID {
            let allow = events & EV_ALLOW != 0;
            with(|s| s.system.closed(allow));
            crate::log!("trusted ui: {}", if allow { "system approved" } else { "system not approved" });
        } else if events & EV_ANSWER != 0 && answered == sysui::USB_PROMPT_PID {
            with(|s| s.usb_asking = false);
            crate::log!("trusted ui: {}", if events & EV_ALLOW != 0 { "usb access on" } else { "usb access not turned on" });
        } else if events & EV_ANSWER != 0 && with(|s| s.screen_prompt.as_ref().is_some_and(|(p, _, _)| *p == answered)) {
            let (pid, owner, one_shot) = with(|s| s.screen_prompt.take().unwrap());
            let allow = events & EV_ALLOW != 0;
            let granted = with(|s| allow && s.word & ST_SCREEN_SHARE != 0 && s.front == pid);
            if granted {
                with(|s| {
                    s.screen_share = Some((pid, owner, one_shot));
                    s.screen_denied = None;
                });
                crate::log!("trusted ui: screen share allowed");
            } else {
                with(|s| {
                    s.screen_share = None;
                    s.screen_denied = Some(pid);
                });
                crate::log!("trusted ui: screen share denied");
            }
        } else if events & EV_ANSWER != 0 {
            let asked = with(|s| {
                s.asked = None;
                s.consent.prompt.as_ref().filter(|p| p.pid == answered).map(|p| (p.owner.clone(), p.cap))
            });
            if let Some((owner, cap)) = asked {
                let allow = events & EV_ALLOW != 0;
                with(|s| s.consent.answer(allow));
                if let Some(&(c, _)) = super::policy::CAPS.iter().find(|(c, _)| c.bit() as u32 == cap.0) {
                    self.record_consent(&owner, c, allow);
                }
            }
        }
        if events & EV_OPENED != 0 {
            crate::log!("trusted ui: volume open");
            self.open_data();
        }
        if events & EV_HOME != 0 && self.focused && !covers() {
            self.set_foreground(self.home);
        }
    }
}

/// Put what the disk kept into /data (World::boot_with, mod.rs `open_data`).
pub fn load(fs: &mut super::fs::Fs, dirs: &[String], data: &[(String, Vec<u8>)]) {
    for dir in dirs {
        let _ = fs.mkdir(dir);
    }
    for (path, bytes) in data {
        if let Some(f) = fs.writable(path, true, true, 0) {
            f.clear();
            f.extend_from_slice(bytes);
        }
    }
    fs.changed.clear();
}
