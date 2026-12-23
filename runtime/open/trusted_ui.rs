//! The Open Runtime's side of the trusted system UI. The band, the lock
//! screen, the passcode pad and keyboard and the permission prompts are
//! Display's (system/compositor/server.rs, under the rules of trusted.rs):
//! Display draws them into scanout, which this process does not map, reads
//! every touch first and keeps the ones that are theirs, and checks the
//! passcode against Storage's key block itself. What is left here:
//!
//! - telling Display what the band says (the title of the app in front, from
//!   the image's /apps/.home, with "INSTALLED" for an app the Agent installed,
//!   whatever title it chose; MIC and CAM) and what the lock screen counts;
//! - the consent rules and answers (sysui.rs `Consent`, policy.rs): a prompt
//!   is asked of Display for the app in front, and Display hands back only
//!   the user's answer;
//! - following Display's state word (every answer carries it): while system
//!   UI is up the app in front hears FOCUS_LOST, its presents are not shown,
//!   nothing records and synthetic touches (`bench`) stop; the log lines the
//!   tests wait for ("[open] trusted ui: ...");
//! - which /dev/violet/sys commands an app may give (sysui.rs `may`), and
//!   Settings' "passcode set" and "passcode off", which start Display's pad.
//!
//! A compromised Open Runtime can lie in the band's title or refuse to ask
//! for a prompt, but it cannot draw over the band, the lock screen or a
//! prompt, read their pixels, see the passcode's keys, or try a passcode.
use super::device;
use super::mic_policy;
use super::policy::{Cap, Decision};
use super::sysui::{self, Mode};
use super::{sys, Runtime};
use crate::protocol::*;
use alloc::string::String;

const _: () = assert!(
    mic_policy::MODE_APP == Mode::App as u32
        && mic_policy::MODE_LOCK == Mode::Lock as u32
        && mic_policy::MODE_ENTRY == Mode::Entry as u32
        && mic_policy::MODE_PROMPT == Mode::Prompt as u32
);

/// The passcode record of the builds before the key block held it, which
/// the first VioletFS volume moved in from the flat files: never an app's.
pub const LOCK_FILE: &str = "/data/.lock";

#[derive(Clone, Copy)]
enum VoiceAction {
    /// OFF -> "talk", ACTIVE -> "end"
    ToggleStop,
    /// OFF -> "talk", ACTIVE -> toggle "mute" / "talk"
    ToggleMute,
}

#[path = "voice_header.rs"]
mod voice_header;
use voice_header::VoiceUi;

struct ReleasePrompt {
    pid: u32,
    until: u64,
    candidate: super::appstore::PreparedRelease,
    answer: Option<bool>,
}

struct State {
    consent: sysui::Consent,
    notes: sysui::Notes,
    /// Display's state word as it last answered (protocol.rs ST_*).
    word: u32,
    /// The overlay as last acted on (ui_switch), and whether the runtime was focused.
    shown: Mode,
    /// The pid of the app on screen (0: none, or the runtime not in front).
    front: u32,
    /// The installed app on screen, if it is one (mod.rs `bundle_of`: the
    /// Shield's owner all its programs share). A browser's renderer, which
    /// is never the process on screen, asks for the app's capabilities too.
    front_owner: String,
    /// The prompt Display was asked to show (pid, capability bit).
    asked: Option<(u32, u32)>,
    /// Active ephemeral app-scoped screen share: (pid, owner, one_shot).
    /// Display holds the authoritative grant; this mirrors owner/mode for local checks.
    screen_share: Option<(u32, String, bool)>,
    /// Pending Display prompt for screen sharing: (pid, owner, one_shot).
    screen_prompt: Option<(u32, String, bool)>,
    release_prompt: Option<ReleasePrompt>,
    /// Recent user denial on a screen-share prompt for `pid` (consumed once by caller).
    screen_denied: Option<u32>,
    /// What the last SYNC said, to send another when it changes.
    told: [u32; 10],
    /// The island's answer (os/agent.js `e`): set when the agent begins to speak, gone 2.6 s
    /// after it has fallen silent.
    answered: bool,
    spoke: bool,
    hush_at: u64,
    /// `fp.edgeRows` is three (None: not read yet).
    pub(super) edge_rows: Option<bool>,
    /// What Display is told of the look in SYNC tail[7]: bit 0, the agent's liquid at the top
    /// edge over the front camera (round 34's `agentDrop`: top) or beside the power key; bit 1,
    /// the prompts in Studio (`fp.form` studio). Read once, and again whenever look settings change.
    pub(super) drop_top: Option<u8>,
    /// Cached voice style and reduced motion in SCREEN_SYNC tail[7].
    header_options: Option<u8>,
    /// Actual pairing, seeded from disk once and updated by Agent's state publications.
    agent_paired: Option<bool>,
    /// True when the stored look settings deviate from untouched classic Ivory defaults.
    pub(super) non_classic: bool,
    /// Active theme ground (`0xffRRGGBB`) resolved from `fp.*` look settings.
    pub(super) fp_ground: Option<u32>,
    /// True after `/tmp/.home-tiles` reports a new `ground` value, until `fp.*` overrides it.
    pub(super) prefer_home_ground: bool,
    /// Last `ground` value observed in `/tmp/.home-tiles`.
    pub(super) last_home_ground: Option<u32>,
    /// Cached `time.city` index (`0..20`, default 0 = San Francisco) and `time.24h` (default false = 12-hour).
    pub(super) time_city: Option<usize>,
    pub(super) time_24h: Option<bool>,
    pub(super) fp_unlock: Option<bool>,
    battery_checked: Option<u64>,
    battery_present: bool,
    /// Its charge, percent (the band's battery pill prints it: bars.js `.bat`).
    battery_percent: u32,
    /// The charger's state (Power's POWER_INFO), read every CHARGE_EVERY_NS: on a charger,
    /// charging or full, the band's battery has its bolt.
    charge_checked: Option<u64>,
    charging: bool,
    synced_ns: u64,
    /// The screen is off (power.rs): Display locks.
    asleep: bool,
    /// The command being run came over USB (handset "@sys").
    usb: bool,
    /// Pixel V10 dual-ear top-bar voice glow state.
    voice: VoiceUi,
    /// Pending LocalMac overlay signing key enrollment prompt: `(sentinel_pid, pubkey, mac_name)`.
    enroll_prompt: Option<(u32, [u8; 65], String)>,
    /// The prompt about a whole system (`ask_system`).
    system: sysui::SystemAsk,
    /// The question about USB access is up (`usb on`), and the touches the cable sent.
    usb_asking: bool,
    cable: sysui::CableTouches,
    #[cfg(moto_board)]
    cable_sent: u32,
}

const ENROLL_PROMPT_PID: u32 = 0x7fff_fffe;

static mut STATE: Option<State> = None;
fn st() -> &'static mut State {
    // The runtime is one thread; this is touched only from its loop.
    unsafe {
        (*core::ptr::addr_of_mut!(STATE)).get_or_insert_with(|| State {
            consent: sysui::Consent::default(),
            notes: sysui::Notes::default(),
            word: 0,
            shown: Mode::App,
            front: 0,
            front_owner: String::new(),
            asked: None,
            screen_share: None,
            screen_prompt: None,
            release_prompt: None,
            screen_denied: None,
            told: [u32::MAX; 10],
            answered: false,
            spoke: false,
            hush_at: 0,
            edge_rows: None,
            drop_top: None,
            header_options: None,
            agent_paired: None,
            non_classic: false,
            fp_ground: None,
            prefer_home_ground: false,
            last_home_ground: None,
            time_city: None,
            time_24h: None,
            fp_unlock: None,
            battery_checked: None,
            battery_present: false,
            battery_percent: 0,
            charge_checked: None,
            charging: false,
            synced_ns: 0,
            asleep: false,
            usb: false,
            voice: VoiceUi::default(),
            enroll_prompt: None,
            system: sysui::SystemAsk::default(),
            usb_asking: false,
            cable: sysui::CableTouches::default(),
            #[cfg(moto_board)]
            cable_sent: 0,
        })
    }
}

