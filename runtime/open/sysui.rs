//! The Open Runtime's half of the trusted system UI's rules, without the
//! screen or seL4, so the host tests (runtime/open/tests/sysui_host.rs, `make
//! test-unit`) run them as is. The other half, what is drawn and what a touch
//! does (the band, the keypad, the passcode, the prompts' buttons), is
//! Display's (system/compositor/trusted.rs, re-exported here); trusted_ui.rs
//! connects the runtime to it.
//!
//! - Secure prompts: which capability may be asked for, by whom, and the
//!   answers this boot (`Consent`). Display shows the prompt and returns
//!   only the user's answer.
//! - Notifications (`Notes`): the lock screen shows only their count.
//! - Which /dev/violet/sys commands an app may give (`may`).
use alloc::string::String;
use alloc::vec::Vec;

#[path = "../../system/compositor/trusted.rs"]
pub mod trusted;
pub use trusted::*;

#[allow(dead_code)]
#[path = "../../apps/lib/violet/src/faceplate/tokens.rs"]
mod tokens;

/// A capability a prompt asks for, in policy.rs's expected shape (one bit of
/// its `Caps`): only these are ever prompted for. They are exactly
/// policy.rs's CONSENT bits: for any other capability the user's answer
/// would not be what decides (policy::ask settles it from the manifest), so
/// no prompt may ask it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cap(pub u32);
impl Cap {
    pub const INSTALL_APPS: Cap = Cap(CAP_INSTALL_APPS);
    pub const NET: Cap = Cap(CAP_NET);
    pub const MIC: Cap = Cap(CAP_MIC);
    pub const CAMERA: Cap = Cap(CAP_CAMERA);
    pub const HCI: Cap = Cap(CAP_HCI);
    pub const BLUETOOTH: Cap = Cap(CAP_BLUETOOTH);
    pub const JIT: Cap = Cap(CAP_JIT);
    pub const LLM: Cap = Cap(CAP_LLM);
    /// Sentinel grants are 16-bit. Display already uses bit 14 for a
    /// one-time screen capture. Only translate at the prompt boundary.
    pub const USB_SERIAL: Cap = Cap(1 << 14);
    pub fn display_word(self) -> u32 {
        if self == Self::USB_SERIAL { CAP_USB_SERIAL } else { self.0 }
    }
    /// What the prompt says the app wants to do.
    pub fn words(self) -> Option<&'static str> {
        cap_words(self.display_word())
    }
    pub fn named(name: &str) -> Option<Cap> {
        Some(match name {
            "install-apps" => Cap::INSTALL_APPS,
            "net" => Cap::NET,
            "mic" => Cap::MIC,
            "camera" => Cap::CAMERA,
            "bluetooth" => Cap::BLUETOOTH,
            "jit" => Cap::JIT,
            "usb-serial" => Cap::USB_SERIAL,
            "llm" => Cap::LLM,
            "hci" => Cap::HCI,
            _ => return None,
        })
    }
}

/// policy.rs's Decision: Prompt here means "asked, not answered yet".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    Allow,
    Deny,
    Prompt,
}

// ---- secure prompts ----

pub struct Ask {
    pub pid: u32,
    pub owner: String,
    pub cap: Cap,
}

#[derive(Default)]
pub struct Consent {
    pub prompt: Option<Ask>,
    /// Answers this boot: (owner, cap bit, allowed), oldest first.
    answers: Vec<(String, u32, bool)>,
}

