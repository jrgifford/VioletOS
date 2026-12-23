//! What Settings knows about the phone, read from the system, and the words it says about
//! it. The pages themselves are drawn by faceplate.rs (Faceplate's pages, os/apps/settings.js
//! and os/apps/handset.js); Wi-Fi, Bluetooth and Updates keep their own modules.
use violet::CITIES;

/// The pages Settings draws outside the Faceplate menu: they hold devices of their own.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Section {
    Menu,
    Wifi,
    Bluetooth,
    Updates,
    Fingerprint,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Installed {
    pub name: String,
    pub title: String,
    pub bytes: u64,
}

pub fn parse_installed(text: &str) -> Vec<Installed> {
    text.lines()
        .filter_map(|l| {
            let mut f = l.split('\t');
            let (name, bytes, title) = (f.next()?, f.next()?, f.next().unwrap_or(""));
            if name.starts_with('.') || f.next() == Some("package") {
                return None;
            }
            Some(Installed {
                name: name.into(),
                bytes: bytes.parse().ok()?,
                title: if title.is_empty() { name.into() } else { title.into() },
            })
        })
        .collect()
}

/// What an application may use of the phone, as Settings › Applications › an application
/// lists it (handset.js `MAY`, round 26): the runtime's word for the capability
/// (system/sentinel/common.rs `CAPS`, each one the user is asked for: `CONSENT`), the row's
/// label, its icon and the word of what that is.
pub const MAY: [(&str, &str, &str, &str); 6] = [
    ("net", "The network", "wifi", "Reach other machines"),
    ("location", "Where you are", "locate", "Read the phone\u{2019}s position"),
    ("mic", "The microphone", "mic", "Hear"),
    ("camera", "The camera", "camera", "See"),
    ("bluetooth", "Bluetooth", "bluetooth", "Reach devices near you"),
    ("install-apps", "Install applications", "download", "Put other applications on the phone"),
];

/// The application whose page is open, and what it may use: one answer for each of `MAY`,
/// None while the system has not told (see `read_uses`).
#[derive(Clone, PartialEq, Debug)]
pub struct Uses {
    pub name: String,
    pub may: Option<[bool; MAY.len()]>,
}

/// The runtime's answers about one application's capabilities, "net=allow location=deny …"
/// (the verb is asked for in the port's needs: the runtime keeps these answers sealed and has
/// no verb that tells another application's). allow is on; deny and an unanswered ask are
/// off, as the design's switch has two places. None when the answer is not that.
pub fn parse_uses(text: &str) -> Option<[bool; MAY.len()]> {
    let f = violet::fields(text);
    if f.is_empty() || text.trim_start().starts_with("error") {
        return None;
    }
    let mut out = [false; MAY.len()];
    for (i, (cap, ..)) in MAY.iter().enumerate() {
        out[i] = f.get(*cap).is_some_and(|v| v == "allow");
    }
    Some(out)
}

/// The command that reads an application's answers, and the one that changes one of them.
pub fn uses_command(name: &str) -> String {
    format!("consents {name}")
}
/// Off takes the answer back; on lets the application ask again the next time it needs it
/// (only the system's prompt allows: runtime/open/manifest.rs `consent_set`).
pub fn may_command(name: &str, cap: &str, allow: bool) -> String {
    format!("consent-set {name} {cap} {}", if allow { "ask" } else { "deny" })
}

/// The things the system asks the person for (system/compositor/trusted.rs `cap_words`),
/// as Settings › Privacy names its groups (faceplate settings.js `privacy`, 9 Dec): the
/// runtime's word for each, the group's name.
pub const PRIVACY: [(&str, &str); 9] = [
    ("location", "Where you are"),
    ("mic", "Microphone"),
    ("camera", "Camera"),
    ("net", "The internet"),
    ("bluetooth", "Bluetooth"),
    ("install-apps", "Install apps"),
    ("jit", "Run code it writes"),
    ("llm", "The paired agent"),
    ("usb-serial", "USB serial port"),
];

/// One application's answer for one of `PRIVACY`: allowed, or taken back (refused).
#[derive(Clone, PartialEq, Debug)]
pub struct Consent {
    pub name: String,
    pub title: String,
    pub cap: &'static str,
    pub allow: bool,
}

/// The name a built-in application goes by (its folder's name is not always its name).
pub fn app_title(name: &str, installed: &[Installed]) -> String {
    if let Some(a) = installed.iter().find(|a| a.name == name) {
        return a.title.clone();
    }
    match name {
        "faceplate-notes" | "notes" => "Notes".into(),
        "myviolet" => "My Violet".into(),
        _ => {
            let mut c = name.chars();
            c.next().map_or(String::new(), |f| f.to_uppercase().chain(c).collect())
        }
    }
}