/// A call to Display; its state word is kept.
pub(super) fn call(m: Message) -> Message {
    let r = m.call(sys::SLOT_DISPLAY);
    st().word = r.value;
    // Every SYNC consumes Display events, including the immediate screen-off call.
    if m.key == SCREEN_SYNC && r.op == OK && r.arg & EV_PROMPT_GONE != 0 {
        let gone = u32::from_le_bytes(r.data[16..20].try_into().unwrap());
        if gone != 0 {
            // A withdrawn question has no answer to save in /data/.grants.
            let s = st();
            if s.asked.is_some_and(|(pid, _)| pid == gone) {
                s.asked = None;
                s.consent.cancel(gone);
            }
            if s.screen_prompt.as_ref().is_some_and(|(pid, _, _)| *pid == gone) {
                s.screen_prompt = None;
            }
            if let Some(prompt) = s.release_prompt.as_mut().filter(|p| p.pid == gone) {
                prompt.answer = Some(false);
            }
            if s.enroll_prompt.as_ref().is_some_and(|(pid, _, _)| *pid == gone) {
                s.enroll_prompt = None;
            }
            #[cfg(not(target_arch = "aarch64"))]
            {
                let bt = super::btlink::service();
                if bt.prompt.up(gone) {
                    bt.prompt.refused(&mut bt.host);
                }
            }
        }
    }
    r
}

/// At start: Display reads the key block (a passcode locks the phone before
/// anything is shown, and /data stays closed until it is typed).
pub fn boot() {
    let r = call(Message::new(EXECUTE, SCREEN_SYNC, 0));
    if r.value & ST_STARTED == 0 {
        crate::log!("trusted ui: Display did not answer ({})", r.op);
    }
}
/// /data is open: load it now (false while the passcode is awaited).
pub fn opened() -> bool {
    st().word & ST_OPENED != 0
}
/// A prompt, the passcode pad or the lock screen owns the screen and touches.
pub fn covers() -> bool {
    Mode::from(st().word & SCREEN_MODE) != Mode::App
}
/// An overlay has been switched to (ui_switch ran): the app in front was
/// told FOCUS_LOST then, and hears FOCUS_GAINED only when it goes.
pub fn shown_over() -> bool {
    st().shown != Mode::App
}
pub fn locked() -> bool {
    st().word & ST_LOCKED != 0
}
/// Notify Display whether fingerprint lock-screen unlock is enabled.
pub fn fp_unlock_set(on: bool) -> bool {
    let r = call(Message::new(EXECUTE, SCREEN_FP, on as u32));
    if r.op == OK {
        st().fp_unlock = Some(r.arg == 1);
        true
    } else {
        false
    }
}
/// True when lock-screen fingerprint unlock should actively arm identification.
pub fn fp_armed() -> bool {
    let w = st().word;
    locked() && (w & ST_OPENED != 0) && (w & ST_FP_LOCKOUT == 0) && st().fp_unlock == Some(true)
}
/// Display's state word as it last answered.
pub fn word() -> u32 {
    st().word
}
/// After a fault (mod.rs `recover`): nothing more over the cable until Display has answered again.
pub fn forget_usb() {
    st().word &= !ST_USB;
}
/// USB access is on, and the phone unlocked.
#[cfg_attr(not(any(moto_board, fogona_board)), allow(dead_code))]
pub fn usb_access() -> bool {
    st().word & ST_USB != 0
}
/// The cable sent a touch (Moto G Pure: "@sys bench", which the runtime itself plays).
#[cfg(moto_board)]
pub fn cable_touch(now: u64) {
    let s = st();
    s.cable_sent = s.cable_sent.wrapping_add(1);
    s.cable.seen(s.cable_sent, now);
}
/// The last touch may have come from the cable and not from the person's hand.
fn cable_touched(now: u64) -> bool {
    cable_wait(now) != 0
}
/// How many seconds that lasts yet.
fn cable_wait(now: u64) -> u64 {
    // the Moto G Play's worker counts them (usb_access.h FG_USB_TOUCHES)
    #[cfg(fogona_board)]
    st().cable.seen(unsafe { (0x0950_0000 as *const u32).add(56).read_volatile() }, now);
    st().cable.wait(now)
}
/// Keep the state word from a call made elsewhere (touches, presents).
pub fn note_word(w: u32) {
    st().word = w;
}
/// The screen went off: Display locks, if there is a passcode.
pub fn screen_off() {
    let s = st();
    s.asleep = true;
    s.screen_share = None;
    s.screen_prompt = None;
    s.screen_denied = None;
    if let Some((pid, _, _)) = s.enroll_prompt.take() {
        call(Message::new(EXECUTE, SCREEN_PROMPT, 0).with_arg(pid));
    }
    // (Display refuses it by itself as the screen goes off)
    s.system.closed(false);
    s.usb_asking = false;
    call(Message::new(EXECUTE, SCREEN_SYNC, SYNC_ASLEEP));
}
/// Ask the person, for the app at `by`, about a whole system (`what`): the
/// owner's whose manifest Storage holds, the one being tried or the previous one.
/// Display words the prompt and tells Storage of a yes; `system_ask` only
/// hears of it. OK, DENIED (not now) or INVALID (nothing to ask about).
pub fn ask_system(by: &str, what: sysui::System) -> u32 {
    if st().consent.prompt.is_some() {
        return DENIED;
    }
    let r = call(Message::new(EXECUTE, SCREEN_PROMPT, what.cap()).with_arg(sysui::SystemAsk::PID));
    if r.op == OK {
        st().system.raised(by, what);
        note("system prompt");
    }
    r.op
}
/// Ask the person whether a computer on the cable may use the phone. Display
/// words the question, checks the passcode and has Storage keep a yes.
fn ask_usb() -> &'static str {
    if st().consent.prompt.is_some() {
        return "error not now\n";
    }
    match call(Message::new(EXECUTE, SCREEN_PROMPT, sysui::CAP_USB).with_arg(sysui::USB_PROMPT_PID)).op {
        OK => {
            st().usb_asking = true;
            note("usb access prompt");
            "ok pending\n"
        }
        INVALID => "error no storage\n",
        _ => "error not now\n",
    }
}
pub fn system_ask<R>(f: impl FnOnce(&mut sysui::SystemAsk) -> R) -> R {
    f(&mut st().system)
}
/// The manifest Storage held was replaced: a prompt about it goes.
pub fn system_replaced() {
    if st().system.replaced() {
        call(Message::new(EXECUTE, SCREEN_PROMPT, 0).with_arg(sysui::SystemAsk::PID));
    }
}
/// Whether there is a previous system to go back to.
pub fn can_go_back() -> bool {
    call(Message::new(EXECUTE, SCREEN_OS_BACK, 0)).arg == 1
}
/// Active ephemeral screen share, if Display still holds it.
pub fn screen_share_active() -> Option<(u32, String, bool)> {
    let s = st();
    if s.word & ST_SCREEN_SHARE == 0 {
        s.screen_share = None;
        return None;
    }
    s.screen_share.clone()
}
/// Explicitly revoke any active screen share at the trusted Display boundary.
pub fn screen_share_revoke() {
    let s = st();
    s.screen_share = None;
    if let Some((pid, _, _)) = s.screen_prompt.take() {
        call(Message::new(EXECUTE, SCREEN_PROMPT, 0).with_arg(pid));
    }
    call(Message::new(EXECUTE, SCREEN_SHARE, SHARE_REVOKE));
}
/// The app `pid` exited or was replaced: revoke any screen share or prompt bound to it.
pub fn screen_share_app_gone(pid: u32) -> bool {
    let mut cleared = false;
    let revoke_display = {
        let s = st();
        if s.screen_denied == Some(pid) {
            s.screen_denied = None;
        }
        if s.screen_prompt.as_ref().is_some_and(|(p, _, _)| *p == pid) {
            s.screen_prompt = None;
            cleared = true;
            true
        } else {
            false
        }
    };
    if revoke_display {
        call(Message::new(EXECUTE, SCREEN_PROMPT, 0).with_arg(pid));
    }
    if st().screen_share.as_ref().is_some_and(|(p, _, _)| *p == pid) {
        st().screen_share = None;
        call(Message::new(EXECUTE, SCREEN_SHARE, SHARE_REVOKE));
        cleared = true;
    }
    cleared
}
/// Ask Display to authorize one capture for foreground `(pid, owner)`.
/// Returns Ok(one_shot) only if Display's authoritative grant allows it right now.
pub fn screen_share_consume(pid: u32, owner: &str) -> Result<bool, &'static str> {
    let grant = {
        let s = st();
        if s.word & ST_SCREEN_SHARE == 0 {
            s.screen_share = None;
        }
        s.screen_share.clone()
    };
    match grant {
        Some((gp, gowner, one_shot)) if gp == pid && gowner == owner => {
            let r = call(Message::new(EXECUTE, SCREEN_SHARE, SHARE_CONSUME).with_arg(pid));
            if r.op == OK {
                if one_shot {
                    st().screen_share = None;
                }
                Ok(one_shot)
            } else {
                st().screen_share = None;
                Err("revoked")
            }
        }
        Some(_) => Err("wrong_app"),
        None => Err("none"),
    }
}
/// The screen is on again (power.rs).
pub fn screen_on() {
    st().asleep = false;
}
pub fn set_usb(on: bool) {
    st().usb = on;
}