impl Consent {
    pub fn decided(&self, owner: &str, cap: Cap) -> Option<bool> {
        self.answers.iter().find(|a| a.0 == owner && a.1 == cap.0).map(|a| a.2)
    }
    /// An app asks. `front`: the caller is the app on screen; `blocked`: the
    /// phone is locked or the passcode pad is up. Only the app in front can
    /// raise a prompt, one at a time; an answer is kept for the boot, so a
    /// denied app cannot ask again and again.
    pub fn request(&mut self, pid: u32, owner: &str, cap: Cap, front: bool, blocked: bool) -> Decision {
        if let Some(allowed) = self.decided(owner, cap) {
            return if allowed { Decision::Allow } else { Decision::Deny };
        }
        if cap.words().is_none() || blocked || !front {
            return Decision::Deny;
        }
        match &self.prompt {
            Some(p) if p.pid == pid && p.owner == owner && p.cap == cap => Decision::Prompt,
            Some(_) => Decision::Deny,
            None => {
                self.prompt = Some(Ask { pid, owner: String::from(owner), cap });
                Decision::Prompt
            }
        }
    }
    pub fn answer(&mut self, allow: bool) {
        if let Some(p) = self.prompt.take() {
            if self.answers.len() >= 32 {
                self.answers.remove(0);
            }
            self.answers.push((p.owner, p.cap.0, allow));
        }
    }
    /// A program was installed or removed under `owner`: this boot's answers
    /// for that name (and a prompt up for it) no longer hold.
    pub fn forget(&mut self, owner: &str) {
        self.answers.retain(|a| a.0 != owner);
        if self.prompt.as_ref().is_some_and(|p| p.owner == owner) {
            self.prompt = None;
        }
    }
    /// The asking app went away or left the front: no answer is kept.
    pub fn cancel(&mut self, pid: u32) -> bool {
        let gone = self.prompt.as_ref().is_some_and(|p| p.pid == pid);
        if gone {
            self.prompt = None;
        }
        gone
    }
}

/// What a prompt about a whole system asks for (update.rs): installing the
/// owner's that waits, only trying it, keeping the one being tried, or going
/// back to the one before.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum System {
    Install,
    Try,
    Keep,
    Back,
}
impl System {
    pub fn cap(self) -> u32 {
        match self {
            System::Install => CAP_OWNER_OS,
            System::Try => CAP_OWNER_TRY,
            System::Keep => CAP_OS_KEEP,
            System::Back => CAP_OS_BACK,
        }
    }
    /// It is about the manifest that waits in Storage.
    fn waits(self) -> bool {
        matches!(self, System::Install | System::Try)
    }
}

/// The prompt about a whole system (update.rs `update ask`, `keep` and `back`):
/// which app raised it and what came of it, for that app alone to hear. It
/// decides nothing: Display records the person's yes in Storage itself.
#[derive(Default)]
pub struct SystemAsk {
    by: String,
    /// What was asked, and what came of it. None: never asked, or what was
    /// asked about is no longer there.
    what: Option<System>,
    answer: Option<Decision>,
    /// The last yes that Storage holds for the manifest waiting there, and to
    /// which of the two it was: an install is not asked about twice, but a yes
    /// to a try is none to an install.
    yes: Option<System>,
}
impl SystemAsk {
    /// The pid Display shows the prompt for: no app's.
    pub const PID: u32 = 0x7fff_fffd;
    pub fn raised(&mut self, by: &str, what: System) {
        // (asked anew, only the answer to come counts)
        let yes = self.yes.filter(|_| !what.waits());
        *self = SystemAsk { by: String::from(by), what: Some(what), answer: Some(Decision::Prompt), yes };
    }
    pub fn up(&self) -> bool {
        self.answer == Some(Decision::Prompt)
    }
    /// `by`'s own prompt is up already.
    pub fn asking(&self, by: &str, what: System) -> bool {
        self.up() && self.by == by && self.what == Some(what)
    }
    /// The prompt is gone, with the person's yes or without it.
    pub fn closed(&mut self, allow: bool) {
        if self.up() {
            self.answer = Some(if allow { Decision::Allow } else { Decision::Deny });
            if allow && self.what.is_some_and(System::waits) {
                self.yes = self.what;
            }
        }
    }
    /// The person said yes to installing the system that waits, and it still waits.
    pub fn may_install(&self) -> bool {
        self.yes == Some(System::Install)
    }
    /// The prompt just answered was a yes to keeping the system being tried.
    pub fn kept(&self) -> bool {
        self.what == Some(System::Keep) && self.answer == Some(Decision::Allow)
    }
    /// Another manifest took the place of the one asked about. True: its
    /// prompt is still up and has to go.
    pub fn replaced(&mut self) -> bool {
        let waited = self.what.is_some_and(System::waits);
        let up = self.up() && waited;
        if up {
            self.closed(false);
        } else if waited {
            self.answer = None;
        }
        self.yes = None;
        up
    }
    /// The yes was used: the next system is asked about again.
    pub fn used(&mut self) {
        self.answer = None;
        self.yes = None;
    }
    /// `by` asked to go back, and the person said yes.
    pub fn may_go_back(&self, by: &str) -> bool {
        self.what == Some(System::Back) && self.by == by && self.answer == Some(Decision::Allow)
    }
    pub fn answer(&self, by: &str) -> &'static str {
        match self.answer.filter(|_| self.by == by) {
            None => "none",
            Some(Decision::Prompt) => "pending",
            Some(Decision::Allow) => "allowed",
            Some(Decision::Deny) => "denied",
        }
    }
}