/// The runtime's answer to "consents" (manifest.rs `consents`): a line for each application,
/// "NAME CAP=allow|deny|ask …", or "none". Only what was answered is kept (an ask still
/// waiting is no answer), in the order the system lists them (the applications installed first).
/// None when the system has no such verb.
pub fn parse_consents(text: &str, installed: &[Installed]) -> Option<Vec<Consent>> {
    let text = text.trim();
    if text.is_empty() || text.starts_with("error") || text == "ok" {
        return None;
    }
    let mut out = Vec::new();
    for line in text.lines() {
        let mut words = line.split_whitespace();
        let Some(name) = words.next().filter(|n| *n != "none") else { continue };
        for w in words {
            let Some((cap, answer)) = w.split_once('=') else { continue };
            let Some(&(cap, _)) = PRIVACY.iter().find(|(c, _)| *c == cap) else { continue };
            if answer == "allow" || answer == "deny" {
                out.push(Consent { name: name.into(), title: app_title(name, installed), cap, allow: answer == "allow" });
            }
        }
    }
    Some(out)
}

/// What the shield does (handset.js `shieldmode`, round 26): its words in the segmented
/// control, the runtime's words (runtime/open/shield.rs `Mode::parse`), and the line under it.
pub const SHIELD_MODES: [(&str, &str, &str); 3] = [
    ("Monitor", "monitor", "Monitor: your Mac is told what applications do. Nothing is stopped."),
    ("Enforce", "enforce", "Enforce: an application that breaks a rule is frozen until you release it."),
    ("Strict", "strict", "Strict: an application your Mac has not checked does not start."),
];

/// The mode in "shield-mode"'s answer ("mode=enforce quarantined=- …"): its place in
/// `SHIELD_MODES`.
pub fn parse_shield_mode(text: &str) -> Option<usize> {
    let f = violet::fields(text);
    let mode = f.get("mode")?;
    SHIELD_MODES.iter().position(|(_, word, _)| word == mode)
}

#[derive(Clone, Default, PartialEq)]
pub struct Status {
    /// What the shield does, a place in `SHIELD_MODES`; None while the runtime has not said.
    pub shield_mode: Option<usize>,
    /// The application whose page is open (Settings › Applications › one), and what it may use.
    pub uses: Option<Uses>,
    pub wifi: String,
    pub vpn: String,
    pub usb_phase: Option<u32>,
    pub bt_on: bool,
    pub bt_open: bool,
    pub bt_bonds: usize,
    pub shield_known: bool,
    /// Violet Shield's link to the Mac is on ("shield" on=1): off until the user turns it on.
    pub shield_on: bool,
    pub shield_linked: bool,
    pub shield_rules: u32,
    pub frozen: Vec<String>,
    pub relay: String,
    pub relay_failure: u32,
    /// Phone internet is chosen on (kept in /data/relay), and the code Violet Relay is given.
    pub relay_on: bool,
    pub code: String,
    pub battery: i32,
    /// Charger state from `power` ("charging", "full", "too-hot", ...; empty or "none" without one).
    pub charge: String,
    pub volume: i32,
    pub brightness: u8,
    pub city: usize,
    pub clock_set: bool,
    pub minute: i64,
    pub installed: Vec<Installed>,
    pub passcode: bool,
    pub fp_ready: bool,
    pub fp_enrolled: u32,
    pub fp_unlock: bool,
    /// An update is staged: the next start runs it (Settings › Updates).
    pub update_ready: bool,
    /// The agent is paired with a Mac (it says so in "agent.ui": "1|…").
    pub agent_paired: bool,
    pub screen_access: bool,
    /// This phone has a cable to keep (the emulator has none), and USB access is on.
    pub usb_here: bool,
    pub usb_on: bool,
    /// Turned off, and the phone could not keep that: said on its page until it is kept.
    pub usb_unsaved: bool,
    pub screen_pair_ready: bool,
    pub screen_save_failed: bool,
    /// The relay the agent reaches its Mac through, as a host name (Settings › Agent › Relay).
    pub relay_at: String,
    pub cell_available: bool,
    pub cell_enabled: bool,
    pub meter_allowed: Option<bool>,
    pub cell_probe: bool,
    pub cell_default: bool,
    pub cell_state: String,
    pub cell_sim: String,
    pub cell_reg: String,
    pub cell_bars: u8,
    pub cell_rsrp: i16,
    pub cell_carrier: String,
    pub cell_plmn: String,
    pub cell_apn: String,
    pub cell_ip_mode: String,
    pub cell_clat: bool,
    pub cell_ipv4: String,
    pub cell_iccid: String,
    /// Wi-Fi is joined to a network.
    pub wifi_up: bool,
    /// The connection test (Settings › Mobile data › Test the connection) as it stands.
    pub net: super::nettest::Outcome,
    /// Every application's answers to the system's questions (Settings › Privacy), read while
    /// that page is open; None while the system has not said.
    pub consents: Option<Vec<Consent>>,
}