pub fn voice_active() -> bool {
    st().voice.active
}

/// Live audio levels reported by the Agent app (or USB diagnostics).
pub fn set_voice(active: bool, muted: bool, out_level: u8, in_level: u8, token: Option<&str>, connecting: bool, now: u64) {
    st().voice.report(active, muted, out_level, in_level, token, connecting, now);
}

/// `fp.edgeRows` was set: the agent's edge in three rows, or two.
pub fn edge_rows_set(three: bool) {
    st().edge_rows = Some(three);
}

/// Agent publications update the pairing cache. Runtime's optimistic UI writes bypass this.
pub fn voice_agent_ui(value: &str) {
    if let Some((paired, _)) = value.split_once('|') {
        match paired {
            "0" => st().agent_paired = Some(false),
            "1" => st().agent_paired = Some(true),
            _ => {}
        }
    }
}

/// Voice style and motion settings leave the current app's ground unchanged.
pub fn voice_header_set() {
    st().header_options = None;
}

/// `fp.*` look settings changed: invalidate cached look/ground state so the next tick reloads it.
pub fn drop_top_set() {
    let s = st();
    s.drop_top = None;
    s.header_options = None;
    s.non_classic = false;
    s.fp_ground = None;
    s.prefer_home_ground = false;
}

/// `time.city` was set: city index `0..20` for status-bar local time.
pub fn time_city_set(city: usize) {
    st().time_city = Some(city);
}

/// `time.24h` was set: true for 24-hour clock, false for 12-hour clock (default).
pub fn time_24h_set(hour_24: bool) {
    st().time_24h = Some(hour_24);
}

/// Mirror Home's voice commands in the header immediately.
pub fn on_voice_cmd(cmd: &str, now: u64) {
    let (token, verb) = cmd.split_once(':').unwrap_or((cmd, cmd));
    if st().voice.command(token, verb, now) {
        st().told[6] = u32::MAX;
    }
}

/// Smooth 0..1 raised pulse wave (period in ms) for QEMU emulator demo audio.
fn demo_wave(ms: u64, period: u64) -> f32 {
    let p = (ms % period) as f32 / (period as f32);
    let tri = if p < 0.5 { p * 2.0 } else { (1.0 - p) * 2.0 };
    tri * tri * (3.0 - 2.0 * tri)
}

/// The band's status word (system/compositor/status_band.rs `paint_over`): bit 31 valid, bits
/// 0..16 the minute of the day, 16 Wi-Fi linked, 17 a battery, 18..25 its charge in percent,
/// 25..28 cellular signal state/bars (`0` hidden, `1..=5` = 0..4 bars lit), and `words`: BAND_LTE,
/// BAND_NO_SIM (wifi.rs `cell_band_words`) and BAND_CHARGING (protocol.rs).
fn band_status(minute: u32, wifi: bool, cell: u32, battery: bool, percent: u32, words: u32) -> u32 {
    let charge = if battery { percent.min(100) << 18 } else { 0 };
    let words = words & (BAND_LTE | BAND_NO_SIM | if battery { BAND_CHARGING } else { 0 });
    (1 << 31) | (minute & 0xffff) | (wifi as u32) << 16 | (battery as u32) << 17 | charge | ((cell & 7) << 25) | words
}

/// How often the band asks Power whether the phone is on its charger: a cable put in shows its
/// bolt within this long.
const CHARGE_EVERY_NS: u64 = 5_000_000_000;

/// Pack `(VOICE_* flags, out_u8, in_u8)` for `SCREEN_SYNC` request `tail[4..7]`.
fn voice_pack(now: u64, host_demo: bool) -> (u8, u8, u8) {
    st().voice.expire(now, host_demo);
    let v = &st().voice;
    if !v.active {
        return (0, 0, 0);
    }
    let mut flags = VOICE_ACTIVE;
    if v.muted {
        flags |= VOICE_MUTED;
    }
    if !v.demo(host_demo) {
        let (out, input) = v.levels(now);
        return (flags, out, input);
    }
    // On QEMU (no live paired Mac voice relay), synthesize a lively conversational
    // cadence so both ears respond organically to Start / Mute / Stop taps.
    if v.demo(host_demo) {
        let elapsed_ms = now.saturating_sub(v.started_ns) / 1_000_000;
        // Start in the both-active window so tapping either ear immediately blooms both glows.
        let phase = (elapsed_ms + 3_300) % 10_000;
        let syl_a = 0.50 + 0.50 * demo_wave(elapsed_ms, 340) * (0.62 + 0.38 * demo_wave(elapsed_ms + 110, 790));
        let syl_b = 0.50 + 0.50 * demo_wave(elapsed_ms + 170, 310) * (0.62 + 0.38 * demo_wave(elapsed_ms + 290, 710));
        let (out_f, in_f) = if v.muted {
            (0.84 * syl_a, 0.0)
        } else if phase < 3_200 {
            (0.86 * syl_a, 0.14)
        } else if phase < 5_000 {
            (0.82 * syl_a, 0.80 * syl_b)
        } else if phase < 7_800 {
            (0.14, 0.88 * syl_b)
        } else {
            (0.78 * syl_a, 0.76 * syl_b)
        };
        let out_u8 = (out_f.clamp(0.0, 1.0) * 255.0) as u8;
        let in_u8 = if v.muted { 0 } else { (in_f.clamp(0.0, 1.0) * 255.0) as u8 };
        return (flags, out_u8, in_u8);
    }
    (flags, 0, 0)
}
/// Files no app may open, list, rename or remove.
pub fn private_path(path: &str) -> bool {
    path == LOCK_FILE
}

/// Ask the user whether app `pid` (Violet Shield owner `owner`) may use
/// `cap`. Allow or Deny once answered (kept for this boot; policy.rs keeps
/// it across restarts in /data/.grants); Ask while the prompt is up, and the
/// caller asks again later (EAGAIN, or a wait that asks again). Deny at once,
/// with nothing remembered, when the app is not the one on screen, the phone
/// is locked or the passcode pad is up, or another prompt is up. Another
/// process of the installed app on screen asks as that app: LibJS's JIT
/// runs in a browser's render process, which was refused at once, never
/// asked, and ended on every page with a script.
pub fn request_consent(pid: u32, owner: &str, cap: Cap) -> Decision {
    let s = st();
    let blocked = s.word & (ST_LOCKED | ST_ENTRY) != 0;
    let front = pid != 0 && (s.front == pid || on_screen(&s.front_owner, owner));
    match s.consent.request(pid, owner, sysui::Cap(cap.bit() as u32), front, blocked) {
        sysui::Decision::Allow => Decision::Allow,
        sysui::Decision::Deny => Decision::Deny,
        sysui::Decision::Prompt => Decision::Ask,
    }
}

/// Whether `owner` is the installed app on screen (`front_owner`; empty: the
/// app on screen is from the boot image, where only its own process asks).
fn on_screen(front_owner: &str, owner: &str) -> bool {
    !front_owner.is_empty() && front_owner == owner
}

/// App `pid`'s prompt for `cap` is up and unanswered: a system call that
/// needs the answer waits for it (Wait::Consent) and then runs again.
pub fn pending(pid: u32, cap: Cap) -> bool {
    st().consent.prompt.as_ref().is_some_and(|p| p.pid == pid && p.cap.0 == cap.bit() as u32)
}
/// What device.rs `ready` answers for a call to run again from the start.
pub const RESTART: i32 = i32::MIN;