// ---- USB access ----

/// The pid Display shows the question about USB access for: no app's. Its
/// answer is only noted; Display has Storage keep it (`SCREEN_USB`).
pub const USB_PROMPT_PID: u32 = 0x7fff_fffc;

/// What `usb_install` goes by: USB access as Display says it is now, and
/// whether this phone has been set up.
#[derive(Clone, Copy, Default)]
pub struct UsbState {
    pub on: bool,
    pub pin_set: bool,
    /// /data is open.
    pub opened: bool,
    /// A Mac is paired with the agent.
    pub paired: bool,
    /// The file named is there already, and holds what is sent now.
    pub key_there: bool,
    pub same_key: bool,
}

/// Whether the cable may write `name` (mod.rs `usb_installs`). With USB
/// access off only a phone nobody has set up takes anything: each of its two
/// publishing keys, once, whole (the same one again, if the cable went before
/// the phone's answer); and the empty block that ends it, which writes
/// nothing.
pub fn usb_install(name: &str, offset: usize, len: usize, s: UsbState) -> bool {
    if s.on {
        return true;
    }
    if !matches!(name, "data/.publish-key" | "data/.publish-code") || !s.opened || s.pin_set || s.paired {
        return false;
    }
    (offset, len) == (65, 0) || (offset, len) == (0, 65) && (!s.key_there || s.same_key)
}

/// Touches a computer sent over the cable: what an app's own page agrees to
/// (`needs_a_hand`) is not agreed to with one of those.
#[derive(Default)]
pub struct CableTouches {
    count: u32,
    at: Option<u64>,
}
/// How long after the last one a person's own touch is asked for.
pub const CABLE_TOUCH_NS: u64 = 60_000_000_000;
impl CableTouches {
    /// The worker's count of them, as it stands now.
    pub fn seen(&mut self, count: u32, now: u64) {
        if count != self.count {
            self.count = count;
            self.at = Some(now);
        }
    }
    pub fn recent(&self, now: u64) -> bool {
        self.wait(now) != 0
    }
    /// Seconds until a touch counts as a hand's again, begun ones too.
    pub fn wait(&self, now: u64) -> u64 {
        self.at.map_or(0, |t| CABLE_TOUCH_NS.saturating_sub(now.saturating_sub(t)).div_ceil(1_000_000_000))
    }
}