pub fn fp_summary(s: &Status) -> String {
    if !s.fp_ready {
        return String::from("Unavailable");
    }
    if !s.passcode {
        return if s.fp_enrolled > 0 { format!("{} enrolled", s.fp_enrolled) } else { String::from("Set passcode") };
    }
    if s.fp_enrolled == 0 {
        String::from("Off")
    } else if s.fp_unlock {
        format!("{} enrolled", s.fp_enrolled)
    } else {
        format!("{} \u{b7} Off", s.fp_enrolled)
    }
}

/// The days and months as Faceplate's Date and time page writes them (en-GB, lowercase by
/// the caption: "thu 3 december").
const DAYS: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];
const MONTHS: [&str; 12] = ["january", "february", "march", "april", "may", "june", "july", "august", "september", "october", "november", "december"];

/// The clock on the page Date and time: the time (None until the network has set it) and
/// the line under it, "{day} · {city}".
pub fn clock(s: &Status) -> Option<(String, String)> {
    if !s.clock_set {
        return None;
    }
    let city = CITIES[s.city.min(CITIES.len() - 1)];
    let l = violet::time::local(violet::time::zone(s.city), s.minute * 60)?;
    Some((l.time(), format!("{} {} {} · {}", DAYS[l.weekday], l.day, MONTHS[l.month as usize - 1], city.to_lowercase())))
}

/// The charger's state in the words of Faceplate's Power page ("battery · charging").
pub fn charge_label(charge: &str) -> Option<&'static str> {
    match charge {
        "charging" => Some("charging"),
        "full" => Some("charged"),
        "too-hot" => Some("paused · too warm"),
        "too-cold" => Some("paused · too cold"),
        "no-temperature" => Some("paused · no sensor"),
        "fault" => Some("charger fault"),
        "not-charging" => Some("not charging"),
        _ => None,
    }
}

/// "82% · charging", as About and the Battery row say it.
pub fn battery_line(s: &Status) -> String {
    match (s.battery >= 0, charge_label(&s.charge)) {
        (true, Some(lbl)) => format!("{}% · {lbl}", s.battery),
        (true, None) => format!("{}%", s.battery),
        (false, Some(lbl)) => lbl.into(),
        (false, None) => String::new(),
    }
}

/// Phone internet can be used on this phone at all.
pub fn relay_usable(s: &Status) -> bool {
    s.relay != "unavailable"
}

/// The value of the row Phone Link on the first page (handset.js `linkValue`).
pub fn link_value(s: &Status) -> String {
    // (handset.js: "froze" says "Shield waiting", as waiting does)
    let shield = if !s.shield_known || !s.shield_on {
        ""
    } else if s.shield_linked && s.frozen.is_empty() {
        "Shield linked"
    } else {
        "Shield waiting"
    };
    let net = match s.relay.as_str() {
        "online" | "joined" | "waiting" => "Internet on",
        "starting" => "Starting",
        _ => "",
    };
    let parts: Vec<&str> = [shield, net].into_iter().filter(|p| !p.is_empty()).collect();
    if parts.is_empty() { "Not linked".into() } else { parts.join(" · ") }
}

fn decode_hex_utf8(hex: &str) -> String {
    let bytes = hex.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.chunks_exact(2) {
        let Ok(s) = core::str::from_utf8(pair) else { return String::new() };
        let Ok(b) = u8::from_str_radix(s, 16) else { return String::new() };
        out.push(b);
    }
    String::from_utf8(out).unwrap_or_default()
}