/// What the user answered this boot for `owner` and `cap`, if they were
/// asked. Only this is the user's word: a Deny from `request_consent` may
/// just mean "not now" (not on screen, locked, another prompt up), so keep
/// (in /data/.grants) only what this returns.
pub fn user_answer(owner: &str, cap: Cap) -> Option<bool> {
    st().consent.decided(owner, sysui::Cap(cap.bit() as u32))
}

/// App `owner` was installed or uninstalled (manifest.rs `forget_consent`):
/// this boot's answers for the name go, so they never reach a new program.
pub fn forget_consent(owner: &str) {
    st().consent.forget(owner);
}

/// "[open] trusted ui: WHAT" in the open log (the tests wait for these).
#[inline(never)]
fn note(what: &str) {
    crate::log!("trusted ui: {}", what);
}

/// The Bluetooth host's pairing prompt (bluetooth.rs `PairPrompt`): asked
/// of Display over the app on screen, only while no consent prompt is up
/// (it waits), never while the phone is locked, asleep or the passcode pad
/// is up (then the pairing is refused at once: bluetooth.rs `prompt_gate`).
/// AArch32 only: on AArch64 the Bluetooth service (component 23) asks
/// Display itself and hears the answer itself; Display takes no pairing
/// prompt from this process there.
#[cfg(not(target_arch = "aarch64"))]
fn bt_prompt() {
    let s = st();
    let (blocked, busy) = super::bluetooth::prompt_gate(s.word, s.asleep, s.consent.prompt.is_some(), s.asked.is_some());
    let front = s.front;
    let bt = super::btlink::service();
    match bt.prompt.step(&mut bt.host, front, blocked, busy) {
        super::bluetooth::PromptAct::Show { pid, text } => {
            let mut m = Message::new(EXECUTE, SCREEN_PROMPT, sysui::CAP_PAIR).with_arg(pid);
            m.put_text(&text);
            if call(m).op == OK {
                note("pairing prompt");
            } else {
                bt.prompt.refused(&mut bt.host);
            }
        }
        super::bluetooth::PromptAct::Withdraw { pid } => {
            call(Message::new(EXECUTE, SCREEN_PROMPT, 0).with_arg(pid));
        }
        super::bluetooth::PromptAct::Nothing => {}
    }
}

/// Up to TITLE bytes of a title, zero-padded, for a message's text.
fn put_title(m: &mut Message, title: &str) {
    let mut t = [0u8; 40];
    for (d, b) in t.iter_mut().zip(title.bytes().take(sysui::TITLE)) {
        *d = b;
    }
    m.put_text(&t);
}

impl Runtime {
    /// Synchronize cached `fp.*` look state and `/tmp/.home-tiles` ground, preferring whichever
    /// changed more recently so both Settings toggles and Home renders take effect immediately.
    fn sync_band_look(&mut self) -> (u8, bool, Option<u32>) {
        let hg = self.home_ground();
        if hg != st().last_home_ground {
            st().last_home_ground = hg;
            if hg.is_some() {
                st().prefer_home_ground = true;
            }
        }
        if st().drop_top.is_none() {
            let is = |key, value| self.setting(key).is_some_and(|v| v.trim() == value) as u8;
            let keyed = self.setting("fp.agentKey").is_some_and(|v| !matches!(v.trim(), "" | "off")) as u8;
            let form = self.setting("fp.form");
            let theme = self.setting("fp.theme");
            let appearance = self.setting("fp.appearance");
            let ground = self.setting("fp.ground");
            let boxes = self.setting("fp.box");
            let depth = self.setting("fp.depth");
            let look = sysui::resolve_band_look(
                form.as_deref(),
                theme.as_deref(),
                appearance.as_deref(),
                ground.as_deref(),
                boxes.as_deref(),
                depth.as_deref(),
                cfg!(band_over_app),
            );
            st().drop_top = Some(is("fp.agentDrop", "top") | (look.studio as u8) << 1 | keyed << 2);
            st().non_classic = look.non_classic;
            st().fp_ground = look.ground;
        }
        let s = st();
        let active_ground = if s.prefer_home_ground { hg.or(s.fp_ground) } else { s.fp_ground.or(hg) };
        (s.drop_top.unwrap_or(0), s.non_classic, active_ground)
    }

    pub(super) fn active_ground(&mut self) -> Option<u32> {
        self.sync_band_look().2
    }