/// The commands a tap on an app's page gives about the system: the official
/// update in Settings and on Home, an offer on Home, to install or only to
/// try, and Display's questions as those two raise them (keeping the system
/// being tried, going back to the one before). Not the Agent's update: its
/// systems were agreed to on Home, and wait for Display's question (update.rs).
/// Both apps ask "update hand" as the key is tapped, before anything is fetched.
pub fn needs_a_hand(line: &str, agent: bool) -> bool {
    let mut w = line.split_whitespace();
    match (w.next(), w.next(), w.next()) {
        (Some("meter"), Some("allow" | "revoke"), _) => true,
        (Some("update"), Some("hand" | "manifest" | "ask" | "keep" | "back"), _) => !agent,
        (Some("set"), Some("agent.cmd"), Some(value)) => value.split_once(':').is_some_and(|(_, verb)| matches!(verb, "offer_accept" | "offer_try")),
        _ => false,
    }
}

// ---- notifications ----

#[derive(Default)]
pub struct Notes {
    /// "TITLE<TAB>TEXT" lines, newest last.
    pub list: Vec<String>,
}
impl Notes {
    /// `title`: the runtime's name for the app (trusted_ui.rs `app_title`);
    /// `installed`: not from the boot image. An installed app's title is
    /// whatever its installer chose, so it is always marked, and cannot pass
    /// for the system's.
    pub fn post(&mut self, title: &str, installed: bool, text: &str) {
        if self.list.len() >= 8 {
            self.list.remove(0);
        }
        // Control characters (tabs, newlines) would add fields or lines.
        let clean = |s: &str, n: usize| -> String { s.chars().take(n).map(|c| if c.is_control() { ' ' } else { c }).collect() };
        let mark = if installed { "INSTALLED " } else { "" };
        self.list.push(String::from(mark) + &clean(title, 24) + "\t" + &clean(text, 80) + "\n");
    }
    /// What the lock screen shows: how many, never what they say or from whom.
    pub fn summary(&self) -> String {
        match self.list.len() {
            0 => String::new(),
            1 => String::from("1 NOTIFICATION"),
            n => dec(n as u64) + " NOTIFICATIONS",
        }
    }
    pub fn lines(&self) -> String {
        self.list.concat()
    }
}

/// Why an app asks, as its manifest says it (a `why:` line, tools/build_initfs.py) and as Studio's
/// prompt prints it (trusted.rs `Words`): printable ASCII, ’ and · as 0x92 and 0xb7, anything
/// else left out, at most WHY bytes. Nothing (0 bytes) when the manifest gives no reason.
pub fn manifest_why(text: &str) -> ([u8; WHY], usize) {
    let mut out = [0u8; WHY];
    let mut n = 0;
    let Some(line) = text.lines().find_map(|l| l.trim_start().strip_prefix("why:")) else { return (out, 0) };
    for c in line.split('#').next().unwrap_or("").trim().chars() {
        let b = match c {
            '\u{2019}' => 0x92,
            '\u{b7}' => 0xb7,
            ' '..='~' => c as u8,
            _ => continue,
        };
        if n == WHY {
            break;
        }
        out[n] = b;
        n += 1;
    }
    (out, n)
}