pub fn cellular_status_parse(s: &mut Status, text: &str) {
    let f = violet::fields(text);
    s.cell_available = f.get("available").is_some_and(|v| v == "1");
    s.cell_enabled = f.get("enabled").is_some_and(|v| v == "1");
    s.cell_probe = f.get("probe").is_some_and(|v| v == "1");
    s.cell_default = f.get("default").is_some_and(|v| v == "1");
    s.cell_state = f.get("state").cloned().unwrap_or_default();
    s.cell_sim = f.get("sim").cloned().unwrap_or_default();
    s.cell_reg = f.get("reg").cloned().unwrap_or_default();
    s.cell_bars = f.get("bars").and_then(|v| v.parse().ok()).unwrap_or(0);
    s.cell_rsrp = f.get("rsrp").and_then(|v| v.parse().ok()).unwrap_or(0);
    s.cell_plmn = f.get("plmn").filter(|v| *v != "-").cloned().unwrap_or_default();
    s.cell_carrier = f.get("carrier").map(|h| decode_hex_utf8(h)).unwrap_or_default();
    s.cell_apn = f.get("apn").cloned().unwrap_or_default();
    s.cell_ip_mode = f.get("ip").cloned().unwrap_or_else(|| String::from("auto"));
    s.cell_clat = f.get("clat").is_some_and(|v| v == "1");
    s.cell_ipv4 = f.get("v4").filter(|v| *v != "0.0.0.0").cloned().unwrap_or_default();
    s.cell_iccid = f.get("iccid").cloned().unwrap_or_default();
}

pub fn cellular_summary(s: &Status) -> String {
    if !s.cell_available {
        return String::from("Unavailable");
    }
    if !s.cell_enabled {
        return String::from(if s.cell_probe { "Probing" } else { "Off" });
    }
    match s.cell_sim.as_str() {
        "absent" => return String::from("No SIM"),
        "pin" => return String::from("PIN required"),
        "puk" | "error" => return String::from("SIM error"),
        _ => {}
    }
    if s.cell_state == "online" || s.cell_default {
        if !s.cell_carrier.is_empty() {
            return format!("{} \u{00b7} LTE", s.cell_carrier);
        }
        return String::from("LTE");
    }
    match s.cell_state.as_str() {
        "connecting" => String::from("Connecting\u{2026}"),
        "attaching" => String::from("Searching\u{2026}"),
        _ if s.cell_reg == "searching" => String::from("Searching\u{2026}"),
        _ => String::from("Not connected"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_an_application_may_use_is_read_from_the_answer() {
        assert_eq!(parse_uses("net=allow location=deny mic=ask install-apps=allow\n"), Some([true, false, false, false, false, true]));
        assert_eq!(parse_uses("error unknown command\n"), None);
        assert_eq!(parse_uses(""), None);
        assert_eq!(may_command("weather", "mic", true), "consent-set weather mic ask");
        assert_eq!(may_command("weather", "mic", false), "consent-set weather mic deny");
    }

    /// Settings › Privacy reads every application's answers: allowed and taken back are kept,
    /// an ask still waiting is not; built-in applications are called by their names.
    #[test]
    fn who_was_allowed_what_is_read_from_the_answer() {
        let installed = parse_installed("rounds\t2048\tRounds\n");
        let all = parse_consents("compass location=allow\nrounds net=allow jit=deny llm=ask\nfaceplate-notes llm=allow\n", &installed).unwrap();
        let seen: Vec<(&str, &str, bool)> = all.iter().map(|c| (c.title.as_str(), c.cap, c.allow)).collect();
        assert_eq!(seen, [("Compass", "location", true), ("Rounds", "net", true), ("Rounds", "jit", false), ("Notes", "llm", true)]);
        assert_eq!(parse_consents("none\n", &installed), Some(vec![]));
        assert_eq!(parse_consents("error unknown command\n", &installed), None);
        assert_eq!(parse_consents("ok", &installed), None, "a system that does not know the verb");
    }

    #[test]
    fn what_the_shield_does_is_read_from_its_answer() {
        assert_eq!(parse_shield_mode("mode=strict quarantined=- denied=0 reported=0 scored=0 warned=0 model=00000000\n"), Some(2));
        assert_eq!(parse_shield_mode("mode=enforce quarantined=maps"), Some(1));
        assert_eq!(parse_shield_mode("ok"), None);
    }

    #[test]
    fn cellular_status_line_parses_into_summary_and_fields() {
        let mut st = Status::default();
        cellular_status_parse(
            &mut st,
            "available=1 enabled=1 probe=0 default=1 state=online sim=ready reg=home ps=1 rat=lte bars=4 rsrp=-89 rssi=-65 plmn=310-260 carrier=542d4d6f62696c65 apn=fast.t-mobile.com ip=v6 wds=2 clat=1 mtu=1420 v4=192.0.0.4 wds_err=0 iccid=8901260\n",
        );
        assert!(st.cell_available && st.cell_enabled && st.cell_clat && st.cell_default);
        assert_eq!(st.cell_carrier, "T-Mobile");
        assert_eq!(st.cell_bars, 4);
        assert_eq!(st.cell_apn, "fast.t-mobile.com");
        assert_eq!(cellular_summary(&st), "T-Mobile \u{00b7} LTE");
    }
}