    /// One pass of the loop: the prompt Display should show, what the band
    /// says, a slice of a running passcode check (Display's, done in its
    /// SYNC), and overlays coming and going.
    pub fn ui_tick(&mut self, now: u64) {
        let front = if self.focused { self.foreground.and_then(|f| self.apps[f].as_ref()).map_or(0, |a| a.pid) } else { 0 };
        st().front = front;
        cable_touched(now);
        let owner = if self.focused { self.foreground.and_then(|f| self.bundle_of(f)) } else { None };
        if st().front_owner.as_str() != owner.unwrap_or("") {
            st().front_owner = String::from(owner.unwrap_or(""));
        }
        // A prompt whose app went away or left the screen is withdrawn (one
        // raised by another process of the app on screen stays).
        let migration_cable = credential_cable();
        let s = st();
        if let Some(pid) = s.consent.prompt.as_ref().filter(|p| p.pid != s.front && !on_screen(&s.front_owner, &p.owner)).map(|p| p.pid) {
            s.consent.cancel(pid);
        }
        if let Some((pid, _, _)) = s.screen_prompt.as_ref().filter(|(p, _, _)| *p != s.front).cloned() {
            s.screen_prompt = None;
            call(Message::new(EXECUTE, SCREEN_PROMPT, 0).with_arg(pid));
        }
        if s.release_prompt.as_ref().is_some_and(|p| {
            p.pid != front || now >= p.until || s.asleep || s.usb || s.word & ST_LOCKED != 0
        }) || migration_cable {
            if let Some(prompt) = st().release_prompt.take() {
                call(Message::new(EXECUTE, SCREEN_PROMPT, 0).with_arg(prompt.pid));
            }
        }
        if st().word & ST_SCREEN_SHARE == 0 && st().screen_share.is_some() {
            st().screen_share = None;
            let _ = self.fs.unlink("/tmp/.agent-screen", false);
        }
        self.ui_prompt();
        #[cfg(not(target_arch = "aarch64"))]
        bt_prompt();
        let app = self.foreground.filter(|&f| self.apps[f].is_some());
        let indicators = (device::mic::active() as u32) * SYNC_MIC | ((self.camera && device::camera::wanted()) as u32) * SYNC_CAM;
        let mut flags = indicators | (self.focused as u32) * SYNC_FOCUSED | (st().asleep as u32) * SYNC_ASLEEP;
        let (title, installed) = app.map_or((String::new(), false), |f| self.app_title(f));
        if app.is_some() {
            flags |= SYNC_APP | (installed as u32) * SYNC_INSTALLED;
        }
        let counts = (st().notes.list.len() as u32).min(0xffff) | (self.sentinel.warnings.min(0xffff) as u32) << 16;
        let key = sysui::band_key(Mode::App, app.and_then(|f| self.apps[f].as_ref()).map_or(0, |a| a.pid), title.as_bytes(), flags);
        if st().agent_paired.is_none() {
            st().agent_paired = Some(self.agent_paired());
        }
        let host_demo = !cfg!(any(moto_board, fogona_board)) && st().agent_paired == Some(false);
        let was_live = st().voice.active;
        let (mut v_flags, v_out, v_in) = voice_pack(now, host_demo);
        // A live call alone does not tell us who is recording. A second reader
        // must always bring the mic lamp back, even if the Agent is still live.
        if v_flags == VOICE_ACTIVE && device::mic::single_reader()
            && self.background_listener().is_some_and(|n| self.started_from(n, "/apps/agent"))
        {
            v_flags |= VOICE_AGENT_MIC_ONLY;
        }
        if was_live && !st().voice.active {
            // A stalled Agent must process End before it can resume the old call.
            // Give it a fresh token so its queued pre-timeout telemetry stays stale.
            st().voice.cmd_seq = st().voice.cmd_seq.wrapping_add(1);
            let end = alloc::format!("expired{}:end", st().voice.cmd_seq);
            on_voice_cmd(&end, now);
            self.ephemeral_settings.insert(String::from("agent.cmd"), end);
            let state = if st().agent_paired == Some(true) { "1|idle|0" } else { "0|unpaired|0" };
            self.ephemeral_settings.insert(String::from("agent.ui"), String::from(state));
        }
        let voice_word = (v_flags as u32) | ((v_out as u32) << 8) | ((v_in as u32) << 16);
        if st().battery_checked.is_none_or(|t| now.saturating_sub(t) >= 30_000_000_000) {
            let battery = super::request(GET, POWER, 0);
            st().battery_checked = Some(now);
            st().battery_present = battery.op == OK && battery.value <= 100;
            st().battery_percent = if st().battery_present { battery.value } else { 0 };
        }
        if st().charge_checked.is_none_or(|t| now.saturating_sub(t) >= CHARGE_EVERY_NS) {
            // POWER_INFO's tail word 0: the charger's state in its low four bits
            let info = super::request_with(GET, POWER, POWER_INFO, 0);
            let state = u32::from_le_bytes([info.tail[0], info.tail[1], info.tail[2], info.tail[3]]) & 0xf;
            st().charge_checked = Some(now);
            st().charging = info.op == OK && matches!(state, POWER_CHARGE_CHARGING | POWER_CHARGE_FULL);
        }
        if st().time_city.is_none() {
            st().time_city = Some(self.setting("time.city").and_then(|v| v.trim().parse().ok()).unwrap_or(0));
        }
        if st().time_24h.is_none() {
            st().time_24h = Some(self.setting("time.24h").is_some_and(|v| matches!(v.trim(), "1" | "on" | "true")));
        }
        if st().fp_unlock.is_none() && opened() {
            let on = self.setting("fp.unlock").is_some_and(|v| matches!(v.trim(), "1" | "on" | "true"));
            fp_unlock_set(on);
        }
        let utc_secs = (super::timesync::wall_ns(now) / 1_000_000_000) as i64;
        let minute = super::tz::band_minute(utc_secs, st().time_city.unwrap_or(0), st().time_24h.unwrap_or(false));
        let words = self.wifi.cell_band_words() | if st().charging { BAND_CHARGING } else { 0 };
        let status = band_status(minute, self.wifi.linked(), self.wifi.cell_band_bits(), st().battery_present, st().battery_percent, words);
        let island = self.island_word(now, v_flags & VOICE_ACTIVE != 0);
        let (drop_top, non_classic, active_ground) = self.sync_band_look();
        // tail[7]: bit 0, the agent's liquid at the top edge (round 34); bit 1, Studio's prompts;
        // bit 2 (9 Dec), the agent's key stands at the foot of Home and Home is in front: the
        // droplet gives way to it there (Faceplate os/agentkey.js). Bits 3..5 are the voice
        // style, bit 6 is reduced motion, and bit 7 is a connecting live voice session.
        let home_front = app.is_some() && app == self.home;
        let layout = drop_top & if home_front { 7 } else { 3 };
        if st().header_options.is_none() {
            let style = self.setting("fp.agentLook").unwrap_or_default();
            let reduce = self.setting("fp.reduce").is_some_and(|v| v.trim() == "on");
            st().header_options = Some(voice_header::options(0, &style, reduce, false));
        }
        let drop = voice_header::options(layout, "", false, st().voice.active && st().voice.connecting && !st().voice.demo(host_demo))
            | st().header_options.unwrap_or(0);
        if let Some(rgb) = sysui::select_sync_ground(home_front, non_classic, active_ground) {
            flags |= sync_ground_bits(rgb);
        }
        let told = [key[0], key[1], key[2], key[3], counts, flags, voice_word, status, island, drop as u32];
        let sync_period = if !st().asleep && v_flags & VOICE_ACTIVE != 0 {
            if cfg!(any(moto_board, fogona_board)) { 80_000_000 } else { 40_000_000 }
        } else {
            100_000_000
        };
        let s = st();
        // Display needs a call to do its work: each pass while a passcode is
        // checked or something waits for us; while system UI is up (its
        // back-off count, its taps' arming); and otherwise when anything the
        // band shows changed, or every 100 ms (the idle lock) / 33 ms (voice glow).
        let due = s.word & (ST_CHECKING | ST_EVENTS) != 0
            || covers()
            || told != s.told
            || now.wrapping_sub(s.synced_ns) >= sync_period;
        if due {
            s.told = told;
            s.synced_ns = now;
            let mut m = Message::new(EXECUTE, SCREEN_SYNC, flags);
            m.arg = counts;
            put_title(&mut m, &title);
            m.data[24..28].copy_from_slice(&status.to_le_bytes());
            // the island (round 22): its tone, then its version, the phase, answered
            m.data[28..32].copy_from_slice(&island.to_be_bytes());
            // The app in front, which a pairing prompt is shown over (Display's rule).
            m.tail[..4].copy_from_slice(&st().front.to_le_bytes());
            m.tail[4] = v_flags;
            m.tail[5] = v_out;
            m.tail[6] = v_in;
            m.tail[7] = drop;
            let r = call(m);
            if r.op == OK {
                self.ui_events(r.arg, u32::from_le_bytes([r.data[0], r.data[1], r.data[2], r.data[3]]), now);
            }
        }
        let (mode, was) = (Mode::from(st().word & SCREEN_MODE), st().shown);
        if mode != was {
            st().shown = mode;
            self.ui_switch(was, mode);
        }
    }

    /// The prompt Display shows is the one Consent has up (or none).
    fn ui_prompt(&mut self) {
        let want = st().consent.prompt.as_ref().map(|p| (p.pid, p.cap.display_word()));
        if want == st().asked {
            return;
        }
        if let Some((pid, _)) = st().asked.take() {
            call(Message::new(EXECUTE, SCREEN_PROMPT, 0).with_arg(pid));
        }
        let Some((pid, cap)) = want else { return };
        let i = (0..self.apps.len()).find(|&i| self.apps[i].as_ref().is_some_and(|a| a.pid == pid));
        let (title, installed) = i.map_or((String::new(), true), |i| self.app_title(i));
        self.prompt_words(i, pid);
        let mut m = Message::new(EXECUTE, SCREEN_PROMPT, cap).with_arg(pid);
        put_title(&mut m, &title);
        m.tail[0] = installed as u8;
        if call(m).op == OK {
            st().asked = want;
        } else {
            // Not now (locked, the pad up): no answer is kept.
            st().consent.cancel(pid);
        }
    }

    /// What Studio's prompt says of app `i` besides its title, told Display just before it
    /// (protocol SCREEN_PROMPT_WHY): for an app of the boot image, its picture (named as its
    /// folder is) and why it asks (its manifest's `why:` line, sysui.rs `manifest_why`); for
    /// anything else nothing (Display says the agent installed it).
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