/// A number in decimal (smaller than formatting it).
pub fn dec(mut n: u64) -> String {
    let mut b = [0u8; 20];
    let mut at = 20;
    loop {
        at -= 1;
        b[at] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    String::from(core::str::from_utf8(&b[at..]).unwrap_or(""))
}

// ---- who may give which /dev/violet/sys command ----

#[derive(Clone, Copy, Default)]
pub struct Caller {
    /// The app on screen (the runtime focused, the app in front, no overlay).
    pub front: bool,
    /// Home, Settings or the Agent from the boot image.
    pub system: bool,
    /// Home or the Agent from the boot image (they open apps for the user).
    pub opener: bool,
    pub settings: bool,
    pub home: bool,
    /// USB Diagnostics' "@sys" (handset): the developer at the cable.
    pub usb: bool,
    pub locked: bool,
    /// A prompt, the passcode pad or the lock screen is up.
    pub covered: bool,
}

/// Who may give a command: any of these callers (bits), and whether it is
/// refused while the phone is locked or system UI is up.
const FRONT: u8 = 1;
const SYSTEM: u8 = 2;
const OPENER: u8 = 4;
const USB: u8 = 8;
const HOME: u8 = 16;
const NOT_LOCKED: u8 = 32;
const NOT_COVERED: u8 = 64;
const RULES: [(&str, u8); 17] = [
    // Synthetic touches: never from an app, never onto system UI.
    ("bench", USB | NOT_COVERED),
    // The Bluetooth host from the Mac (btlink.rs `usb`): a developer's client,
    // a system one (bonds, pairing, connections encrypted with the bonds'
    // keys), so never while the phone is locked.
    ("bt", USB | NOT_LOCKED),
    ("open", FRONT | OPENER | USB | NOT_LOCKED | NOT_COVERED),
    ("launch", FRONT | OPENER | USB | NOT_LOCKED | NOT_COVERED),
    ("install-app", FRONT | SYSTEM | NOT_LOCKED | NOT_COVERED),
    ("home", FRONT | NOT_LOCKED | NOT_COVERED),
    ("apps", FRONT | NOT_LOCKED | NOT_COVERED),
    ("volume", FRONT | SYSTEM),
    ("sound", FRONT | SYSTEM),
    ("mic", FRONT | NOT_LOCKED),
    ("lock", FRONT | SYSTEM),
    ("brightness", SYSTEM),
    ("notifications", HOME | NOT_LOCKED),
    ("voice", SYSTEM | USB),
    // Agent screen-share / vision commands: never while locked or covered.
    ("screenshot", SYSTEM | NOT_LOCKED | NOT_COVERED),
    ("front", SYSTEM | NOT_LOCKED | NOT_COVERED),
    ("gesture", SYSTEM | NOT_LOCKED | NOT_COVERED),
];

/// Whether the foreground app `owner` may be shared with the paired Agent.
/// Sensitive system UI (Home, Settings, Agent, FingerID, the classic launcher,
/// and any built-in app holding privileged capabilities) is unconditionally excluded.
pub fn screen_share_target_allowed(owner: &str, image: bool, privileged_caps: bool) -> bool {
    if owner.is_empty() || matches!(owner, "apps" | "home" | "settings" | "agent" | "fingerid") {
        return false;
    }
    !(image && privileged_caps)
}

/// Unpair is authorized as a command from Settings, never a general setting.
pub fn agent_command_setting_allowed(value: &str) -> bool {
    !value.split_once(':').is_some_and(|(_, verb)| verb == "unpair")
}

/// Ok, or the answer that refuses the command.
pub fn may(verb: &str, arg: Option<&str>, c: &Caller) -> Result<(), &'static str> {
    let rule = match (verb, arg) {
        // Where the agent connects: the developer or a system app only.
        ("set", Some("relay" | "stun")) => SYSTEM | USB,
        ("set", Some("fp.unlock")) => return if (c.settings && c.front && !c.locked) || c.usb { Ok(()) } else { Err("error not allowed\n") },
        ("set", _) => FRONT | SYSTEM | USB,
        // Power off (power.rs): from the app on screen, never past the lock screen.
        ("power", Some("off" | "sheet")) => FRONT | NOT_LOCKED,
        ("location", _) => FRONT | NOT_LOCKED | NOT_COVERED,
        // Screen-share revocation is always allowed from the app in front or system/USB.
        ("screenshot", Some("display")) => SYSTEM,
        ("agent-unpair", _) => return if c.settings && c.front && !c.locked && !c.covered { Ok(()) } else { Err("error not allowed\n") },
        // Home's delete confirmation is meaningful only while Home is visible.
        // Agent and Settings keep their existing capability-checked install path.
        ("uninstall", _) if c.home => return if c.front && !c.locked && !c.covered { Ok(()) } else { Err("error not allowed\n") },
        ("screen-access", Some("on" | "off")) => return if c.settings && c.front && !c.locked { Ok(()) } else { Err("error not allowed\n") },
        ("screen-share", Some("stop")) => FRONT | SYSTEM | USB,
        ("screen-share", _) => SYSTEM | USB,
        // The governor, the raw power hardware and suspend to RAM (powerctl.rs): the cable or a system app.
        ("power", Some("dvfs" | "hw" | "spm" | "watch" | "suspend" | "spm-firmware" | "spm-start" | "spm-park" | "spm-mcdi")) => SYSTEM | USB,
        // USB access: turned on by Display's question alone, which Settings may ask for.
        ("usb", None) => return Ok(()),
        ("usb", _) => return if c.settings && c.front && !c.usb { Ok(()) } else { Err("error not allowed\n") },
        // Anyone may ask whether a passcode is set; only Settings in front changes it.
        ("passcode", None) => return Ok(()),
        ("passcode", _) => return if c.settings && c.front { Ok(()) } else { Err("error not allowed\n") },
        // The Shield's link to the Mac (shield.rs `link_sys`): the same.
        ("shield-link", None) => return Ok(()),
        ("shield-link", _) => return if c.settings && c.front { Ok(()) } else { Err("error not allowed\n") },
        _ => match RULES.iter().find(|r| r.0 == verb) {
            Some(r) => r.1,
            None => return Ok(()),
        },
    };
    if rule & NOT_LOCKED != 0 && c.locked {
        return Err("error locked\n");
    }
    if rule & NOT_COVERED != 0 && c.covered {
        return Err("error busy\n");
    }
    let who = (c.front as u8) * FRONT | (c.system as u8) * SYSTEM | (c.opener as u8) * OPENER | (c.usb as u8) * USB | (c.home as u8) * HOME;
    if rule & who != 0 { Ok(()) } else { Err("error not allowed\n") }
}