    /// What happened in Display since the last SYNC.
    fn ui_events(&mut self, events: u32, answered: u32, now: u64) {
        if events & EV_WRONG != 0 {
            note("wrong passcode");
        }
        if events & EV_WAITED != 0 {
            note("passcode not checked: waiting");
        }
        if events & EV_IDLE != 0 {
            note("idle");
        }
        if events & EV_CHANGED != 0 {
            let set = st().word & ST_PIN_SET != 0;
            note(if set { "passcode set" } else { "passcode off" });
            if !set {
                fp_unlock_set(false);
            }
        }
        let migration_answer = events & (EV_ANSWER | EV_CREDENTIAL_MIGRATION)
            == (EV_ANSWER | EV_CREDENTIAL_MIGRATION);
        // A Bluetooth pairing prompt's answer goes to the host (bluetooth.rs
        // `PairPrompt`; AArch32: on AArch64 it is the Bluetooth service's).
        #[cfg(not(target_arch = "aarch64"))]
        let bt_answered = {
            let bt = super::btlink::service();
            let up = !migration_answer && events & EV_ANSWER != 0 && bt.prompt.up(answered);
            if up {
                let allow = events & EV_ALLOW != 0;
                bt.prompt.answer(&mut bt.host, answered, allow);
                note(if allow { "pairing confirmed" } else { "pairing refused" });
            }
            up
        };
        #[cfg(target_arch = "aarch64")]
        let bt_answered = false;
        if events & EV_SCREEN_REVOKED != 0 {
            st().screen_share = None;
            let _ = self.fs.unlink("/tmp/.agent-screen", false);
            note("screen share revoked");
        }
        if migration_answer {
            let valid = st().front == answered && !locked() && opened() && !st().asleep && !credential_cable();
            if let Some(p) = st().release_prompt.as_mut().filter(|p| p.pid == answered) {
                p.answer = Some(valid && events & EV_ALLOW != 0);
            }
        } else if bt_answered {
        } else if events & EV_ANSWER != 0 && answered == sysui::SystemAsk::PID {
            let allow = events & EV_ALLOW != 0;
            st().system.closed(allow);
            note(if allow { "system approved" } else { "system not approved" });
            if st().system.kept() && self.overlay.left_alone {
                // Its slot is marked: what was left alone for the system before is this one's now.
                self.overlay_load();
            }
        } else if events & EV_ANSWER != 0 && answered == sysui::USB_PROMPT_PID {
            st().usb_asking = false;
            note(if events & EV_ALLOW != 0 { "usb access on" } else { "usb access not turned on" });
        } else if events & EV_ANSWER != 0 && st().enroll_prompt.as_ref().is_some_and(|(p, _, _)| *p == answered) {
            let (_, pubkey, mac_name) = st().enroll_prompt.take().unwrap();
            let allow = events & EV_ALLOW != 0;
            if allow && !locked() {
                self.overlay_finish_enroll(pubkey, &mac_name);
                note("local mac enrolled");
            } else {
                note("local mac enroll denied");
            }
        } else if events & EV_ANSWER != 0 && st().screen_prompt.as_ref().is_some_and(|(p, _, _)| *p == answered) {
            let (pid, owner, one_shot) = st().screen_prompt.take().unwrap();
            let allow = events & EV_ALLOW != 0;
            if allow && st().word & ST_SCREEN_SHARE != 0 && st().front == pid {
                st().screen_share = Some((pid, owner, one_shot));
                st().screen_denied = None;
                note("screen share allowed");
            } else {
                st().screen_share = None;
                st().screen_denied = Some(pid);
                note("screen share denied");
            }
        } else if events & EV_ANSWER != 0 {
            let s = st();
            let asked = s.consent.prompt.as_ref().filter(|p| p.pid == answered).map(|p| (String::from(p.owner.as_str()), p.cap));
            s.asked = None;
            if let Some((owner, cap)) = asked {
                let allow = events & EV_ALLOW != 0;
                s.consent.answer(allow);
                // The user answered: policy.rs keeps it across restarts.
                if let Some(&(c, _)) = super::policy::CAPS.iter().find(|(c, _)| c.bit() as u32 == cap.0) {
                    self.record_consent(&owner, c, allow);
                }
            }
        }
        if events & EV_OPENED != 0 {
            note("volume open");
            self.open_data();
        }
        if events & EV_HOME != 0 && self.focused && !covers() {
            // The band held for a second: Home (device.rs `touch` does the
            // same for a press just below it), the app closing into its tile
            // on the closing movement, as os/shell.js's band hold calls close().
            if !self.close_to_home() {
                if let Some(i) = self.foreground {
                    self.lifecycle(i, super::abi::LIFECYCLE_FOCUS_LOST);
                }
                self.set_foreground(None);
                self.show_home();
            }
        }
        if (events & (EV_VOICE_LEFT | EV_VOICE_RIGHT) != 0) && self.focused && !covers() {
            // Pixel V10 AgentStatusControls:
            // - OFF + tap either ear -> START ("talk")
            // - ACTIVE + tap left ear -> STOP ("end")
            // - ACTIVE + tap right ear -> MUTE / UNMUTE ("mute" / "talk")
            let left = events & EV_VOICE_LEFT != 0;
            self.dispatch_voice_action(now, if left { VoiceAction::ToggleStop } else { VoiceAction::ToggleMute }, "trusted ui");
        }
        if events & (EV_AGENT_OPEN | EV_AGENT_AWAY) != 0 {
            self.agent_pull(events, now);
        }
    }

    /// The top strip pulled down (EV_AGENT_OPEN) or pushed up (EV_AGENT_AWAY) while the agent
    /// is there (Faceplate 0.22: "the island is a sign, not the only handle").
    fn agent_pull(&mut self, events: u32, now: u64) {
        if !self.focused || covers() || !st().voice.active {
            return;
        }
        if events & EV_AGENT_AWAY != 0 {
            self.dispatch_voice_action(now, VoiceAction::ToggleStop, "top strip");
        } else if events & EV_AGENT_OPEN != 0 {
            let path = "/apps/agent";
            if let Some(n) = (0..self.apps.len()).find(|&n| self.started_from(n, path)) {
                if self.foreground != Some(n) {
                    self.set_foreground(Some(n));
                    self.refresh(n);
                    self.lifecycle(n, super::abi::LIFECYCLE_FOCUS_GAINED);
                }
            } else if let Ok(n) = self.launch(path, &[], None) {
                self.set_foreground(Some(n));
            }
            crate::log!("top strip: the agent's screen");
        }
    }

    /// (9 Dec) Whether the agent is on (its live voice call): a press of the power key then sends it
    /// away instead of putting the screen out.
    pub fn agent_on(&self) -> bool {
        st().voice.active
    }