// ---- theme / ground resolution for the status band ----

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BandLook {
    pub studio: bool,
    pub non_classic: bool,
    pub ground: Option<u32>,
}

fn ground_step(name: &str) -> Option<usize> {
    Some(match name {
        "0" => 0,
        "50" => 1,
        "100" => 2,
        "200" => 3,
        "300" => 4,
        "400" => 5,
        "500" => 6,
        "600" => 7,
        "700" => 8,
        "800" => 9,
        "850" => 10,
        "900" => 11,
        "950" => 12,
        _ => return None,
    })
}

fn field_ground_step(theme: &str) -> Option<usize> {
    match theme {
        "studio" => Some(0),
        "plan" => Some(5),
        "navy" => Some(4),
        "internet" | "print" => Some(6),
        _ => None,
    }
}

const fn rgb_luma(c: u32) -> u32 {
    let r = (c >> 16) & 255;
    let g = (c >> 8) & 255;
    let b = c & 255;
    (r * 2126 + g * 7152 + b * 722) / 10_000
}

macro_rules! theme_entry {
    ($m:ident) => {{
        use self::tokens::theme::$m as t;
        (
            t::light::CHASSIS,
            t::light::KEY_WELL,
            t::dark::CHASSIS,
            t::dark::KEY_WELL,
            [
                t::color::STONE_0,
                t::color::STONE_50,
                t::color::STONE_100,
                t::color::STONE_200,
                t::color::STONE_300,
                t::color::STONE_400,
                t::color::STONE_500,
                t::color::STONE_600,
                t::color::STONE_700,
                t::color::STONE_800,
                t::color::STONE_850,
                t::color::STONE_900,
                t::color::STONE_950,
            ],
        )
    }};
}