    /// Start or end the live Agent voice call (used by Power double-press).
    pub fn toggle_agent_voice_call(&mut self, now: u64) -> &'static str {
        self.dispatch_voice_action(now, VoiceAction::ToggleStop, "power double")
    }

    /// The power key held: start the live Agent voice call; if it is on already, leave it on.
    pub fn summon_agent_voice_call(&mut self, now: u64) -> &'static str {
        if st().voice.active {
            return "talk";
        }
        self.dispatch_voice_action(now, VoiceAction::ToggleStop, "power hold")
    }

    /// The island in Display's band (Faceplate 0.22): its tone r, g, b and a byte of its
    /// version (bits 3-5: 1 word, 2 tab, 3 hidden, 4 line; 0 none), whether the agent has
    /// answered (bit 2) and its phase (bits 0-1: listening, thinking, speaking). The agent's
    /// app says the version and the tone (`agent.isle`: "word|rrggbb|thinking", empty when its
    /// form has no island) and its phase (`agent.ui`).
    fn island_word(&mut self, now: u64, active: bool) -> u32 {
        let isle = self.ephemeral_settings.get("agent.isle").cloned().unwrap_or_default();
        let mut parts = isle.split('|');
        let style: u32 = match parts.next().unwrap_or("") {
            "word" => 1,
            "tab" => 2,
            "hidden" => 3,
            "line" => 4,
            _ => 0,
        };
        let tone = parts.next().and_then(|t| u32::from_str_radix(t, 16).ok()).unwrap_or(0x0000_0000) & 0x00ff_ffff; // (until the agent has said its page's colour the liquid pours black, never a light grey)
        let thinking = parts.next() == Some("1");
        let edged = parts.next() == Some("edge");
        let speaking = self.ephemeral_settings.get("agent.ui").is_some_and(|u| u.split('|').nth(1) == Some("speaking"));
        let s = st();
        if !active {
            s.answered = false;
            s.spoke = false;
        } else if speaking {
            s.answered = true;
            s.spoke = true;
            s.hush_at = 0;
        } else if s.spoke {
            s.spoke = false;
            s.hush_at = now + 2_600_000_000;
        } else if s.hush_at != 0 && now >= s.hush_at {
            s.answered = false;
            s.hush_at = 0;
        }
        let phase: u32 = if speaking { 2 } else if thinking { 1 } else { 0 };
        // the edge in three rows (round 27's `edgeRows`, a look setting kept in /data/settings):
        // read once, and again whenever it is set (device.rs "set")
        if s.edge_rows.is_none() {
            // round 32: two rows in use; the ramp of three only when chosen ("three" is round 31's
            // word for it)
            s.edge_rows = Some(self.setting("fp.edgeRows").is_some_and(|v| matches!(v.trim(), "ramp" | "three")));
        }
        let three = s.edge_rows == Some(true);
        tone << 8 | (three as u32) << 7 | (edged as u32) << 6 | style << 3 | (s.answered as u32) << 2 | phase
    }

    fn dispatch_voice_action(&mut self, now: u64, action: VoiceAction, source: &str) -> &'static str {
        let (seq, verb, was_active, active, muted) = {
            let s = st();
            let v = &mut s.voice;
            let prev = v.active;
            v.cmd_seq = v.cmd_seq.wrapping_add(1);
            let verb = if !v.active { "talk" }
                else if matches!(action, VoiceAction::ToggleStop) { "end" }
                else if v.muted { "talk" } else { "mute" };
            let token = alloc::format!("t{}", v.cmd_seq);
            v.command(&token, verb, now);
            s.told[6] = u32::MAX;
            (v.cmd_seq, verb, prev, v.active, v.muted)
        };
        self.ephemeral_settings.insert(String::from("agent.cmd"), alloc::format!("t{seq}:{verb}"));
        // Optimistically sync agent.ui immediately so Home's big bottom mic button mirrors
        // every Start / Mute / Stop trigger right away (honest Connecting when waking).
        let paired = self.ephemeral_settings.get("agent.ui").map_or(true, |cur| !cur.starts_with("0|"));
        if paired {
            let ui_state = if !active {
                "1|idle|0"
            } else if muted {
                "1|muted|0"
            } else if !cfg!(any(moto_board, fogona_board)) && st().agent_paired == Some(false) {
                "1|listening|65"
            } else if !was_active {
                "1|connecting|0"
            } else {
                "1|listening|0"
            };
            self.ephemeral_settings.insert(String::from("agent.ui"), String::from(ui_state));
        }
        crate::log!("{}: voice {}", source, verb);
        verb
    }

    fn ui_switch(&mut self, from: Mode, to: Mode) {
        let held = st().word & ST_DOWN != 0;
        if from == Mode::App {
            // Covered: the app stops drawing and recording, drops any press
            // in progress, and no synthetic touch follows.
            self.frames.bench = None;
            self.shell.forget_finger();
            // a finger holding the agent's screen from the bottom edge: it goes back to 1
            self.lip_cancel();
            if let Some(f) = self.foreground.filter(|_| self.focused) {
                self.lifecycle(f, super::abi::LIFECYCLE_FOCUS_LOST);
            }
        }
        note(match to {
            Mode::Lock => "locked",
            Mode::Entry => "passcode pad",
            Mode::Prompt => "prompt",
            Mode::App => if from == Mode::Lock { "unlocked" } else { "closed" },
        });
        if from == Mode::App {
            // Clear any staged screen capture image whenever system UI covers the screen.
            let _ = self.fs.unlink("/tmp/.agent-screen", false);
            if matches!(to, Mode::Lock | Mode::Entry) {
                st().screen_share = None;
                st().screen_prompt = None;
                st().release_prompt = None;
                st().screen_denied = None;
            }
            // Under system UI nothing records unless an already-active authorized
            // background voice session continues across the lock screen (Display's
            // trusted band still shows MIC). Passcode entry, permission prompts,
            // and ordinary foreground apps always stop recording.
            if self.audio && !mic_policy::keep_mic_on_ui_switch(to as u32, self.background_listener().is_some()) {
                super::request(EXECUTE, MICROPHONE, MIC_OFF);
            }
            if self.camera {
                device::camera::want(false);
            }
        }
        if to == Mode::App {
            if self.audio && self.background_listener().is_some() {
                device::mic::resume(true);
            }
            self.shell.arm_with(held);
            match self.foreground {
                // Only on screen: the refocus in poll_runtime does it later.
                Some(f) if self.focused => {
                    self.refresh(f);
                    self.lifecycle(f, super::abi::LIFECYCLE_FOCUS_GAINED);
                }
                Some(_) => {}
                None => self.shell.dirty = true,
            }
        }
    }

    /// A call refused for `cap` while app `i`'s prompt for it is up waits for
    /// the user's answer instead (Wait::Consent), then runs again.
    pub fn consent_wait(&self, i: usize, cap: Cap) -> Option<super::Wait> {
        let pid = self.apps[i].as_ref()?.pid;
        pending(pid, cap).then_some(super::Wait::Consent { cap })
    }

    /// The app's name for the band and prompts: the image's title for an
    /// app from the boot image, its file name for anything installed (whose
    /// title the installer chose). At most 20 letters; upper case unless Studio's prompts are on.
    fn app_title(&self, i: usize) -> (String, bool) {
        let Some(a) = self.apps[i].as_ref() else { return (String::new(), false) };
        // The app's own name: an installed bundle runs as /apps/NAME/bin/....
        let name = a.path.strip_prefix("/apps/").map_or(a.path.as_str(), |r| r.split('/').next().unwrap_or(r));
        let authentic = !a.new_hash && self.is_authentic_layer(&a.path, &a.digest);
        let installed = (!authentic && self.fs.from_layer(&a.path)) || a.new_hash;
        let listed = core::str::from_utf8(self.fs.contents("/apps/.home").unwrap_or(&[])).unwrap_or("");
        let title = listed.lines().filter(|_| !installed).find_map(|l| l.strip_prefix(name)?.strip_prefix('\t')).unwrap_or(name);
        // in Studio the name as it is written ("Allow Compass to"); the old prompts print capitals
        let studio = st().drop_top.is_some_and(|d| d & 2 != 0);
        (title.bytes().take(20).map(|b| if studio { b as char } else { b.to_ascii_uppercase() as char }).collect(), installed)
    }

    /// What `may` needs to know about the caller of a /dev/violet/sys command.
    fn caller(&self, i: usize) -> sysui::Caller {
        let path = self.apps[i].as_ref().map_or("", |a| a.path.as_str());
        // new_hash: written since boot, or another app's program started by
        // an app (manifest.rs `exec_identity`), which is not that app.
        let image = self
            .apps[i]
            .as_ref()
            .is_some_and(|a| !a.new_hash && (!self.fs.from_layer(path) || self.is_authentic_layer(path, &a.digest)));
        let is = |p: &str| image && path == p;
        let (home, settings, agent) = (is(super::HOME_APP), is(super::wifi::SETTINGS_APP), is(super::appstore::INSTALLER));
        let covered = covers();
        sysui::Caller {
            front: self.focused && self.foreground == Some(i) && !covered,
            system: home || settings || agent,
            opener: home || agent,
            settings,
            home,
            usb: st().usb,
            locked: locked(),
            covered,
        }
    }

    /// A protected update may commit only from the foreground genuine Store
    /// after a fresh Display approval for this unchanged staged release.
    pub(super) fn protected_release_consent(&self, i: usize, candidate: &super::appstore::PreparedRelease) -> Result<(), &'static str> {
        let app = self.apps[i].as_ref().ok_or("not allowed")?;
        let pid = app.pid;
        if app.path != super::STORE_APP || app.new_hash || self.fs.from_layer(&app.path) || self.foreground != Some(i)
            || !self.focused || self.power.asleep || !credential_display_ready(pid) || credential_cable() {
            return Err("protected release needs the trusted Store in front");
        }
        if !candidate.requires_migration_approval() { return Ok(()); }
        let now = sys::now_ns();
        if st().release_prompt.as_ref().is_some_and(|p| p.pid == pid && p.candidate == *candidate && now < p.until) {
            return match st().release_prompt.as_ref().and_then(|p| p.answer) {
                Some(true) => { st().release_prompt = None; Ok(()) },
                Some(false) => { st().release_prompt = None; Err("credential migration denied") },
                None => Err("credential migration pending"),
            };
        }
        if st().release_prompt.is_some() || st().consent.prompt.is_some() || st().asked.is_some()
            || st().screen_prompt.is_some() || st().enroll_prompt.is_some() {
            return Err("credential migration busy");
        }
        let mut m = Message::new(EXECUTE, SCREEN_PROMPT, CAP_CREDENTIAL_MIGRATION).with_arg(pid);
        put_title(&mut m, candidate.name());
        if call(m).op != OK { return Err("credential migration busy"); }
        st().release_prompt = Some(ReleasePrompt { pid, until: now.saturating_add(120_000_000_000), candidate: candidate.clone(), answer: None });
        Err("credential migration pending")
    }

    pub(super) fn cancel_protected_release(&self, name: &str) {
        if st().release_prompt.as_ref().is_some_and(|p| p.candidate.name() == name) {
            let prompt = st().release_prompt.take().unwrap();
            if prompt.answer.is_none() {
                call(Message::new(EXECUTE, SCREEN_PROMPT, 0).with_arg(prompt.pid));
            }
        }
    }

    pub(super) fn confirmed_protected_release(&self, i: usize, name: &str) -> Result<super::appstore::PreparedRelease, &'static str> {
        let app = self.apps[i].as_ref().ok_or("not allowed")?;
        if app.path != super::STORE_APP || app.new_hash || self.fs.from_layer(&app.path)
            || self.foreground != Some(i) || !self.focused || self.power.asleep
            || !credential_display_ready(app.pid) || credential_cable() {
            return Err("protected release needs the trusted Store in front");
        }
        let Some(p) = st().release_prompt.as_ref() else { return Err("credential migration canceled"); };
        if p.pid != app.pid || p.candidate.name() != name || sys::now_ns() >= p.until {
            return Err("credential migration canceled");
        }
        match p.answer {
            None => Err("credential migration pending"),
            Some(false) => { st().release_prompt = None; Err("credential migration denied") },
            Some(true) => Ok(st().release_prompt.take().unwrap().candidate),
        }
    }

    /// Raise Display's trusted prompt to enroll a LocalMac P-256 signing key for `/apps/*` overlays.
    /// Strictly refused while locked, asleep, or covered by system UI.
    pub fn request_overlay_enroll(&mut self, pubkey: [u8; 65], mac_name: &str) -> Result<&'static str, &'static str> {
        if locked() || covers() || st().asleep || !opened() {
            return Err("locked or busy");
        }
        if st().consent.prompt.is_some()
            || st().asked.is_some()
            || st().screen_prompt.is_some()
            || st().enroll_prompt.is_some()
        {
            return Err("busy");
        }
        let title = super::overlay::prompt_name(mac_name, sysui::TITLE);
        let mut m = Message::new(EXECUTE, SCREEN_PROMPT, sysui::CAP_INSTALL_APPS).with_arg(ENROLL_PROMPT_PID);
        m.put_text(title.as_bytes());
        if call(m).op == OK {
            st().enroll_prompt = Some((ENROLL_PROMPT_PID, pubkey, String::from(mac_name)));
            note("local mac enroll prompt");
            Ok("consent_required")
        } else {
            Err("busy")
        }
    }

    /// Raise Display's trusted prompt to share the foreground app `fg` with the Agent.
    pub fn request_screen_share(&mut self, fg: usize, one_shot: bool) -> &'static str {
        let Some((pid, owner)) = self.apps[fg].as_ref().map(|a| (a.pid, a.owner.clone())) else {
            return "no_foreground_app";
        };
        if st().screen_denied == Some(pid) {
            st().screen_denied = None;
            return "denied";
        }
        if let Some((ppid, _, _)) = st().screen_prompt {
            return if ppid == pid { "pending" } else { "busy" };
        }
        if st().consent.prompt.is_some() || st().asked.is_some() {
            return "busy";
        }
        let (title, installed) = self.app_title(fg);
        let cap = if one_shot { sysui::CAP_SCREEN_ONCE } else { sysui::CAP_SCREEN_APP };
        let mut m = Message::new(EXECUTE, SCREEN_PROMPT, cap).with_arg(pid);
        put_title(&mut m, &title);
        m.tail[0] = installed as u8;
        if call(m).op == OK {
            st().screen_prompt = Some((pid, owner, one_shot));
            "consent_required"
        } else {
            "busy"
        }
    }

    /// The trusted UI's check of a /dev/violet/sys command, before it runs.
    pub fn ui_may(&self, i: usize, line: &str) -> Result<(), &'static str> {
        let mut w = line.split_whitespace();
        let Some(verb) = w.next() else { return Ok(()) };
        let caller = self.caller(i);
        sysui::may(verb, w.next(), &caller)?;
        let agent = self.apps[i].as_ref().is_some_and(|a| a.path == super::appstore::INSTALLER);
        // (Moto G Pure: the cable can also send the command itself)
        if sysui::needs_a_hand(line, agent) && (caller.usb || cable_touched(sys::now_ns())) {
            note("refused: the last touch came from the cable");
            return Err("error touch the phone\n");
        }
        Ok(())
    }

    /// Whether the cable may write this now (sysui.rs `usb_install`).
    #[cfg_attr(not(any(moto_board, fogona_board)), allow(dead_code))]
    pub fn usb_may_install(&self, name: &str, offset: usize, data: &[u8]) -> bool {
        let w = st().word;
        let path = name.strip_prefix("data/").map(|rel| String::from("/data/") + rel).unwrap_or_default();
        let allowed = sysui::usb_install(name, offset, data.len(), sysui::UsbState {
            on: usb_access(),
            pin_set: w & ST_PIN_SET != 0,
            opened: opened(),
            paired: self.agent_paired(),
            key_there: self.fs.with(&path, |d| !d.is_empty()) == Some(true),
            same_key: self.fs.with(&path, |d| d == data) == Some(true),
        });
        if !allowed {
            note("usb install refused: USB access is off");
        }
        allowed
    }

    /// "passcode" (set=0|1 busy=0|1), "passcode set", "passcode off" (Settings
    /// in front; Display's keypad asks for the digits), "lock", "consent
    /// CAP" (allow, deny or pending), "notify TEXT", "notifications" (Home),
    /// "usb" (on=0|1 busy=0|1 here=0|1 wait=SECONDS until a touch is a hand's), "usb on" (Settings: Display asks), "usb off".
    pub fn ui_sys(&mut self, i: usize, verb: &str, line: &str) -> String {
        let mut words = line.split_whitespace().skip(1);
        let ok = |b: bool| String::from(if b { "ok\n" } else { "error\n" });
        match (verb, words.next()) {
            ("passcode", None) => {
                let w = st().word;
                String::from(if w & ST_PIN_SET != 0 { "set=1" } else { "set=0" }) + if w & ST_ENTRY != 0 { " busy=1\n" } else { " busy=0\n" }
            }
            ("passcode", Some(what @ ("set" | "off"))) => {
                // A salt for the new passcode and one for the key block's
                // wrap: Display has no random generator.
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
            ("usb", None) => {
                let bit = |b: bool| if b { "1" } else { "0" };
                // (the emulator has no cable: Settings leaves the row out)
                alloc::format!("on={} busy={} here={} wait={}\n", bit(usb_access()), bit(st().usb_asking), bit(cfg!(any(moto_board, fogona_board))), cable_wait(sys::now_ns()))
            }
            ("usb", Some("on")) => String::from(ask_usb()),
            ("usb", Some("off")) => {
                let saved = call(Message::new(EXECUTE, SCREEN_USB, 0)).op == OK;
                note("usb access off");
                String::from(if saved { "ok\n" } else { "error not saved\n" })
            }
            ("lock", _) => ok(call(Message::new(EXECUTE, SCREEN_LOCK, 0)).arg == 1),
            ("brightness", None) => {
                let r = call(Message::new(EXECUTE, SCREEN_BRIGHTNESS, u32::MAX));
                alloc::format!("{}\n", r.arg)
            }
            ("brightness", Some(val)) => {
                let Ok(pct) = val.parse::<u32>() else { return String::from("error usage: brightness [0..100]\n") };
                let r = call(Message::new(EXECUTE, SCREEN_BRIGHTNESS, pct.min(100)));
                alloc::format!("{}\n", r.arg)
            }
            ("consent", Some(word)) => {
                let Some(cap) = Cap::parse(word) else { return String::from("error usage: consent net|mic|camera|bluetooth|install-apps\n") };
                // Only a power the app's manifest declares, still unanswered, raises a prompt.
                String::from(match self.consent_verb(i, cap) {
                    Decision::Allow => "allow\n",
                    Decision::Deny => "deny\n",
                    Decision::Ask => "pending\n",
                })
            }
            ("notify", Some(_)) => {
                // An installed app's notification says so (sysui.rs `post`).
                let (title, installed) = self.app_title(i);
                let text = line.trim_start().strip_prefix("notify").unwrap_or("").trim();
                st().notes.post(&title, installed, text);
                ok(true)
            }
            ("notifications", None) => st().notes.lines(),
            _ => ok(false),
        }
    }
}

/// Fresh Display gate; the PID is obtained from the trapped app by Runtime.
pub fn credential_display_ready(pid:u32)->bool {
    pid!=0 && call(Message::new(EXECUTE, SCREEN_VAULT_QUERY, 0).with_arg(pid)).op==OK
}
pub fn credential_cable()->bool { st().usb || cable_touched(sys::now_ns()) }