fn theme_palette(name: &str) -> Option<(u32, u32, u32, u32, [u32; 13])> {
    Some(match name {
        "ivory" => theme_entry!(ivory),
        "signal" => theme_entry!(signal),
        "grey" => theme_entry!(grey),
        "paper" => theme_entry!(paper),
        "sand" => theme_entry!(sand),
        "sage" => theme_entry!(sage),
        "slate" => theme_entry!(slate),
        "concrete" => theme_entry!(concrete),
        "fog" => theme_entry!(fog),
        "ash" => theme_entry!(ash),
        "bone" => theme_entry!(bone),
        "neutral" => theme_entry!(neutral),
        "aluminium" => theme_entry!(aluminium),
        "anthracite" => theme_entry!(anthracite),
        "plan" => theme_entry!(plan),
        "navy" => theme_entry!(navy),
        "internet" => theme_entry!(internet),
        "print" => theme_entry!(print),
        "mint" => theme_entry!(mint),
        "fern" => theme_entry!(fern),
        "celadon" => theme_entry!(celadon),
        "studio" => theme_entry!(studio),
        _ => return None,
    })
}

fn theme_ground(theme: &str, dark_appearance: bool, lifted: bool, ground: Option<&str>) -> Option<u32> {
    let (light_chassis, light_key_well, dark_chassis, dark_key_well, stone) = theme_palette(theme)?;
    let g_choice = ground.and_then(ground_step);
    let step = g_choice.or_else(|| (!dark_appearance).then(|| field_ground_step(theme)).flatten());
    let g_dark = step.map_or(dark_appearance, |s| rgb_luma(stone[s]) < 120);
    let mut chassis = if g_dark { dark_chassis } else { light_chassis };
    if lifted && dark_appearance {
        chassis = if g_dark { dark_key_well } else { light_key_well };
    }
    if let Some(s) = step {
        if !(lifted && dark_appearance) {
            chassis = stone[s];
        }
    }
    Some(0xff00_0000 | chassis)
}

/// Resolve Studio form, non-classic flag, and expected theme ground (`0xffRRGGBB`) from stored
/// `fp.*` preferences (`form`, `theme`, `appearance`, `ground`, `box`, `depth`), matching
/// `apps/lib/violet/src/faceplate/look.rs` (`Look::of` / `FIELD`).
#[allow(clippy::too_many_arguments)]
pub fn resolve_band_look(
    form: Option<&str>,
    theme: Option<&str>,
    appearance: Option<&str>,
    ground: Option<&str>,
    boxes: Option<&str>,
    depth: Option<&str>,
    default_studio: bool,
) -> BandLook {
    fn clean(s: Option<&str>) -> Option<&str> {
        s.map(str::trim).filter(|v| !v.is_empty())
    }
    let (form, theme, appearance, ground, boxes, depth) =
        (clean(form), clean(theme), clean(appearance), clean(ground), clean(boxes), clean(depth));
    let studio = form.map_or(default_studio, |v| v == "studio");
    let dark_appearance = appearance == Some("dark");
    let lifted = depth == Some("lifted");
    let classic = !studio
        && !dark_appearance
        && !lifted
        && matches!(theme, None | Some("ivory"))
        && matches!(ground, None | Some("100"))
        && matches!(boxes, None | Some("0"));
    if theme.is_none() && appearance.is_none() && ground.is_none() && depth.is_none() {
        return BandLook { studio, non_classic: !classic, ground: None };
    }
    let resolved_ground = theme_ground(theme.unwrap_or("ivory"), dark_appearance, lifted, ground);
    BandLook { studio, non_classic: !classic, ground: resolved_ground }
}

/// Choose the optional theme ground sent to Display in `SCREEN_SYNC`. Untouched classic builds
/// omit `SYNC_HAS_GROUND` over non-Home apps so tests expecting `ui::BAND_BG` keep passing,
/// while Home itself and any Studio, dark, or non-classic theme send the active ground.
pub const fn select_sync_ground(home_front: bool, non_classic: bool, active_ground: Option<u32>) -> Option<u32> {
    if home_front || non_classic {
        active_ground
    } else {
        None
    }
}
