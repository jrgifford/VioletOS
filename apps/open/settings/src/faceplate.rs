//! Settings as Faceplate draws it (os/apps/settings.js): the pages are data, drawn by one
//! function. The first page lists what VioletOS can set, in the reference's order: Look,
//! Colours, Display, Home screen and Sound and touch hold every choice of the reference's
//! review panel (HANDOFF section 0, "Appearance on the handset") where the reference's own
//! pages put them, each taking effect at once and kept in the shared settings
//! (violet::faceplate::look). The choices only the review panel has (the tone of the agent's
//! screen, the Recorder's keys, how Home makes room for search) stand at the end of the page
//! of their kind. Withdrawn choices (the accent key, round 29; the island, round 31) have no
//! row.
//!
//! The pages the phone had and Faceplate did not (design fcf999b, os/apps/handset.js) are
//! pages of the same menu: Phone Link, Passcode, Date and time, Power, About and
//! Applications. Their words are the design's: rows in lists, a switch for what is on or
//! off at once, a lamp and a word for a state, a dialog before what cannot be undone, and
//! nothing set in capitals.
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::time::Instant;

use super::pages::{self, Section, Status};
use super::studio;
/// (9 Dec) The page of what is not built yet is the Store's (store/src/studio.rs `ask_layout`,
/// `ring_key`), taken in here as it is, as Health takes it.
#[allow(dead_code)]
#[path = "../../store/src/studio.rs"]
mod ask;
use violet::{
    faceplate::{
        self as fp,
        look::{self, Settings},
        parts::{self, Row, Tone, Trail, FULL, H},
        spring::{rubberband, Glide, Motion},
        themes::{RAMP, THEMES},
        tokens::{device::HANDSET, layout, size, space, spring},
        Typography,
    },
    keyboard::{Key, Keyboard},
    Canvas, Fonts, CITIES,
};

#[derive(Clone, PartialEq, Debug)]
pub enum Action {
    System(Section),
    OpenAgent,
    VpnOpen,
    VpnStop,
    UnpairAgent,
    Sound,
    Brightness(u8),
    /// Violet Shield's link to the Mac, on or off.
    Shield(bool),
    ScreenAccess(bool),
    /// USB access: on asks (the system's own question), off is at once.
    Usb(bool),
    /// Phone internet, on or off.
    Relay(bool),
    /// Cellular data, on or off.
    Cellular(bool),
    Meter(bool),
    CellularApnPreset(usize),
    CellularIpFamily(usize),
    NewCode,
    City(usize),
    /// Delete these applications (by name): the dialog has been answered.
    Uninstall(Vec<String>),
    RestoreHome(String),
    /// "passcode set" or "passcode off": the system's own keypad takes the screen.
    Passcode(&'static str),
    PowerOff,
    /// The page of one application was opened: what it may use is read.
    App,
    /// Application `name` may use capability `cap` (a word of `pages::MAY`), or not.
    May(String, &'static str, bool),
    /// What the shield does: a place in `pages::SHIELD_MODES`.
    ShieldMode(usize),
    /// The shield lets an application it froze run again.
    Release(String),
    /// Lock now: the system's lock screen.
    Lock,
    /// (9 Dec) The connection test runs: its page opened, or "Test again".
    NetTest,
    /// (9 Dec) Settings › Privacy: application `name`'s answer for `cap` (a word of
    /// `pages::PRIVACY`) taken back (false), or the application lets ask again (true).
    Consent(String, &'static str, bool),
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Page {
    Root,
    Cellular,
    Look,
    Colours,
    /// "Home screen".
    Home,
    Agent,
    Display,
    Sound,
    Battery,
    Link,
    Passcode,
    Time,
    Power,
    About,
    Apps,
    /// One application (Settings › Applications › one): which is `Menu::app`.
    App,
    /// (8 Dec, Studio) Settings › Design › Type: the faces of the design system.
    Type,
    /// (8 Dec, Studio) Settings › Design › Spacing: the gaps of the design system.
    Spacing,
    /// (8 Dec, Studio) Hotspot: the phone cannot share its connection yet.
    Hotspot,
    /// (9 Dec, Studio) Bluetooth, which the phone does not have yet: the page of what is not built
    /// (the system's own form keeps its own Bluetooth, `Section::Bluetooth`).
    Bluetooth,
    /// (9 Dec) Mobile data › Access point: the APN and the IP version.
    Apn,
    /// (9 Dec) Mobile data › Test the connection.
    NetTest,
    /// (9 Dec) Privacy: the things the system asks for, and who was allowed each.
    Privacy,
    /// Whether a computer on the cable may use the phone.
    Usb,
}

/// The pages a search looks through, in the reference's order (settings.js `PAGES`, then the
/// pages handset.js adds: its own pages keep the place of the ones they replace).
const PAGES: [Page; 22] = [
    Page::Type,
    Page::Spacing,
    Page::Bluetooth,
    Page::Hotspot,
    Page::Cellular,
    Page::Apn,
    Page::NetTest,
    Page::Agent,
    Page::Apps,
    Page::Display,
    Page::Look,
    Page::Colours,
    Page::Home,
    Page::Sound,
    Page::Battery,
    Page::Privacy,
    Page::Passcode,
    Page::Usb,
    Page::Time,
    Page::About,
    Page::Link,
    Page::Power,
];

/// What a touch on a row or a field does.
#[derive(Clone, PartialEq, Debug)]
enum Act {
    None,
    Open(Page),
    System(Section),
    Set(&'static str, String),
    /// A switch on a setting of the look: thrown, the setting takes the other value (`on` when
    /// it stands at `off`, and back). Dark appearance, Touch signals, Reduce motion.
    Switch { key: &'static str, on: &'static str, off: &'static str },
    UsePreset(usize),
    SavePreset,
    DropPreset(String),
    OpenAgent,
    VpnOpen,
    VpnStop,
    AskUnpairAgent,
    TryAgent,
    /// Hand the search that found nothing to the agent: "Add a setting: …".
    Ask,
    /// A switch: Violet Shield, Phone internet.
    Shield(bool),
    ScreenAccess(bool),
    Usb(bool),
    Relay(bool),
    Cellular(bool),
    Meter(bool),
    NewCode,
    City(usize),
    Passcode(&'static str),
    /// Ask first (a dialog): delete one application, all of them, power off.
    AskDelete(usize),
    RestoreHome(usize),
    AskDeleteAll,
    AskPowerOff,
    /// "Build one": the agent is asked for an application.
    Build,
    /// (9 Dec, Studio) Build with Violet on the page of a part of Settings not built yet.
    BuildPart(&'static str),
    /// The page of application `i` of the list.
    OpenApp(usize),
    /// A switch of "It may use": the capability (a place in `pages::MAY`), on or off.
    May(usize, bool),
    /// One of a segmented control that is not a setting of Appearance: its id and the place.
    Choose(&'static str, usize),
    /// Release an application the shield froze.
    Release(String),
    Lock,
    /// (Studio) Spacing › As the design has it: the three spacings back to 4, 4 and 12.
    Respace,
    /// (Studio) Flight mode's switch: the phone has no flight mode yet, and says so.
    Flight,
    /// (9 Dec) Roaming's switch: the phone cannot keep the data at home yet, and says so.
    Roaming,
    /// (9 Dec) The connection test again.
    Retest,
    /// (9 Dec) A switch of Privacy: the application, the power, on (it may ask again) or off.
    Grant(String, &'static str, bool),
}

/// A state at the right of its row (fp-lamp): on green, link blue, fault red, busy blinking.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Lamp {
    None,
    Off,
    On,
    Link,
    Busy,
    Fault,
}

/// How large a readout is (fp-readout size="xl" on Power, "lg" on Date and time).
#[derive(Clone, Copy, PartialEq, Debug)]
enum Big {
    Xl,
    Lg,
}

enum Part {
    Rows { label: Option<&'static str>, rows: Vec<(Row, Act)>, lamps: Vec<Lamp> },
    /// One of two to five, in a trough.
    Seg { key: &'static str, label: &'static str, options: &'static [&'static str], caption: Option<&'static str> },
    /// The same, for a choice the system keeps (what the shield does): its id, and the line
    /// under it that says what the chosen one does.
    Choice { id: &'static str, label: &'static str, options: Vec<&'static str>, chosen: usize, caption: &'static str },
    /// A grey ramp to choose from: the theme's own first, then its thirteen steps.
    Ramp { key: &'static str, label: &'static str },
    Presets { label: &'static str },
    Themes { label: &'static str },
    Slider { key: &'static str, glyph: &'static str },
    Note(&'static str),
    /// A search that found nothing: the bar that hands it to the agent (os.offer).
    Offer,
    /// The pairing code of Phone internet: three groups of four on a key (.hs-code4).
    Code { label: &'static str, code: String },
    /// A large figure with its unit and the line under it, a bar or a tag under that
    /// (fp-readout, fp-progress, fp-tag).
    Readout { big: Big, value: String, muted: bool, unit: &'static str, caption: String, bar: Option<f32>, tag: Option<(Lamp, &'static str)> },
    /// What a page shows when it has nothing to list (fp-empty).
    Empty(&'static str),
    /// The key a page is for, at the end of its body.
    Key { word: &'static str, glyph: &'static str, tone: Tone, act: Act },
    /// (Studio) A spacing of the design system as a bar in points, 0 to `max`, its name over it
    /// (settings.js `spacing`); it takes the nearest value the system keeps.
    Spacing { key: &'static str, label: &'static str, max: f32 },
    /// (9 Dec, settings.js `.st-cellfig`) The figure of a page: thin and centred with its unit
    /// in the faint ink, what it counts under it (Mobile data, the connection test).
    Figure { value: String, unit: String, say: String },
    /// (9 Dec) A group with nothing in it: its name, and one soft line under it.
    Quiet { label: &'static str, line: &'static str },
}

/// A list without lamps.
fn rows(label: Option<&'static str>, rows: Vec<(Row, Act)>) -> Part {
    Part::Rows { label, rows, lamps: Vec::new() }
}

/// A list whose rows carry lamps.
fn lit(label: Option<&'static str>, rows: Vec<(Row, Act, Lamp)>) -> Part {
    let (rows, lamps) = rows.into_iter().map(|(r, a, l)| ((r, a), l)).unzip();
    Part::Rows { label, rows, lamps }
}

fn disabled(row: Row, off: bool) -> Row {
    Row { disabled: off, ..row }
}

fn options(key: &str) -> &'static [&'static str] {
    look::OPTIONS.iter().find(|(k, _)| *k == key).map(|(_, o)| *o).expect("a setting of Appearance")
}

fn seg(key: &'static str, label: &'static str, caption: Option<&'static str>) -> Part {
    Part::Seg { key, label, options: options(key), caption }
}

/// A row with a switch on a setting of the look: on while it stands at `on`.
fn switch(label: &'static str, caption: Option<&'static str>, key: &'static str, on: &'static str, off: &'static str) -> (Row, Act) {
    let row = Row::new(label).trail(Trail::Switch(if fp::look().settings.is(key, on) { 1.0 } else { 0.0 }));
    (if let Some(c) = caption { row.caption(c) } else { row }, Act::Switch { key, on, off })
}

/// The relay the agent reaches its Mac through, as a host name: the shared setting "relay"
/// when it names one, else the agent's built-in one (apps/open/agent/src/main.rs `RELAY`).
pub fn relay_host(setting: &str) -> String {
    let relay = match setting.trim() {
        "" | "error" | "default" => option_env!("VIOLET_AGENT_RELAY").unwrap_or("https://relay.chariots.sh"),
        s => s,
    };
    let host = relay.split("://").last().unwrap_or(relay);
    host.trim_end_matches('/').to_string()
}

/// One of several as a list of low rows, the chosen one checked (`pick` in the reference).
fn pick(key: &'static str, label: &'static str, names: impl Iterator<Item = String>, chosen: &str) -> Part {
    let rows = names
        .map(|name| {
            let on = name == chosen;
            (Row::new(name.clone()).small().trail(Trail::Check(on)), Act::Set(key, name))
        })
        .collect();
    Part::Rows { label: Some(label), rows, lamps: Vec::new() }
}

fn capital(name: &str) -> String {
    let mut chars = name.chars();
    chars.next().map_or(String::new(), |c| c.to_uppercase().chain(chars).collect())
}

fn preset_name(s: &Settings) -> String {
    s.presets().iter().find(|p| s.wears(p)).map_or("your own".into(), |p| p.name.clone())
}

fn look_name(s: &Settings) -> String {
    if s.look == "own" { "your own".into() } else { s.look.clone() }
}

fn title(page: Page) -> &'static str {
    match page {
        Page::Root => "Settings",
        Page::Cellular => "Mobile data",
        Page::Look => "Look",
        Page::Colours => "Colours",
        Page::Home => "Home screen",
        Page::Agent => "Agent",
        Page::Display => "Display",
        Page::Sound => "Sound and touch",
        Page::Battery => "Battery",
        Page::Link => "Phone Link",
        Page::Passcode => "Passcode",
        Page::Time => "Date and time",
        Page::Power => "Power",
        Page::About => "About",
        Page::Apps => "Applications",
        Page::App => "Application",
        Page::Type => "Type",
        Page::Spacing => "Spacing",
        Page::Hotspot => "Hotspot",
        Page::Bluetooth => "Bluetooth",
        Page::Apn => "Access point",
        Page::NetTest => "Connection test",
        Page::Privacy => "Privacy",
        Page::Usb => "USB access",
    }
}

/// The name of a page as its head says it: one application's page is called by its name.
fn heading(page: Page, st: &Status) -> String {
    if let Some((name, _)) = not_built(page) {
        return format!("{name} is not built yet.");
    }
    match (page, the_app(st)) {
        (Page::App, Some((_, a))) => a.title.clone(),
        _ => title(page).into(),
    }
}

/// (9 Dec, faceplate 8332971, the owner: "on the settings that don't work, like Bluetooth (we don't
/// have Bluetooth yet) and Hotspot, show the same screen we get when we open an app we don't have
/// yet, like Camera: it animates the icon and has Build with Violet at the bottom") In Studio
/// these pages are the page of an application not built yet (settings.js `notBuilt`, the Store's
/// `ask_page`): "<Name> is not built yet." as the page's name, its picture large in the middle,
/// drawing itself, what to say, and Build with Violet with the agent's ring at the foot. Bluetooth
/// has its own picture; Hotspot, which shares the phone's internet, the globe.
fn not_built(page: Page) -> Option<(&'static str, &'static str)> {
    if !studio::on() {
        return None;
    }
    match page {
        Page::Bluetooth => Some(("Bluetooth", "bluetooth")),
        Page::Hotspot => Some(("Hotspot", "browser")),
        _ => None,
    }
}

/// The application whose page is open, with its place in the list.
fn the_app(st: &Status) -> Option<(usize, &pages::Installed)> {
    let name = &st.uses.as_ref()?.name;
    st.installed.iter().enumerate().find(|(_, a)| &a.name == name)
}

/// The ways dots melt into lines as Home screen offers them (settings.js `home`): the phone's
/// look also knows "slats", which the reference's page does not offer.
const JOIN: &[&str] = &["dots", "chosen", "slots", "strokes", "lines"];

/// The keys of the switches of "It may use", for their glide (`seg_at`).
const MAY_KEYS: [&str; pages::MAY.len()] = ["may:net", "may:location", "may:mic", "may:camera", "may:bluetooth", "may:install-apps"];

/// The pages. Each is a function of the settings and the handset's state.
fn vpn_rows(st: &Status) -> Vec<(Row, Act)> {
    let value = match st.vpn.as_str() {
        "off" => "Off", "starting" => "Starting", "routing" => "Routing", "locked" => "Locked",
        _ => return Vec::new(),
    };
    let mut rows = vec![(Row::new("WireGuard").icon("shield").value(value).trail(Trail::Chevron), Act::VpnOpen)];
    if st.vpn != "off" {
        rows.push((Row::new("Disconnect VPN").caption("Restore the ordinary network route"), Act::VpnStop));
    }
    rows
}

fn page(page: Page, st: &Status) -> Vec<Part> {
    let s = &fp::look().settings;
    let nav = |label: &str, icon: &'static str, value: String, to: Act| (Row::new(label).icon(icon).value(value).trail(Trail::Chevron), to);
    let info = |label: &str, value: &str| (Row::new(label).value(value), Act::None);
    match page {
        Page::Root if super::studio::on() => {
            let mut out = vec![
                // (round 38 y, settings.js `root`) the design system first, on top of everything
                Part::Rows {
                    lamps: Vec::new(),
                    label: Some("Design"),
                    rows: vec![
                        (Row::new("Type").value(type_value()).trail(Trail::Chevron), Act::Open(Page::Type)),
                        (Row::new("Spacing").value(spacing_value(s)).trail(Trail::Chevron), Act::Open(Page::Spacing)),
                    ],
                },
                Part::Rows { lamps: Vec::new(), label: None, rows: Vec::new() },
            ];
            if let Some(Part::Rows { rows, .. }) = out.last_mut() {
                // (9 Dec, settings.js `root`) Mobile data first in the connections, then Wi-Fi
                if st.cell_available {
                    rows.push(nav("Mobile data", "signal", pages::cellular_summary(st), Act::Open(Page::Cellular)));
                }
                rows.extend([
                        nav("Wi-Fi", "wifi", st.wifi.clone(), Act::System(Section::Wifi)),
                        // (9 Dec) the phone has no Bluetooth yet: its page is what is not built
                        nav("Bluetooth", "bluetooth", "Off".into(), Act::Open(Page::Bluetooth)),
                        // VioletOS has no hotspot and no flight mode yet: Hotspot is off (its page
                        // says why), and Flight mode's switch stays off and says so when touched
                        nav("Hotspot", "link", "Off".into(), Act::Open(Page::Hotspot)),
                        (Row::new("Flight mode").icon("plane").trail(Trail::Switch(0.0)), Act::Flight),
                ]);
                rows.extend(vpn_rows(st));
            }
            out.extend(root_rest(st));
            out
        }
        Page::Root => {
            let mut network_rows = vec![
                nav("Wi-Fi", "wifi", st.wifi.clone(), Act::System(Section::Wifi)),
            ];
            if st.cell_available {
                network_rows.push(nav("Mobile data", "signal", pages::cellular_summary(st), Act::Open(Page::Cellular)));
            }
            network_rows.push(nav("Bluetooth", "bluetooth", if st.bt_on { "On" } else { "Off" }.into(), Act::System(Section::Bluetooth)));
            // VioletOS has no hotspot and no flight mode yet: the rows say so and do nothing
            network_rows.push((Row::new("Hotspot").icon("link").value("Unavailable"), Act::None));
            network_rows.push((Row::new("Flight mode").icon("plane").value("Unavailable"), Act::None));
            network_rows.extend(vpn_rows(st));
            [
            Part::Rows {
                lamps: Vec::new(),
                label: None,
                rows: network_rows,
            },
        ]
        .into_iter()
        .chain(root_rest(st))
        .collect()
        }
        // settings.js `look` (round 35, with handset.js): the looks, the parts of a look, the
        // icons, the switch and the agent at the top. Then the two choices of the review panel
        // that no page of the reference has: the tone of the agent's screen, Recorder's keys.
        Page::Look => {
            let mut names: Vec<String> = Settings::looks().map(String::from).collect();
            if s.look == "own" {
                names.push("your own".into());
            }
            vec![
                pick("look", "Looks", names.into_iter(), &look_name(s)),
                seg("corner", "Corners", None),
                seg("typeScale", "Type", Some("Small: every style one step down, the name of a screen a little less. Large: very large beside very small.")),
                seg("keys", "Large keys", Some("Centre: icon and word in the middle. Split: the word at the left, the icon at the right.")),
                seg("density", "Keys and rows inside applications", Some("Compact: the large keys at the foot of a screen are a third lower. Home stays as it is.")),
                rows(None, vec![(Row::new("Colours").value(preset_name(s)).trail(Trail::Chevron), Act::Open(Page::Colours))]),
                seg("tones", "First tile on Home", Some("Lead: the first tile is black.")),
                seg("fullIcon", "Picture on a full-width tile", None),
                seg("depth", "Dark appearance", Some("Lifted: the casing one step lighter, stone instead of night.")),
                seg("iconTheme", "Icons", None),
                seg("pixelGrid", "Pixel grid", Some("Fine: a grid twice as large, lines of one pixel. Coarse: the grid of the dots.")),
                pick("notesIcon", "The picture of Notes", options("notesIcon").iter().map(|o| o.to_string()), s.get("notesIcon")),
                pick("switchStyle", "Switch", options("switchStyle").iter().map(|o| o.to_string()), s.get("switchStyle")),
                seg("agentDrop", "The agent\u{2019}s liquid", Some("The black liquid the agent\u{2019}s screen is pulled out of. Side: beside the power key. Top: over the front camera, pulled down.")),
                // (the review panel's, HANDOFF section 0: no page of the reference has them)
                seg("agentShade", "The tone of its screen", None),
                seg("recKeys", "Recorder keys", None),
                // (9 Dec, the review panel's Status › Its picture) the build on Home
                seg("buildIcon", "The build on Home", Some("While the Mac builds an app, the first tile on Home moves. Ring: the agent\u{2019}s ring drawn by a pen. Plant: a plant that grows.")),
                // (9 Dec, the review panel's Status › The agent's key at the foot of Home)
                seg("agentKey", "The agent\u{2019}s key on Home", Some("A key at the foot of Home that opens the agent, its ring saying what the agent is doing. Capsule: in the middle. Thumb: a round key at the right. Bar: the width of Home, with the microphone.")),
            ]
        }
        // settings.js `colours`: the presets, the two ramps, what they are, keep and remove
        Page::Colours => {
            let own = s.presets().into_iter().find(|p| !p.fixed && s.wears(p));
            let mut keep = vec![(Row::new("Keep these colours as a preset").icon("plus"), Act::SavePreset)];
            if let Some(p) = own {
                keep.push((Row::new(format!("Remove “{}”", p.name)).icon("trash"), Act::DropPreset(p.name)));
            }
            vec![
                Part::Presets { label: "Presets" },
                Part::Ramp { key: "ground", label: "Ground" },
                Part::Ramp { key: "box", label: "Boxes" },
                Part::Note("The ground is what every screen stands on. The boxes are what is set into it: tiles, keys, rows, fields, the keyboard. Each is a step of the theme’s grey, from the lightest to the darkest; the first field is the theme’s own. Print and pictures take the tone that reads on it."),
                rows(None, keep),
            ]
        }
        // settings.js `home` ("Home screen"). "Where dots sit" (grid or free) is left out: free
        // placement is not built on the handset. Then the review panel's own choice of how
        // Home makes room for search.
        Page::Home => vec![
            seg("home", "Layout", Some("Bento: tiles of the size you give each one (hold a tile on Home). Index: every application a row.")),
            seg("searchBar", "Search field", Some("Pull: Home is tiles alone; pull it down and the field comes. Always: the field stands above the tiles.")),
            seg("topEdge", "The top edge", Some("What passes under the status bar is out of focus. Glass: nothing but that. Frost: the ground\u{2019}s tone thinly over it as well.")),
            seg("dots", "Shape of a dot", Some("Every dot of every icon. A dot always keeps a gap to its neighbours.")),
            Part::Seg { key: "join", label: "Dots melt into lines", options: JOIN, caption: Some("Dots side by side may become one line, as thick and as round as a dot. Chosen: each icon as suits it. Slots: along rows. Strokes: only long runs. Lines: every run.") },
            seg("icons", "Small icons", Some("In dots like the application icons, or drawn as lines.")),
            seg("motion", "Icon motion", Some("Always: an icon plays, comes to rest, and plays again after three seconds.")),
            seg("searchMove", "How Home makes room for search", None),
        ],
        // settings.js `agent` with handset.js's "Your Mac". The phone's agent always answers
        // the power key. Screen access is a separate permission for its paired Mac.
        Page::Agent => {
            let mac = if st.agent_paired {
                vec![
                    (Row::new("Your Mac").caption("Paired"), Act::OpenAgent, Lamp::On),
                    (Row::new("Relay").value(st.relay_at.clone()), Act::None, Lamp::None),
                    (Row::new("Unpair Mac").icon("close"), Act::AskUnpairAgent, Lamp::None),
                ]
            } else {
                vec![
                    (Row::new("Pair with your Mac").icon("qr").trail(Trail::Chevron), Act::OpenAgent, Lamp::None),
                    (Row::new("Relay").value(st.relay_at.clone()), Act::None, Lamp::None),
                ]
            };
            vec![
                rows(None, vec![(Row::new("Agent").caption("Answers when the power key is held"), Act::None)]),
                lit(Some("Your Mac"), mac),
                rows(Some("Screen sharing"), vec![(
                    Row::new("Allow screen access")
                        .caption(if !st.screen_pair_ready { "Pair with your Mac first" } else if st.screen_access {
                            "On · Your paired Agent can take screenshots on request"
                        } else {
                            "Off · Confirm each screenshot on this phone"
                        })
                        .trail(Trail::Switch(if st.screen_access { 1.0 } else { 0.0 })),
                    if st.screen_pair_ready { Act::ScreenAccess(!st.screen_access) } else { Act::None },
                )]),
                rows(Some("Voice replies"), vec![
                    switch(
                        "Speak replies to Mac messages",
                        Some("Read aloud replies and build updates from typed Mac messages"),
                        "agentSpeakMac",
                        "on",
                        "off",
                    ),
                ]),
                Part::Rows {
                    lamps: Vec::new(),
                    label: Some("Summon"),
                    rows: vec![info("Power key", "hold"), info("Send it away", "swipe up from the foot"), info("Power off", "press twice"), (Row::new("Try it now"), Act::TryAgent)],
                },
                Part::Rows {
                    label: Some("Voice animation"),
                    rows: options("agentLook").iter().map(|&style| {
                        (Row::new(capital(style)).small().trail(Trail::Check(s.is("agentLook", style))), Act::Set("agentLook", style.into()))
                    }).collect(),
                    lamps: Vec::new(),
                },
                Part::Note("The left corner follows the agent’s voice. The right follows yours. Tap the right corner to mute or unmute, and the left to end. Privacy indicators stay visible."),
                seg("edgeRows", "Edge rows", Some("Used by Edge. Two rows of dots, or a ramp of three that thin out toward the screen.")),
            ]
        }
        // settings.js `display`: the brightness, dark appearance, the theme. "Adapt to the light"
        // is left out (VioletOS reads no light sensor), as are the typeface (the handset
        // carries one) and the status bar (Display draws the band, not an application).
        // (9 Dec, settings.js `display` in Studio: no theme to pick, Studio has no colour)
        Page::Display if studio::on() => vec![
            Part::Slider { key: "brightness", glyph: "sun" },
            rows(None, vec![switch("Dark appearance", None, "appearance", "dark", "light")]),
        ],
        // (9 Dec, settings.js `display`: "in Studio no theme to pick, Studio has no colour") the
        // owner's phone: the themes' list stood unseen under Dark appearance in Studio, and a touch
        // there put Ivory on every app
        Page::Display if studio::on() => vec![
            Part::Slider { key: "brightness", glyph: "sun" },
            rows(None, vec![switch("Dark appearance", None, "appearance", "dark", "light")]),
        ],
        Page::Display => vec![
            Part::Slider { key: "brightness", glyph: "sun" },
            rows(None, vec![switch("Dark appearance", None, "appearance", "dark", "light")]),
            Part::Themes { label: "Theme" },
        ],
        // settings.js `sound`: the volume, touch signals and reduced motion. "Key click" is left
        // out: the system's click is played by the one sound service and would stop a sound
        // that is playing.
        Page::Sound => vec![
            Part::Slider { key: "volume", glyph: "volume" },
            rows(
                None,
                vec![
                    switch("Touch signals", Some("The handset answers a press with a tap"), "haptics", "on", "off"),
                    switch("Reduce motion", Some("Parts change place without moving"), "reduce", "on", "off"),
                ],
            ),
        ],
        Page::Cellular => cellular_page(st),
        Page::Apn => apn_page(st),
        Page::NetTest => nettest_page(st),
        Page::Privacy => privacy_page(st),
        // (9 Dec, settings.js `battery` in Studio: the charge is the page's figure, centred)
        Page::Battery if studio::on() => {
            let state = pages::charge_label(&st.charge).unwrap_or("on battery");
            let figure = if st.battery >= 0 {
                Part::Figure { value: st.battery.to_string(), unit: "%".into(), say: format!("charge, {state}") }
            } else {
                Part::Figure { value: "\u{2013}".into(), unit: "%".into(), say: "the charge cannot be read".into() }
            };
            vec![figure]
        }
        Page::Battery => {
            let charge = if st.battery >= 0 { format!("{}%", st.battery) } else { "Unavailable".into() };
            let source = if st.charge.is_empty() || st.charge == "none" { "Battery".to_string() } else { st.charge.clone() };
            vec![rows(None, vec![info("Charge", &charge), info("Power source", &source)])]
        }
        Page::Link => link(st),
        Page::Passcode => {
            let state = Row::new(if st.passcode { "On" } else { "Off" }).caption(if st.passcode { "Required at start and when waking" } else { "Anyone holding the phone can use it" });
            let keys = if st.passcode {
                // (round 26: the phone has `lock` and had no row for it)
                vec![
                    (Row::new("Lock now").icon("lock"), Act::Lock),
                    (Row::new("Change passcode").icon("keys").trail(Trail::Chevron), Act::Passcode("set")),
                    (Row::new("Turn off").icon("unlock"), Act::Passcode("off")),
                ]
            } else {
                vec![(Row::new("Set passcode").icon("keys").trail(Trail::Chevron), Act::Passcode("set"))]
            };
            let fp_row = (
                Row::new("Fingerprint")
                    .icon("finger")
                    .value(pages::fp_summary(st))
                    .trail(Trail::Chevron),
                Act::System(Section::Fingerprint),
            );
            vec![
                lit(None, vec![(state, Act::None, if st.passcode { Lamp::On } else { Lamp::None })]),
                rows(None, keys),
                rows(None, vec![fp_row]),
                // (handset.js at a445383 `lock`; what it says is the phone's: 4 figures at least, a
                // wait after five wrong ones that doubles, runtime/open/trusted_ui.rs)
                Part::Note("A passcode is typed on the system\u{2019}s own keypad, so no application ever sees it. Four figures at least; after five wrong ones the phone makes you wait, longer each time."),
            ]
        }
        // (the question, and the passcode with it, are Display's: the switch only asks for them)
        Page::Usb => [
            Some(rows(None, vec![(
                Row::new("USB access")
                    .caption(if st.usb_on { "A computer can use this phone" } else { "Computers are kept out" })
                    .trail(Trail::Switch(if st.usb_on { 1.0 } else { 0.0 })),
                Act::Usb(!st.usb_on),
            )])),
            (st.usb_unsaved && !st.usb_on).then(|| Part::Note("Off for now. It could not be saved, so it may be on again after a restart.")),
            Some(Part::Note("When this is on, a computer on the cable can see the screen, tap it, read logs and install apps. It never sees the passcode pad or answers the phone\u{2019}s own questions. With a passcode it waits while the phone is locked. It stays on after a restart.")),
        ]
        .into_iter()
        .flatten()
        .collect(),
        Page::Time => {
            // (9 Dec, handset.js `time` in Studio: the time is the page's figure, centred, and what
            // the tag said is in the line under it)
            let readout = match pages::clock(st) {
                Some((time, line)) if studio::on() => Part::Readout { big: Big::Lg, value: time, muted: false, unit: "", caption: format!("{line}, set from the network"), bar: None, tag: None },
                None if studio::on() => Part::Readout { big: Big::Lg, value: "\u{2013}:\u{2013}\u{2013}".into(), muted: true, unit: "", caption: "join Wi-Fi and the network sets the clock".into(), bar: None, tag: None },
                Some((time, line)) => Part::Readout { big: Big::Lg, value: time, muted: false, unit: "", caption: line, bar: None, tag: Some((Lamp::On, "set from the network")) },
                None => Part::Readout { big: Big::Lg, value: "\u{2013}:\u{2013}\u{2013}".into(), muted: true, unit: "", caption: "clock not set".into(), bar: None, tag: Some((Lamp::Off, "join Wi-Fi and the network sets it")) },
            };
            // ("24-hour time" waits until the clock can be set so)
            let cities = CITIES.iter().enumerate().map(|(i, c)| (Row::new(*c).small().trail(Trail::Check(st.city == i)), Act::City(i))).collect();
            vec![readout, rows(Some("City"), cities), Part::Note("Home shows the local time for your city.")]
        }
        Page::Power => {
            let state = pages::charge_label(&st.charge).unwrap_or("battery");
            let caption = if state == "battery" { "battery".to_string() } else { format!("battery · {state}") };
            let mut out = Vec::new();
            if st.battery >= 0 {
                out.push(Part::Readout { big: Big::Xl, value: st.battery.to_string(), muted: false, unit: "%", caption, bar: Some(st.battery as f32 / 100.0), tag: None });
            }
            out.push(Part::Note("Press the power key to sleep or wake the screen. Hold it on any screen to open the power sheet."));
            out.push(rows(None, vec![(Row::new("Power off").icon("power").trail(Trail::Chevron), Act::AskPowerOff)]));
            out
        }
        Page::About => {
            let mut second = vec![
                info("Battery", &pages::battery_line(st)),
                info("Wi-Fi", &st.wifi),
                info("Mobile data", &pages::cellular_summary(st)),
                info("Applications", &st.installed.len().to_string()),
            ];
            if let Some(phase) = st.usb_phase {
                second.push(info("USB startup", &usb_line(phase)));
            }
            vec![
                rows(None, vec![info("System", "VioletOS"), info("Device", &device_name()), info("Kernel", "seL4 · AArch64")]),
                rows(None, second),
            ]
        }
        Page::Apps if st.installed.is_empty() => vec![
            Part::Empty("No applications yet"),
            Part::Key { word: "Build one", glyph: "plus", tone: Tone::Accent, act: Act::Build },
        ],
        Page::Apps => {
            let mut parts = vec![rows(Some("On this phone"), st.installed.iter().enumerate().map(|(i, a)| (Row::new(a.title.clone()).value(kb(a.bytes)).trail(Trail::Chevron), Act::OpenApp(i))).collect())];
            if !studio::on() {
                parts.push(rows(None, vec![(Row::new(format!("Delete all {}", st.installed.len())).icon("trash"), Act::AskDeleteAll)]));
            }
            parts
        },
        Page::App => app_page(st),
        // (round 40, settings.js `studioType`) the faces of the design system: the phone carries
        // one, Inter, and its big figures are thin and round
        Page::Type => vec![
            rows(Some("Figures"), vec![(Row::new("Rounded").caption("The big numbers: thin and round.").small().trail(Trail::Check(true)), Act::None)]),
            rows(Some("Sans"), vec![(Row::new("Inter").caption(INTER).small().trail(Trail::Check(true)), Act::None)]),
            Part::Note("The phone carries one face. Others come with a system update."),
        ],
        // (round 38 z, settings.js `spacing`) the gaps of the design system: every application's
        // and Home's take them at once
        Page::Spacing => vec![
            Part::Spacing { key: "seam", label: "Gap between tiles, everywhere", max: 16.0 },
            Part::Spacing { key: "homeGap", label: "Gap between tiles on Home", max: 24.0 },
            Part::Spacing { key: "homePad", label: "Padding round Home", max: 32.0 },
            rows(None, vec![(Row::new("As the design has it"), Act::Respace)]),
        ],
        // (Studio) the page of what is not built yet is drawn whole (`not_built`)
        Page::Hotspot | Page::Bluetooth if not_built(page).is_some() => Vec::new(),
        Page::Bluetooth => Vec::new(),
        // (settings.js `hotspot`) the switch, and why it cannot be turned
        Page::Hotspot => vec![
            rows(None, vec![(disabled(Row::new("Hotspot").caption("Other devices join through this phone").trail(Trail::Switch(0.0)), true), Act::None)]),
            Part::Note("This phone cannot share its connection yet."),
        ],
    }
}

/// Inter's line on the page Type (faceplate src/core/typefaces.js).
const INTER: &str = "Default. The closest open face to Helvetica and Akzidenz; optical sizes for large figures.";

/// What the row Type says: the face and its figures.
fn type_value() -> String {
    format!("{} \u{b7} rounded", fp::TYPEFACE)
}

/// What the row Spacing says: the gap everywhere, the gap on Home, Home's padding.
fn spacing_value(s: &Settings) -> String {
    ["seam", "homeGap", "homePad"].map(|k| s.get(k)).join(" \u{b7} ")
}

/// The value a spacing takes for a share of its bar: the nearest the system keeps.
fn spacing_pick(key: &str, share: f32, max: f32) -> &'static str {
    let want = share.clamp(0.0, 1.0) * max;
    options(key)
        .iter()
        .min_by(|a, b| {
            let (a, b) = (a.parse::<f32>().unwrap_or(0.0), b.parse::<f32>().unwrap_or(0.0));
            (a - want).abs().total_cmp(&(b - want).abs())
        })
        .copied()
        .unwrap_or("4")
}

/// The first page's groups after Wi-Fi, Bluetooth, Hotspot and Flight mode.
fn root_rest(st: &Status) -> Vec<Part> {
    let s = &fp::look().settings;
    let nav = |label: &str, icon: &'static str, value: String, to: Act| (Row::new(label).icon(icon).value(value).trail(Trail::Chevron), to);
    vec![
        Part::Rows {
            lamps: Vec::new(),
            label: None,
            // Applications includes hidden apps so removal and restoration stay reachable.
            rows: [
                // (settings.js: the agent On or Off; on the phone it always answers the power key)
                Some(nav("Agent", "mic", "On".into(), Act::Open(Page::Agent))),
                Some(nav("Applications", "grid", st.installed.len().to_string(), Act::Open(Page::Apps))),
            ]
            .into_iter()
            .flatten()
            .collect(),
        },
        // (settings.js `root`: Look, Colours, Display, Home screen, Sound and touch)
        Part::Rows {
            lamps: Vec::new(),
            label: None,
            rows: [
                (!studio::on()).then(|| nav("Look", "sliders", look_name(s), Act::Open(Page::Look))),
                (!studio::on()).then(|| nav("Colours", "contrast", preset_name(s), Act::Open(Page::Colours))),
                Some(nav("Display", "sun", String::new(), Act::Open(Page::Display))),
                Some(nav("Home screen", "home", s.get("home").into(), Act::Open(Page::Home))),
                Some(nav("Sound and touch", "volume", String::new(), Act::Open(Page::Sound))),
            ]
            .into_iter()
            .flatten()
            .collect(),
        },
        // (handset.js: Phone Link after Battery, with what it shares; Passcode On or Off;
        // Date and time with the city; Updates and Power beside About)
        Part::Rows {
            lamps: Vec::new(),
            label: None,
            rows: vec![
                nav("Battery", "battery", if st.battery >= 0 { format!("{}%", st.battery) } else { String::new() }, Act::Open(Page::Battery)),
                nav("Phone Link", "link", pages::link_value(st), Act::Open(Page::Link)),
            ],
        },
        Part::Rows {
            lamps: Vec::new(),
            label: None,
            // (9 Dec, settings.js `root`: Privacy first in its group, in Studio; the classic root is as it was)
            rows: [
                studio::on().then(|| nav("Privacy", "eye", String::new(), Act::Open(Page::Privacy))),
                Some(nav("Passcode", "lock", if st.passcode { "On" } else { "Off" }.into(), Act::Open(Page::Passcode))),
                studio::on().then(|| nav("Fingerprint", "finger", pages::fp_summary(st), Act::System(Section::Fingerprint))),
                st.usb_here.then(|| nav("USB access", "swap", if st.usb_on { "On" } else { "Off" }.into(), Act::Open(Page::Usb))),
                Some(nav("Date and time", "clock", CITIES[st.city.min(CITIES.len() - 1)].into(), Act::Open(Page::Time))),
            ]
            .into_iter()
            .flatten()
            .collect(),
        },
        Part::Rows {
            lamps: Vec::new(),
            label: None,
            rows: vec![
                nav("Updates", "download", if st.update_ready { "Ready" } else { "" }.into(), Act::System(Section::Updates)),
                nav("About", "info", String::new(), Act::Open(Page::About)),
                nav("Power", "power", String::new(), Act::Open(Page::Power)),
            ],
        },
    
    ]
}

/// One application (handset.js `app`, round 26): its size; what it may use, each a switch;
/// the line that says how that comes about; and Delete. A switch can only be turned where the
/// system has said what was allowed: until then it is drawn off and cannot be touched.
fn app_page(st: &Status) -> Vec<Part> {
    let Some((i, a)) = the_app(st) else { return Vec::new() };
    let may = st.uses.as_ref().and_then(|u| u.may);
    let uses = pages::MAY
        .iter()
        .enumerate()
        .map(|(k, (_, label, icon, what))| {
            let on = may.is_some_and(|m| m[k]);
            let row = disabled(Row::new(*label).caption(*what).icon(*icon).trail(Trail::Switch(if on { 1.0 } else { 0.0 })), may.is_none());
            (row, if may.is_some() { Act::May(k, !on) } else { Act::None })
        })
        .collect();
    vec![
        rows(None, vec![info_row("Size", &kb(a.bytes)), (Row::new("Show on Home").icon("home"), Act::RestoreHome(i))]),
        rows(Some("It may use"), uses),
        Part::Note("An application asks the first time it needs one of these. What you allow stands here until you take it back."),
        rows(None, vec![(Row::new(format!("Delete {}", a.title)).icon("trash"), Act::AskDelete(i))]),
    ]
}

fn info_row(label: &str, value: &str) -> (Row, Act) {
    (Row::new(label).value(value), Act::None)
}

fn kb(bytes: u64) -> String {
    format!("{} KB", bytes.div_ceil(1024))
}

/// The USB controller's start, for About while it is being brought up.
fn usb_line(phase: u32) -> String {
    if phase & 0x8000_0000 != 0 {
        return format!("EP{} cmd {} ({:04x})", (phase >> 24) & 1, (phase >> 16) & 15, phase & 0xffff);
    }
    match phase {
        0 => "Starting",
        1 => "Halting controller",
        2 => "Resetting controller",
        3 => "Preparing endpoints",
        4 => "Controller running",
        5 => "Enabling power",
        6 => "Enabling clocks",
        7 => "Starting PHY",
        _ => "Unknown",
    }
    .into()
}

/// Phone Link: what the phone shares. The Mac checks its applications (Violet Shield); an
/// iPhone gives it its cellular internet (Violet Relay). handset.js `link`.
fn link(st: &Status) -> Vec<Part> {
    let mut shield = vec![(
        disabled(
            Row::new("Violet Shield")
                .caption(if st.shield_known { "Your Mac checks the applications on this phone" } else { "Not running on this phone" })
                .trail(Trail::Switch(if st.shield_on { 1.0 } else { 0.0 })),
            !st.shield_known,
        ),
        if st.shield_known { Act::Shield(!st.shield_on) } else { Act::None },
        Lamp::None,
    )];
    if st.shield_known && st.shield_on {
        let rules = format!("{} {} in force", st.shield_rules, if st.shield_rules == 1 { "rule" } else { "rules" });
        let (head, caption, lamp) = if !st.frozen.is_empty() {
            (format!("Froze {}", st.frozen.join(", ")), rules, Lamp::Fault)
        } else if st.shield_linked {
            ("Linked to your Mac".to_string(), rules, Lamp::On)
        } else {
            ("Waiting for your Mac".to_string(), String::new(), Lamp::Busy)
        };
        let row = if caption.is_empty() { Row::new(head) } else { Row::new(head).caption(caption) };
        shield.push((row, Act::None, lamp));
        // (round 26: the phone has `shield-release` and never called it) one row for each
        // application it froze
        for name in &st.frozen {
            let row = Row::new(format!("Release {name}")).caption("It runs again until your Mac says otherwise").icon("unlock");
            shield.push((row, Act::Release(name.clone()), Lamp::None));
        }
    }
    // the pairing itself is the agent's own screen
    shield.push((Row::new("Pair with your Mac").icon("qr").trail(Trail::Chevron), Act::OpenAgent, Lamp::None));

    let usable = pages::relay_usable(st);
    let on = usable && st.relay_on;
    let mut net = vec![(
        disabled(
            Row::new("Phone internet")
                .caption(if usable { "Cellular internet from your iPhone" } else { "Not available on this phone" })
                .trail(Trail::Switch(if on { 1.0 } else { 0.0 })),
            !usable,
        ),
        if usable { Act::Relay(!on) } else { Act::None },
        Lamp::None,
    )];
    let state = match st.relay.as_str() {
        "online" => Some(("Online through your phone", Lamp::On)),
        "joined" => Some(("Your phone joined", Lamp::Link)),
        "waiting" => Some(("Waiting for your phone", Lamp::Busy)),
        "starting" => Some(("Starting\u{2026}", Lamp::Busy)),
        "busy" => Some(("Checking\u{2026}", Lamp::Busy)),
        _ if on && st.relay_failure != 0 => Some(("Could not start", Lamp::Fault)),
        _ => None,
    };
    if let (true, Some((word, lamp))) = (usable && on, state) {
        net.push((Row::new(word), Act::None, lamp));
    }
    let mut out = vec![lit(Some("Violet Shield"), shield)];
    // (round 26: `shield-mode`) what the shield does, while it is on, and the line for the
    // one chosen
    if let (true, Some(chosen)) = (st.shield_known && st.shield_on, st.shield_mode) {
        out.push(Part::Choice {
            id: "shieldMode",
            label: "What the shield does",
            options: pages::SHIELD_MODES.iter().map(|(word, ..)| *word).collect(),
            chosen,
            caption: pages::SHIELD_MODES[chosen].2,
        });
    }
    out.push(lit(Some("Phone internet"), net));
    if usable {
        out.push(Part::Code { label: "Pairing code", code: st.code.clone() });
        out.push(Part::Note("Open Violet Relay on your iPhone, enter the code and tap Join to share its cellular internet."));
        if !on {
            out.push(rows(None, vec![(Row::new("New code").icon("refresh"), Act::NewCode)]));
        }
    }
    out
}

/// A signal of 0 to 4 bars as the design's row Signal says it (settings.js `cell`).
const SIGNAL_WORDS: [&str; 5] = ["none", "weak", "fair", "good", "excellent"];

fn signal_word(st: &Status) -> &'static str {
    SIGNAL_WORDS[st.cell_bars.min(4) as usize]
}

/// The radio carries data now (online, or the default route).
fn cell_online(st: &Status) -> bool {
    st.cell_state == "online" || st.cell_default
}

/// The figure at the top of Mobile data, its unit and the line under it. The design's figure
/// is the data used this month; the runtime counts no bytes over the cellular link
/// (runtime/open/wifi.rs `cellular_cmd` reports none), so the phone shows the signal its radio
/// measures (RSRP, in dBm), or, while there is none, the network's name, and otherwise what
/// stands in the way.
fn cell_figure(st: &Status) -> (String, String, String) {
    let none = |say: &str| ("\u{2013}".to_string(), String::new(), say.to_string());
    if !st.cell_available {
        return none("this phone has no mobile radio");
    }
    if !st.cell_enabled {
        return none("mobile data is off");
    }
    match st.cell_sim.as_str() {
        "absent" => return none("put a SIM in to use mobile data"),
        "pin" => return none("the SIM asks for its PIN"),
        "puk" | "error" => return none("the SIM cannot be read"),
        _ => {}
    }
    if st.cell_rsrp != 0 && st.cell_reg != "none" {
        let carrier = if st.cell_carrier.is_empty() { String::new() } else { format!(" \u{b7} {}", st.cell_carrier) };
        return (st.cell_rsrp.to_string(), "dBm".into(), format!("the signal now, {}{carrier}", signal_word(st)));
    }
    let state = pages::cellular_summary(st).to_lowercase();
    if !st.cell_carrier.is_empty() {
        return (st.cell_carrier.clone(), String::new(), state);
    }
    none(&state)
}

/// What the row Network says: LTE while the data goes over it, standing by while Wi-Fi carries
/// it (settings.js `cell`), else how far the radio has got.
fn network_value(st: &Status) -> String {
    if !st.cell_enabled {
        return "off".into();
    }
    if cell_online(st) {
        return if st.cell_default { "LTE".into() } else { "LTE \u{b7} standing by".into() };
    }
    match st.cell_state.as_str() {
        "connecting" => "connecting".into(),
        "attaching" => "searching".into(),
        _ if st.cell_reg == "searching" => "searching".into(),
        _ if st.cell_reg == "denied" => "refused".into(),
        _ => "not connected".into(),
    }
}

/// The SIM as the phone knows it: its state, and the last four figures of its number (ICCID).
fn sim_value(st: &Status) -> String {
    let state = match st.cell_sim.as_str() {
        "ready" => "ready",
        "present" => "in the phone",
        "pin" => "asks for its PIN",
        "puk" => "locked",
        "error" => "cannot be read",
        _ => "none",
    };
    if st.cell_iccid.len() >= 4 && st.cell_sim != "absent" {
        format!("{state} \u{b7} \u{2026}{}", &st.cell_iccid[st.cell_iccid.len() - 4..])
    } else {
        state.into()
    }
}

/// The address the data goes out from (Access point).
fn address_value(st: &Status) -> String {
    let on = st.cell_available && st.cell_enabled;
    if !on {
        String::from("Disconnected")
    } else if st.cell_state != "online" {
        String::from("Not connected")
    } else if st.cell_clat && !st.cell_ipv4.is_empty() {
        format!("IPv6 + 464XLAT ({})", st.cell_ipv4)
    } else if !st.cell_ipv4.is_empty() {
        st.cell_ipv4.clone()
    } else {
        String::from("IPv6")
    }
}

/// (9 Dec, settings.js `cell`, handoff owner-cell) Mobile data: the figure, the two switches,
/// what the radio knows (Carrier, Network, Signal, Access point, SIM), and the connection test.
/// Upstream's controls (the APN preset and the IP version, #212/#215) are the page Access point.
fn cellular_page(st: &Status) -> Vec<Part> {
    let info = |label: &str, value: &str| (Row::new(label).value(value), Act::None);
    let usable = st.cell_available;
    let on = usable && st.cell_enabled;
    let (value, unit, say) = cell_figure(st);
    let roaming = if st.cell_reg == "roaming" { "Roaming now \u{b7} data abroad can cost more" } else { "Data abroad can cost more" };
    let mut out = vec![
        Part::Figure { value, unit, say },
        rows(
            None,
            vec![
                (disabled(Row::new("Mobile data").trail(Trail::Switch(if on { 1.0 } else { 0.0 })), !usable), if usable { Act::Cellular(!on) } else { Act::None }),
                // (the phone cannot keep the data at home yet: the switch stays off and says so)
                (disabled(Row::new("Roaming").caption(roaming).trail(Trail::Switch(0.0)), !usable), if usable { Act::Roaming } else { Act::None }),
            ],
        ),
    ];
    if let Some(allowed) = st.meter_allowed {
        out.push(rows(None, vec![(Row::new("Allow Meter to control data")
            .caption("All apps, including in the background")
            .trail(Trail::Switch(if allowed { 1.0 } else { 0.0 })), Act::Meter(!allowed))]));
        out.push(Part::Note("Meter can turn mobile data on or off and stops it at 100 MB per day. Turn this off to remove the limit."));
    }
    if usable && st.cell_sim != "absent" {
        let carrier = match (st.cell_carrier.is_empty(), st.cell_plmn.is_empty()) {
            (false, _) => st.cell_carrier.clone(),
            (true, false) => st.cell_plmn.clone(),
            (true, true) => String::from("\u{2013}"),
        };
        let signal = if !on || st.cell_reg == "none" {
            String::from("\u{2013}")
        } else if st.cell_rsrp != 0 {
            format!("{} \u{b7} {} dBm", signal_word(st), st.cell_rsrp)
        } else {
            signal_word(st).to_string()
        };
        let apn = if st.cell_apn.is_empty() { "as the carrier sets it".to_string() } else { st.cell_apn.clone() };
        out.push(rows(
            Some("The network"),
            vec![
                info("Carrier", &carrier),
                info("Network", &network_value(st)),
                info("Signal", &signal),
                (Row::new("Access point").value(apn).trail(Trail::Chevron), Act::Open(Page::Apn)),
                info("SIM", &sim_value(st)),
            ],
        ));
    }
    // (the design's value "checks it now" leaves the name no room on the phone: the name alone)
    out.push(rows(None, vec![(Row::new("Test the connection").icon("globe").trail(Trail::Chevron), Act::Open(Page::NetTest))]));
    out.push(Part::Note("Data only \u{2014} no voice calls, SMS, or 911"));
    out
}

/// (9 Dec, settings.js `apn`) Access point: what the carrier's gateway is now and the address
/// the data goes out from; then upstream's choices: which access point (as the carrier sets
/// it, or one of two named), and the IP version.
fn apn_page(st: &Status) -> Vec<Part> {
    let apn_chosen = match st.cell_apn.as_str() {
        "fast.t-mobile.com" => 1,
        "wholesale" => 2,
        _ => 0,
    };
    let fam_chosen = match st.cell_ip_mode.as_str() {
        "v4v6" => 1,
        "v4" => 2,
        _ => 0,
    };
    let presets = ["As the carrier sets it", "fast.t-mobile.com", "wholesale"]
        .iter()
        .enumerate()
        .map(|(i, name)| (Row::new(*name).small().trail(Trail::Check(apn_chosen == i)), Act::Choose("apnPreset", i)))
        .collect();
    vec![
        rows(None, vec![info_row("Access point", if st.cell_apn.is_empty() { "Auto" } else { &st.cell_apn }), info_row("Address", &address_value(st))]),
        rows(Some("Which one"), presets),
        Part::Note("As the carrier sets it: fast.t-mobile.com (IPv6), with wholesale for T-Mobile and MVNO SIMs when it fails."),
        Part::Choice {
            id: "ipFamily",
            label: "IP version",
            options: vec!["IPv6", "IPv4/IPv6", "IPv4"],
            chosen: fam_chosen,
            caption: "IPv6 uses DNS64 and stateless 464XLAT for IPv4 apps; choose IPv4 for legacy CGNAT APNs.",
        },
    ]
}

/// What carries the data now, as the connection test names it: mobile data while it is the
/// default route, else Wi-Fi joined, else the iPhone's internet; None without any.
fn network_name(st: &Status) -> Option<String> {
    if st.cell_available && st.cell_enabled && cell_online(st) && st.cell_default {
        return Some(format!("{}, LTE", if st.cell_carrier.is_empty() { "Mobile data" } else { &st.cell_carrier }));
    }
    if st.wifi_up {
        return Some(match st.wifi.as_str() {
            "" | "Connected" => "Wi-Fi".into(),
            name => format!("Wi-Fi, {name}"),
        });
    }
    if st.relay == "online" {
        return Some("Phone internet".into());
    }
    if st.cell_available && st.cell_enabled && cell_online(st) {
        return Some(format!("{}, LTE", if st.cell_carrier.is_empty() { "Mobile data" } else { &st.cell_carrier }));
    }
    None
}

/// Something carries data: the connection test has a network to test.
pub fn has_network(st: &Status) -> bool {
    network_name(st).is_some()
}

/// (9 Dec, settings.js `nettest`, handoff owner-nettest) The connection test: the speed down as
/// the figure (or the time a page took, when the speed could not be read), then what it
/// checked: the network, names, a page, the round trip (nettest.rs). The speed up is not
/// measured: the phone has nothing to send it to. Without a network: "turn on Wi-Fi or mobile
/// data".
fn nettest_page(st: &Status) -> Vec<Part> {
    use super::nettest::Step;
    let again = rows(None, vec![(Row::new("Test again").icon("globe"), Act::Retest)]);
    let Some(net) = network_name(st) else {
        return vec![
            Part::Figure { value: "\u{2013}".into(), unit: String::new(), say: "turn on Wi-Fi or mobile data".into() },
            rows(Some("What it checked"), vec![info_row("The network", "not reached")]),
            again,
        ];
    };
    let o = &st.net;
    let running = o.running || !o.started;
    let figure = match o.figure() {
        Some((v, "Mbps")) => Part::Figure { value: v, unit: "Mbps".into(), say: "down, the speed a page loads at".into() },
        Some((v, unit)) => Part::Figure { value: v, unit: unit.into(), say: "a page took this long; the speed was not read".into() },
        None if running => Part::Figure { value: "\u{2013}".into(), unit: String::new(), say: "testing it now".into() },
        None => Part::Figure {
            value: "\u{2013}".into(),
            unit: String::new(),
            say: if o.names == Step::Failed { "names are not found: no way to the internet".into() } else { "the internet does not answer".into() },
        },
    };
    let found = |step: Step, done: &dyn Fn(u32) -> String, failed: &str| match step {
        Step::Took(ms) => done(ms),
        Step::Failed => failed.to_string(),
        Step::Waiting if running => "\u{2026}".to_string(),
        Step::Waiting => "\u{2013}".to_string(),
    };
    vec![
        figure,
        rows(
            Some("What it checked"),
            vec![
                info_row("The network", &net),
                info_row("Names", &found(o.names, &|ms| format!("found \u{b7} {ms} ms"), "not found")),
                info_row("A page", &found(o.page, &|ms| format!("loaded \u{b7} {ms} ms"), "did not load")),
                info_row("Round trip", &found(o.trip, &|ms| format!("{ms} ms"), "no answer")),
            ],
        ),
        again,
    ]
}

/// (9 Dec, settings.js `privacy`, handoff owner-privacy) Privacy: each of the things
/// the system asks for, each with the applications that were answered: a switch on for those
/// allowed, which takes it back; off for those refused, which lets them ask again. A group no
/// application has asked for says so in one soft line.
fn privacy_page(st: &Status) -> Vec<Part> {
    let Some(all) = &st.consents else {
        return vec![Part::Note("This system does not say yet which applications were allowed what.")];
    };
    let mut out: Vec<Part> = pages::PRIVACY
        .iter()
        .map(|&(cap, label)| {
            let asked: Vec<(Row, Act)> = all
                .iter()
                .filter(|c| c.cap == cap)
                .map(|c| (Row::new(c.title.clone()).trail(Trail::Switch(if c.allow { 1.0 } else { 0.0 })), Act::Grant(c.name.clone(), cap, !c.allow)))
                .collect();
            if asked.is_empty() {
                Part::Quiet { label, line: "No app has asked" }
            } else {
                rows(Some(label), asked)
            }
        })
        .collect();
    out.push(Part::Note("An application asks the first time it needs one of these. Turned off, it may not use it; turned on again, it asks the next time it needs it."));
    out
}

/// Every name a search can find, with the page it is on (`found()` in the reference).
fn names(st: &Status) -> Vec<(String, Page)> {
    let mut out = Vec::new();
    let studio = studio::on();
    for at in PAGES {
        if !studio && matches!(at, Page::Type | Page::Spacing | Page::Hotspot | Page::Bluetooth) {
            continue;
        }
        if at == Page::Usb && !st.usb_here {
            continue;
        }
        out.push((title(at).to_string(), at));
        for part in page(at, st) {
            match part {
                Part::Rows { label, rows, .. } => {
                    out.extend(label.map(|l| (l.to_string(), at)));
                    out.extend(rows.into_iter().map(|(r, _)| (r.label, at)));
                }
                Part::Seg { label, options, .. } => {
                    out.push((label.to_string(), at));
                    out.extend(options.iter().map(|o| (o.to_string(), at)));
                }
                Part::Choice { label, options, .. } => {
                    out.push((label.to_string(), at));
                    out.extend(options.iter().map(|o| (o.to_string(), at)));
                }
                Part::Ramp { label, .. } | Part::Presets { label } | Part::Themes { label } => out.push((label.to_string(), at)),
                Part::Slider { key, .. } => out.push((capital(key), at)),
                Part::Code { label, .. } => out.push((label.to_string(), at)),
                Part::Key { word, .. } => out.push((word.to_string(), at)),
                Part::Spacing { label, .. } => out.push((label.to_string(), at)),
                Part::Quiet { label, .. } => out.push((label.to_string(), at)),
                Part::Note(_) | Part::Offer | Part::Readout { .. } | Part::Empty(_) | Part::Figure { .. } => {}
            }
        }
    }
    out.dedup();
    out
}

const GAP: f32 = layout::STACK_LG;
const LABEL_GAP: f32 = space::S8;
/// (9 Dec) Studio's slider: 56 high (interactions.studioSlider, fp::studio::slider).
const SLIDER_H: f32 = violet::faceplate::interactions::studio_slider::HEIGHT;
const RAMP_COLS: usize = 7;
const CHIP_COLS: usize = 3;

fn ramp_cell() -> f32 {
    (FULL - (RAMP_COLS as f32 - 1.0) * layout::SEAM) / RAMP_COLS as f32
}

/// A value cut to the room its row leaves it beside the label (a value never runs into the
/// label: "Shield linked · Internet on" beside Phone Link).
fn fit_value(f: &Typography, row: Row) -> Row {
    let Some(value) = row.value.clone() else { return row };
    let style = fp::t().label;
    let mut room = FULL - 2.0 * layout::PAD_LG - f.width(style, &row.label) - space::S12;
    if row.icon.is_some() {
        room -= size::ICON_MD + space::S12;
    }
    room -= match row.trail {
        Trail::None => 0.0,
        Trail::Chevron => size::ICON_XS + space::S12,
        Trail::Check(_) => size::ICON_SM + space::S12,
        Trail::Switch(_) => parts::switch_size().0 + space::S12,
    };
    if f.width(style, &value) <= room {
        return row;
    }
    let cut = f.fit(style, &value, room.max(0.0));
    row.value(cut)
}

/// The pairing code's key: the title line with the pad above and below (.hs-code4).
fn code_height() -> f32 {
    2.0 * layout::PAD + fp::t().title.line
}

fn chip_size() -> (f32, f32) {
    let w = (FULL - 2.0 * layout::PAD - (CHIP_COLS as f32 - 1.0) * layout::SEAM) / CHIP_COLS as f32;
    (w, w * 3.0 / 4.0)
}

/// How long a lamp that is busy stays lit and dark (two hard steps; --fp-loop-blink, 1000 ms).
const BLINK_MS: u128 = 1000;
/// How long a notice stands (the design's notices last 1.8 to 3.2 s; "Paired with …" 2.4).
pub const NOTICE_MS: u128 = 2400;
/// The bar of fp-progress size="lg" and fp-tag: 12 and 24 high (handoff/screens/power.json,
/// date-time.json).
const BAR: f32 = space::S12;
const TAG: f32 = space::S24;

/// The tone of a lamp, on a box (fp-lamp: on = active, link, fault; busy blinks ink-1 and
/// line-strong at 1 Hz; off is the unlit dot).
fn lamp_tone(lamp: Lamp) -> Option<u32> {
    let bx = fp::b();
    match lamp {
        Lamp::None => None,
        Lamp::Off => Some(bx.lamp_off),
        Lamp::On => Some(bx.active),
        Lamp::Link => Some(bx.link),
        Lamp::Fault => Some(bx.fault),
        Lamp::Busy => Some(if blink_lit() { bx.ink_1 } else { bx.line_strong }),
    }
}

fn blink_lit() -> bool {
    use std::time::{SystemTime, UNIX_EPOCH};
    let ms = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis();
    ms % BLINK_MS < BLINK_MS / 2
}

/// How long until a busy lamp next changes (it steps, so nothing is drawn between).
fn blink_due() -> std::time::Duration {
    use std::time::{SystemTime, UNIX_EPOCH};
    let ms = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis();
    let half = BLINK_MS / 2;
    std::time::Duration::from_millis((half - ms % half) as u64 + 1)
}

/// A lamp at the right of a row `h` high whose top is `top`, in a list `x`..`x + w`.
pub fn row_lamp(cv: &mut Canvas, x: f32, w: f32, top: f32, h: f32, lamp: Lamp) {
    // (9 Dec, docs/studio.md: "no colour anywhere: no green lamp") in Studio a state is said in
    // the row's words; only a real fault keeps its lamp (the one red), and work in progress blinks
    if studio::on() && matches!(lamp, Lamp::On | Lamp::Link | Lamp::Off) {
        return;
    }
    if let Some(tone) = lamp_tone(lamp) {
        // (in Studio a row's words and what ends it stand 26 in)
        let right = if studio::on() { studio::X + studio::W - 26.0 } else { x + w - layout::PAD_LG };
        parts::lamp(cv, right - size::LAMP_MD / 2.0, top + h / 2.0, size::LAMP_MD, tone);
    }
}

/// The time of the screen's spinners (fp-spinner: 800 ms a turn, --fp-loop-spin), and of
/// how far round it is now.
const SPIN_MS: u128 = 800;

/// A spinner `side` across centred on (cx, cy): a quarter of a ring turning over its track
/// (the track at --fp-opacity-track, 0.2, over `under`), the stroke 2 (size-stroke-mark).
pub fn spinner(cv: &mut Canvas, cx: f32, cy: f32, side: f32, ink: u32, under: u32) {
    use std::time::{SystemTime, UNIX_EPOCH};
    let ms = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis();
    let turn = (ms % SPIN_MS) as f32 / SPIN_MS as f32 * std::f32::consts::TAU;
    let s = fp::SCALE;
    let r = side * 9.0 / 24.0 * s;
    let w = size::STROKE_MARK * s;
    cv.ring(cx * s, cy * s, r, w, violet::mix(under, ink, 0.2));
    cv.arc(cx * s, cy * s, r, w, -turn, -turn + std::f32::consts::FRAC_PI_2, ink);
}

/// The row's spinner at its right (sm, 20), where a chevron or a lamp would be.
pub fn row_spinner(cv: &mut Canvas, x: f32, w: f32, top: f32, h: f32) {
    let side = size::ICON_SM;
    let right = if studio::on() { studio::X + studio::W - 26.0 } else { x + w - layout::PAD_LG };
    spinner(cv, right - side / 2.0, top + h / 2.0, side, fp::b().ink_1, fp::b().key);
}

/// A notice from the top edge (os.notify). Round 27: it comes out of the island and goes back
/// on the one movement (spring::Glide, opening and closing), from above the screen to its
/// place 12 under the band, as Notes' and the Arcade's notices do; it stands `NOTICE_MS`
/// between. Nothing is drawn for it while it stands still.
pub struct Notice {
    pub heading: String,
    pub message: String,
    since: Instant,
    /// How far it has come out: 0 above the screen, 1 in its place.
    drop: Glide,
    leaving: bool,
}

impl Notice {
    /// A new notice; one still on screen (`was`) is taken over from where it is.
    pub fn new(heading: impl Into<String>, message: impl Into<String>, was: Option<Notice>) -> Self {
        let now = Instant::now();
        let mut drop = was.map_or(Glide::at(0.0), |n| n.drop);
        drop.to(1.0, true, 0.0, now);
        Self { heading: heading.into(), message: message.into(), since: now, drop, leaving: false }
    }

    /// Its top now (logical px).
    pub fn top(&self) -> f32 {
        parts::NOTICE_TOP - (1.0 - self.drop.value) * (parts::NOTICE_TOP + parts::NOTICE_HIGH)
    }

    /// It is on its way in or out: a frame for each frame.
    pub fn moving(&self) -> bool {
        self.drop.moving()
    }

    /// It has gone back up.
    pub fn gone(&self) -> bool {
        self.leaving && !self.drop.moving()
    }

    /// One step of its time: true when it is to be drawn again.
    pub fn step(&mut self, now: Instant) -> bool {
        if !self.leaving && now.saturating_duration_since(self.since).as_millis() >= NOTICE_MS {
            self.leaving = true;
            self.drop.to(0.0, false, 0.0, now);
        }
        if self.drop.moving() {
            self.drop.advance(now);
            return true;
        }
        self.leaving
    }

    /// While it stands: how long until it leaves.
    pub fn due(&self, now: Instant) -> Option<std::time::Duration> {
        let leave = self.since + std::time::Duration::from_millis(NOTICE_MS as u64);
        (!self.leaving && !self.drop.moving()).then(|| leave.saturating_duration_since(now))
    }

    pub fn draw(&self, cv: &mut Canvas, f: &Typography) {
        // on its way, on whole device pixels, its words moved with it (no shimmer)
        let top = fp::snap(self.top());
        cv.shifted(fp::px(top) - fp::px(parts::NOTICE_TOP), |cv| parts::notice(cv, f, &self.heading, &self.message, None, false, top));
    }
}

/// A question before something that cannot be undone (fp-dialog, modal): over the scrim a
/// plate with the heading (title) and the message (label, ink-2), 24 above and below and 16
/// at the sides, then the answers as block keys 64 high and 2 apart, the committing one
/// first and Cancel last, nearest the thumb; 12 from the sides and from the foot. It rises
/// on the one movement of round 27 (spring::Glide, opening) and, answered or cancelled, falls
/// back on it (closing; fp-dialog is a sheet: `hide` glides it out). It is never dismissed by
/// the scrim.
pub struct Dialog {
    opened: Instant,
    pub heading: String,
    pub message: String,
    pub yes: &'static str,
    pub tone: Tone,
    /// The key under the finger: 0 the answer, 1 Cancel.
    pub pressed: Option<usize>,
    /// How far each of its keys has gone down (the spring `press`).
    presses: parts::Presses,
    rise: RefCell<Glide>,
}

impl Dialog {
    pub fn new(heading: impl Into<String>, message: impl Into<String>, yes: &'static str, tone: Tone) -> Self {
        let mut rise = Glide::at(0.0);
        rise.to(1.0, true, 0.0, Instant::now());
        Self { opened: Instant::now(), heading: heading.into(), message: message.into(), yes, tone, pressed: None, presses: parts::Presses::default(), rise: RefCell::new(rise) }
    }

    /// It rises or falls, or one of its keys goes down or comes back.
    pub fn moving(&self) -> bool {
        self.rise.borrow().moving() | self.presses.moving()
    }

    /// Answered or cancelled: it falls back under the foot (the closing tau).
    pub fn close(&self) {
        self.rise.borrow_mut().to(0.0, false, 0.0, Instant::now());
    }

    /// It was closed and has gone.
    pub fn gone(&self) -> bool {
        let rise = self.rise.borrow();
        rise.target == 0.0 && !rise.moving()
    }

    fn plate_height(&self, f: &Typography) -> f32 {
        let lines = if self.message.is_empty() { 0 } else { parts::wrap(f, fp::t().label, &self.message, FULL - 2.0 * layout::PAD_LG).len() };
        let message = if lines == 0 { 0.0 } else { layout::STACK_SM + lines as f32 * fp::t().label.line };
        2.0 * space::S24 + fp::t().title.line + message
    }

    /// The plate's top and the tops of the two keys, where they rest.
    fn frames(&self, f: &Typography) -> (f32, [f32; 2]) {
        let key = size::CONTROL_LG;
        let cancel = H - HANDSET.safe_bottom - key;
        let yes = cancel - layout::SEAM_TIGHT - key;
        (yes - layout::SEAM_TIGHT - self.plate_height(f), [yes, cancel])
    }

    pub fn draw(&self, cv: &mut Canvas, f: &Typography) {
        let p = {
            let mut rise = self.rise.borrow_mut();
            rise.advance(violet::frame::time());
            rise.value.clamp(0.0, 1.0)
        };
        let g = fp::g();
        let scrim = g.scrim;
        cv.round_rect_alpha(cv.bounds(), 0.0, scrim, (scrim >> 24) as f32 / 255.0 * p.min(1.0));
        let (top, keys) = self.frames(f);
        // on its way, on whole device pixels, its words moved with it (no shimmer)
        let drop = fp::snap((1.0 - p) * (H - top));
        cv.shifted(fp::px(drop), |cv| self.draw_at(cv, f, top, keys, drop));
    }

    fn draw_at(&self, cv: &mut Canvas, f: &Typography, top: f32, keys: [f32; 2], drop: f32) {
        let x = layout::MARGIN;
        let bx = fp::b();
        let plate = self.plate_height(f);
        fp::plate(cv, fp::bounds(x, top + drop, FULL, plate), bx.key);
        let left = x + layout::PAD_LG;
        let mut y = top + drop + space::S24;
        f.label(cv, fp::t().title, &f.fit(fp::t().title, &self.heading, FULL - 2.0 * layout::PAD_LG), left, y, bx.ink_1);
        y += fp::t().title.line + layout::STACK_SM;
        if !self.message.is_empty() {
            for line in parts::wrap(f, fp::t().label, &self.message, FULL - 2.0 * layout::PAD_LG) {
                f.label(cv, fp::t().label, &line, left, y, bx.ink_2);
                y += fp::t().label.line;
            }
        }
        for (i, (word, tone)) in [(self.yes, self.tone), ("Cancel", Tone::Key)].into_iter().enumerate() {
            let pressed = self.pressed == Some(i);
            let (fill, ink) = parts::key_tones(tone, pressed);
            // down and back on the spring `press`, the tone at once
            let travel = self.presses.travel(i as u64, pressed);
            let ky = keys[i] + drop;
            let h = size::CONTROL_LG;
            if let Some(fill) = fill {
                fp::plate(cv, fp::bounds(x + travel, ky + travel, FULL - 2.0 * travel, h - 2.0 * travel), fill);
            }
            // pressed, the word shrinks with the plate round its middle (parts::key)
            let k = (h - 2.0 * travel) / h;
            let base = fp::t().label;
            let style = fp::Style { size: base.size * k, line: base.line * k, ..base };
            f.label_mid(cv, style, word, x, x + FULL, ky + (h - style.line) / 2.0, ink);
        }
    }

    fn key_at(&self, f: &Typography, x: f32, y: f32) -> Option<usize> {
        let (_, keys) = self.frames(f);
        if !(layout::MARGIN..layout::MARGIN + FULL).contains(&x) {
            return None;
        }
        keys.iter().position(|&k| y >= k && y < k + size::CONTROL_LG)
    }

    /// A touch, in logical pixels. Some(true) when the answer was given, Some(false) when
    /// it was cancelled; the dialog is gone then.
    pub fn touch(&mut self, f: &Typography, kind: u16, x: f32, y: f32) -> Option<bool> {
        use violet::device::*;
        match kind {
            TOUCH_DOWN => {
                self.pressed = self.key_at(f, x, y);
                // it must be answered: a touch beside it is a warning (sheet.js, modal)
                if self.pressed.is_none() && y < self.frames(f).0 {
                    fp::feel::haptic("warning");
                }
            }
            TOUCH_MOVE => {
                if self.pressed.is_some() && self.key_at(f, x, y) != self.pressed {
                    self.pressed = None;
                }
            }
            TOUCH_UP => {
                let was = self.pressed.take();
                if was.is_some() && self.key_at(f, x, y) == was {
                    return Some(was == Some(0));
                }
            }
            _ => {}
        }
        None
    }
}

/// A key of the menu, for its spring (`parts::Presses`): the back key of a page, a key among a
/// page's parts, the key at the foot. Each by its page, so a key of the page left does not
/// lend its travel to the one in its place on the next (the back key of the page under it).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum PressKey {
    Back(Page),
    Part(Page, usize),
    Add,
    /// (9 Dec, item 38) a row of a list in Studio: its page, its part, its place
    Row(Page, usize, usize),
    /// The knob of the switch of row `i` of part `n`, stretched while held (switch.js).
    Knob(Page, usize, usize),
}

/// What a finger in the list presses (9 Dec, the iOS audit): row `i` of part `n` (or a key
/// among the parts), whose tile takes its pressed tone, felt as it shows when it is a strong or
/// accent key; or the switch of a row, whose knob stretches toward its travel (switch.js). It is
/// held back while the finger may still be the start of a scroll (`fp::scroll::Held`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Touch {
    Row(usize, usize, bool),
    Knob(usize, usize),
}

pub struct Menu {
    /// The touch being handled was sampled at this time (`Event::t_us`): for the list's speed.
    pub stamp: u64,
    fonts: Typography,
    keys: Keyboard,
    pub search: String,
    pub typing: bool,
    /// The open pages, the first page at the bottom, each with how far it is scrolled.
    stack: Vec<(Page, f32)>,
    down: Option<Down>,
    /// A page was opened (true) or left (false): the next draw slides.
    slide: Option<bool>,
    /// Thumbs and knobs on their way, by the key of their setting.
    moving: RefCell<HashMap<&'static str, Motion>>,
    pressed: Option<(usize, usize)>,
    /// The row whose switch's knob is held (part, row): it stretches toward its travel.
    knob: Option<(usize, usize)>,
    /// What the finger in the list came down on, held back until it stays still or lifts.
    held: fp::scroll::Held<Touch>,
    /// Where a quick tap in the list lifted: acted on there once its press has been seen.
    tap_at: Option<(f32, f32)>,
    /// What a quick tap, acted on after its flash, asks of the application.
    tapped: Option<Action>,
    /// The finger that is down came down on the keyboard.
    on_keys: bool,
    /// The page's list: it follows the finger, is thrown, gives past its ends and springs
    /// back (fp::scroll, as every list on the phone).
    list: fp::scroll::Scroller,
    /// The film of the bar that hands an empty search to the agent (drawing is `&self`).
    offer: RefCell<parts::OfferClock>,
    /// The key at the foot, "Add a setting", is held.
    adding_pressed: bool,
    /// A question asked before something that cannot be undone, and what is done on yes.
    dialog: Option<(Dialog, Action)>,
    /// The dialog answered or cancelled, falling away, and what is done once it has gone
    /// (handset.js `confirm` resolves on the dialog's `close`).
    closing: Option<(Dialog, Option<Action>)>,
    /// What a dialog's answer asks for, now that the dialog has gone (`answered`).
    answered: Option<Action>,
    /// A notice from the top edge.
    notice: Option<Notice>,
    /// A busy lamp was drawn: it blinks, so frames are needed.
    blinking: Cell<bool>,
    /// The step a busy lamp was last drawn in: a frame is needed only when it steps.
    blink_drawn: Cell<bool>,
    /// The finger is on the back key.
    back_pressed: bool,
    /// How far each key that was touched has gone down: on the spring `press`, down under the
    /// finger and back after it (fp-button, gesture.js `pressable`), not in one frame.
    presses: parts::Presses,
    /// The application of the page Settings › Applications › one (its name).
    app: Option<String>,
    /// The steps of the bar under the finger, felt (slider.js).
    notches: fp::feel::Notches,
    /// The last `tick` found nothing to draw but the offer's film (no key typed or repeating, no
    /// letter going, no lamp blinking, no notice, no list or keyboard on its way): its next
    /// frame may be drawn in the film's rows alone (`film_rows`).
    film_alone: bool,
    /// (9 Dec, Studio) The page of what is not built yet that is shown, and since when: its
    /// picture draws itself from then, and the ring in its key turns.
    unbuilt: Cell<Option<(Page, Instant)>>,
}

struct Down {
    x: f32,
    y: f32,
    dragged: bool,
    /// It came down on a bar (brightness, volume): which, and its share then. The bar is
    /// dragged by the finger's travel from there, not set to where the finger is (slider.js).
    slider: Option<(&'static str, f32)>,
    /// The slop taken out once the bar's drag was recognised (logical px).
    ox: Option<f32>,
    /// The list was moving: this touch caught it, and presses nothing.
    caught: bool,
    /// It came down on the key at the foot.
    foot: bool,
}

impl Menu {
    pub fn new() -> Self {
        Self {
            stamp: 0,
            fonts: Typography::load(),
            keys: Keyboard::with_action("search"),
            search: String::new(),
            typing: false,
            stack: vec![(Page::Root, 0.0)],
            down: None,
            slide: None,
            moving: RefCell::new(HashMap::new()),
            pressed: None,
            knob: None,
            held: fp::scroll::Held::default(),
            tap_at: None,
            tapped: None,
            on_keys: false,
            list: fp::scroll::Scroller::new(1.0, 0.0),
            offer: RefCell::new(parts::OfferClock::default()),
            adding_pressed: false,
            dialog: None,
            closing: None,
            answered: None,
            notice: None,
            blinking: Cell::new(false),
            blink_drawn: Cell::new(false),
            back_pressed: false,
            presses: parts::Presses::default(),
            app: None,
            notches: fp::feel::Notches::default(),
            film_alone: false,
            unbuilt: Cell::new(None),
        }
    }

    /// The application whose page is open (under the page in view or in view), by its name.
    pub fn app(&self) -> Option<String> {
        self.stack.iter().any(|(p, _)| *p == Page::App).then(|| self.app.clone()).flatten()
    }

    /// How far the keyboard is up, 0 to 1: it rises and falls (round 27: on the keyboard's
    /// own movement, violet::keyboard).
    fn kb_up(&self) -> f32 {
        if self.typing || self.keys.moving() { self.keys.up() } else { 0.0 }
    }

    /// A page was opened from search: the keyboard leaves with the first page as it slides
    /// away under the new one, rather than falling over the page that arrives.
    fn keys_go_with_the_page(&mut self) {
        self.typing = false;
        self.keys = Keyboard::with_action("search");
    }

    pub fn cancel_emoji_touch(&mut self) { self.keys.cancel_emoji_touch(); }

    /// Search is left: the keyboard goes down.
    fn stop_typing(&mut self) {
        if self.typing {
            self.typing = false;
            self.keys.hide();
        }
    }

    /// A notice from the top edge, for a few seconds (os.notify).
    pub fn tell(&mut self, heading: impl Into<String>, message: impl Into<String>) {
        self.notice = Some(Notice::new(heading, message, self.notice.take()));
    }

    /// What a dialog's answer asks for, once the dialog has fallen away (once).
    pub fn answered(&mut self) -> Option<Action> {
        self.answered.take().or_else(|| self.tapped.take())
    }

    /// What is shown pressed follows what the finger holds: a row's tile, or a switch's knob.
    fn show_held(&mut self) {
        (self.pressed, self.knob) = match self.held.shown() {
            Some(Touch::Row(n, i, _)) => (Some((n, i)), None),
            Some(Touch::Knob(n, i)) => (None, Some((n, i))),
            None => (None, None),
        };
    }

    /// A quick tap in the list whose press has been seen for its flash (or, `force`d, one that
    /// a new touch overtakes) is acted on now, where it lifted. True when it was: a frame is
    /// needed, and what it asks of the application waits in `answered`.
    fn act_on_tap(&mut self, st: &Status, now: Instant, force: bool) -> bool {
        if self.held.due(now, force).is_none() {
            return false;
        }
        self.show_held();
        if let Some((x, y)) = self.tap_at.take() {
            self.tapped = self.activate(st, x, y).or(self.tapped.take());
        }
        true
    }

    /// The loop's turn for a quick tap in the list: acted on once its flash is over.
    pub fn flashed(&mut self, st: &Status) -> bool {
        self.act_on_tap(st, Instant::now(), false)
    }

    /// Row `i` of part `n` ends in a switch that answers a touch: its knob is what is held.
    fn switch_row(&self, st: &Status, n: usize, i: usize) -> bool {
        matches!(self.parts(st).get(n), Some(Part::Rows { rows, .. }) if rows.get(i).is_some_and(|(r, act)| matches!(r.trail, Trail::Switch(_)) && !r.disabled && *act != Act::None))
    }

    /// A page over the first: it can be drawn back from the left edge (nothing is asked).
    pub fn deep(&self) -> bool {
        self.stack.len() > 1 && self.dialog.is_none() && self.closing.is_none()
    }

    /// The finger that is down now draws the page back: nothing it touched is pressed.
    pub fn cancel_touch(&mut self) {
        self.pressed = None;
        self.knob = None;
        self.held.cancel();
        self.tap_at = None;
        self.down = None;
        self.back_pressed = false;
        self.adding_pressed = false;
        // the page the finger now carries was drawn with its keys at rest (`draw_unpressed`):
        // they are at rest, not springing up again when the page is drawn anew
        self.presses.clear();
    }

    /// Draw the page in view as it will look once a drag from the edge takes the press away
    /// (drawn on the touch-down in the strip, before the finger has moved).
    pub fn draw_unpressed(&mut self, cv: &mut Canvas, st: &Status, old: &Fonts) {
        let kept = (self.pressed.take(), self.knob.take(), std::mem::take(&mut self.back_pressed), std::mem::take(&mut self.adding_pressed));
        self.draw(cv, st, old);
        (self.pressed, self.knob, self.back_pressed, self.adding_pressed) = kept;
    }

    /// Draw the page under the one in view, as it stands (for the drag back from the edge).
    pub fn draw_under(&mut self, cv: &mut Canvas, st: &Status, old: &Fonts) {
        if let Some(top) = self.stack.pop() {
            // (a press on the page in view is no press on the page under it)
            self.draw_unpressed(cv, st, old);
            self.stack.push(top);
        }
    }

    /// The page in view is Phone Link or Mobile data: its states change by the second.
    pub fn on_link(&self) -> bool {
        matches!(self.page(), Page::Link | Page::Cellular | Page::Apn | Page::NetTest)
    }

    /// Privacy is open (in view or under the page in view): who was allowed what is read.
    pub fn on_privacy(&self) -> bool {
        self.stack.iter().any(|(p, _)| *p == Page::Privacy)
    }

    /// A search on the first page that found nothing: the list offers the agent, and a key at
    /// the foot says it too (Settings has no key of its own there).
    fn adding(&self, st: &Status) -> bool {
        self.page() == Page::Root && matches!(self.parts(st).as_slice(), [Part::Offer])
    }

    /// The key at the foot stands on this page: in Studio always on the first page (settings.js:
    /// "always there: the agent writes the setting you ask for"), else when a search found
    /// nothing.
    fn has_foot(&self, st: &Status) -> bool {
        if studio::on() {
            self.page() == Page::Root
        } else {
            self.adding(st)
        }
    }

    /// The key at the foot, "Add a setting": the rule of every key at the foot, a module high
    /// at rest, a control high and 8 above the keyboard while it is up. Its top and height.
    fn add_key(&self) -> (f32, f32) {
        let up = self.kb_up();
        let h = if studio::on() { studio::KEY_H } else { violet::keyboard::key_height(fp::look().key, up) };
        (H - violet::keyboard::HEIGHT * up - violet::keyboard::foot(up) - h, h)
    }

    /// The window the page's list scrolls in, and how far it scrolls at most.
    fn range(&self, st: &Status) -> (f32, f32) {
        let (top, bottom) = self.window(st);
        let list = self.parts(st);
        let (_, height) = self.place(&list);
        (bottom - top, (height - (bottom - top)).max(0.0))
    }

    pub fn reset(&mut self) {
        self.search.clear();
        self.typing = false;
        self.pressed = None;
        self.knob = None;
        self.held.cancel();
        self.tap_at = None;
        self.down = None;
        self.adding_pressed = false;
        // (the menu is seen anew: a key held as it went is at rest)
        self.presses.clear();
        self.dialog = None;
        // a dialog still falling away: what it was answered with is done all the same
        if let Some((_, then)) = self.closing.take() {
            self.answered = then.or(self.answered.take());
        }
    }

    /// Open a page by its name, for the tests that draw the reference's scenes.
    #[cfg(test)]
    pub fn open(&mut self, name: &str) {
        if let Some(at) = PAGES.into_iter().find(|p| format!("{p:?}").eq_ignore_ascii_case(name)) {
            self.stack.push((at, 0.0));
        }
    }

    /// (9 Dec, item 38) How much of its pressed tone a key of the menu shows now (`Presses::tone`).
    fn tone(&self, key: PressKey, held: bool) -> f32 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (key, "tone").hash(&mut h);
        self.presses.tone(h.finish(), held)
    }

    /// How far a key of the menu stands down now, held or not (on the spring `press`).
    fn travel(&self, key: PressKey, held: bool) -> f32 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        key.hash(&mut h);
        self.presses.travel(h.finish(), held)
    }

    /// Only the offer's film has a new frame: nothing else moves, is typed or blinks (the
    /// keyboard may stand open and still: the search that found nothing is usually still being
    /// typed).
    pub fn film_only(&self) -> bool {
        self.film_alone && self.offer.borrow().changed() && !self.animating()
    }

    /// perf-8: the rows the offer's film stands in, when its next frame is all there is to draw
    /// (`film_only`, and no dialog or notice over the page): the film square at the screen's
    /// width, inside the list's window, empty when it is out of sight. The frame is then drawn
    /// in these rows alone and only they are shown, 64 rows twelve times a second instead of
    /// the whole screen. None: draw the whole screen.
    pub fn film_rows(&self, st: &Status) -> Option<violet::Rect> {
        if !self.film_only() || self.dialog.is_some() || self.closing.is_some() || self.notice.is_some() || !self.adding(st) {
            return None;
        }
        let (top, bottom) = self.window(st);
        // (the bar is the list's one part, at its top: `adding`)
        let film = parts::offer_film(layout::MARGIN, top - fp::snap(self.scroll()));
        let rows = |y0: i32, y1: i32| violet::Rect::new(0, y0, violet::W as i32, y1);
        Some(rows(film.y0, film.y1).intersect(rows(fp::px(top), fp::px(bottom))))
    }

    pub fn animating(&self) -> bool {
        self.presses.moving()
            || self.moving.borrow().values().any(Motion::moving)
            || self.keys.moving()
            || self.list.moving()
            || self.dialog.as_ref().is_some_and(|(d, _)| d.moving())
            || self.closing.is_some()
            || self.notice.as_ref().is_some_and(Notice::moving)
            || (not_built(self.page()).is_some() && !fp::look().settings.is("reduce", "on"))
    }

    /// (9 Dec, Studio) Milliseconds since the page of what is not built yet in view was opened.
    fn unbuilt_ms(&self) -> f64 {
        let page = self.page();
        let at = match self.unbuilt.get() {
            Some((p, at)) if p == page => at,
            _ => {
                let now = Instant::now();
                self.unbuilt.set(Some((page, now)));
                now
            }
        };
        at.elapsed().as_secs_f64() * 1000.0
    }

    /// (9 Dec, Studio, settings.js `notBuilt` over `.st-ask`) Under the page's name and its back
    /// key: the picture (96, drawing itself) in the middle between the page's top and the line,
    /// the line in the tile's grey, and Build with Violet (the agent's ring) 8 in, 24 over the
    /// foot, as the page of an application not built yet has them.
    fn draw_not_built(&self, cv: &mut Canvas, f: &Typography, picture: &str) {
        let ms = self.unbuilt_ms();
        let frame = fp::film_frame_with(picture, ms, false, 0.0);
        let (tops, line_top, _) = ask::ask_layout(1);
        let middle = ((studio::PAGE_TOP + line_top) / 2.0).round();
        let ink = violet::faceplate::studio::INK;
        fp::picture(cv, picture, frame, 132.0, middle - 48.0, 96.0, (fp::Hold::Grid, fp::Hold::Grid), ink, None);
        let st = violet::faceplate::studio::text_style();
        f.label_mid(cv, st, "Say what it should do; Violet builds it.", 8.0, 352.0, line_top, violet::faceplate::studio::TILE_INK);
        let t = if fp::look().settings.is("reduce", "on") { 0.0 } else { ms / 1000.0 };
        ask::ring_key(cv, f, tops[0], self.pressed == Some((0, 0)), t);
    }

    /// The keyboard's own time: delete repeats while held, the letter above the finger goes.
    /// True when the screen needs drawing; `wait` says how long it may sleep at most.
    pub fn tick(&mut self) -> bool {
        // the instant of the frame to be drawn, on the panel's grid (diag-perf M1)
        let now = violet::frame::time();
        // a finger that has stayed still in the list: what it came down on shows its press now
        // (by the clock the touch was stamped on, which the loop's wake (`wait`) is set by)
        let held = match self.held.step(Instant::now()) {
            Some(touch) => {
                self.show_held();
                if matches!(touch, Touch::Row(_, _, true)) {
                    fp::feel::haptic("press");
                }
                true
            }
            None => false,
        };
        // a notice comes and goes on the glide; while it stands nothing is drawn for it
        let mut noticed = self.notice.as_mut().is_some_and(|n| n.step(now));
        if self.notice.as_ref().is_some_and(Notice::gone) {
            self.notice = None;
            noticed = true;
        }
        // a dialog that has fallen away: what its answer asks for is done now
        if self.closing.as_ref().is_some_and(|(d, _)| d.gone()) {
            if let Some((_, then)) = self.closing.take() {
                self.answered = then;
            }
            noticed = true;
        }
        // a busy lamp steps twice a second: one frame then, none between
        let blinked = self.blinking.get() && blink_lit() != self.blink_drawn.get();
        // the offer's film: a frame when it steps, 12 a second, not every frame (perf-8)
        let filmed = self.offer.borrow().changed();
        let thrown = self.list.moving();
        if thrown {
            self.list.step(now);
            let at = self.list.offset();
            if let Some(page) = self.stack.last_mut() {
                page.1 = at;
            }
        }
        let rising = self.keys.moving();
        if rising {
            self.keys.advance(now);
        }
        let (typed, redraw) = if self.typing {
            let (keys, redraw) = self.keys.tick();
            let typed = !keys.is_empty();
            for key in keys {
                self.key(key);
            }
            (typed, redraw)
        } else {
            (false, false)
        };
        let others = typed || redraw || rising || blinked || noticed || thrown || held;
        self.film_alone = filmed && !others;
        others || filmed
    }

    pub fn wait(&self) -> Option<std::time::Duration> {
        let keys = self.keys.next_tick().filter(|_| self.typing).map(|at| at.saturating_duration_since(Instant::now()));
        let blink = self.blinking.get().then(blink_due);
        let notice = self.notice.as_ref().and_then(|n| n.due(Instant::now()));
        // the offer's film, when it steps (perf-8)
        let film = self.offer.borrow().next_change();
        // a press held back in the list, shown when the finger has stayed still; a quick tap,
        // acted on when its flash is over
        let held = self.held.wait(Instant::now());
        [keys, blink, notice, film, held].into_iter().flatten().min()
    }

    /// True once after a page was opened, false once after one was left.
    pub fn take_slide(&mut self) -> Option<bool> {
        self.slide.take()
    }

    fn page(&self) -> Page {
        self.stack.last().map_or(Page::Root, |(p, _)| *p)
    }

    fn scroll(&self) -> f32 {
        self.stack.last().map_or(0.0, |(_, s)| *s)
    }

    /// Where the window of rows begins and ends.
    fn window(&self, st: &Status) -> (f32, f32) {
        let (top, foot) = self.bare_window();
        if self.has_foot(st) {
            return (top, self.add_key().0 - if studio::on() { studio::FADE_GAP } else { layout::SEAM });
        }
        (top, foot)
    }

    /// Where what scrolls can be seen and touched from: the window's top, or in Studio on the
    /// first page the band's foot (os/studio.js `head`: the name and the search field are the
    /// top of the page and scroll with it, "so the page reads top to bottom as one thing").
    fn reach(&self, st: &Status) -> f32 {
        // (9 Dec, night, the owner: "content should scroll past the edge of the phone ... as in the Store
        // and Missions") in Studio every page's rows run on up under the band; a page's name scrolls
        // with them and its back key floats over them
        if studio::on() {
            // (from the screen's top: the slight edge, head_edge, fades what passes under the band, as
            // the Store's and Missions' do)
            0.0
        } else {
            self.window(st).0
        }
    }

    fn bare_window(&self) -> (f32, f32) {
        let root = self.page() == Page::Root;
        // the head (Round 23): the title, 8, the search field, 16; on a page the title, 16
        // (Studio: the name, the field, 24; on a page the name, 32)
        let top = if !studio::on() {
            parts::head_foot(!root, if root { size::CONTROL_MD } else { 0.0 })
        } else if root {
            studio::ROOT_TOP
        } else {
            studio::PAGE_TOP
        };
        // (Studio: a page's window ends 16 above the bottom edge, what scrolls fading out over
        // its last 40)
        let rest = if studio::on() { H - studio::PAGE_FOOT } else { H - fp::tokens::device::HANDSET.safe_bottom };
        let foot = rest + (violet::keyboard::TOP as f32 / fp::SCALE - rest) * self.kb_up();
        (top, foot)
    }

    fn parts(&self, st: &Status) -> Vec<Part> {
        let query = self.search.trim().to_lowercase();
        if self.page() == Page::Root && !query.is_empty() {
            let rows: Vec<(Row, Act)> = names(st)
                .into_iter()
                .filter(|(name, _)| name.to_lowercase().contains(&query))
                .take(12)
                .map(|(name, at)| {
                    if name == "Fingerprint" {
                        (Row::new(name).value(title(at).to_string()).trail(Trail::Chevron), Act::System(Section::Fingerprint))
                    } else {
                        let value = if name == title(at) { String::new() } else { title(at).to_string() };
                        (Row::new(name).value(value).trail(Trail::Chevron), Act::Open(at))
                    }
                })
                .collect();
            return if rows.is_empty() { vec![Part::Offer] } else { vec![self::rows(None, rows)] };
        }
        page(self.page(), st)
    }

    fn height(&self, part: &Part) -> f32 {
        let f = &self.fonts;
        let labelled = |inner: f32| parts::caption_style().line + LABEL_GAP + inner;
        if studio::on() {
            match part {
                Part::Rows { label, rows, .. } => {
                    let rows: Vec<Row> = rows.iter().map(|(r, _)| r.clone()).collect();
                    return studio::list_height(f, label.is_some(), &rows);
                }
                // (9 Dec) a choice's or a bar's name stands as a list's name, its note 28 in
                Part::Seg { caption, .. } => return studio::label_height() + studio::SEG_H + caption.map_or(0.0, |c| LABEL_GAP + studio::note_height(f, c)),
                Part::Choice { caption, .. } => return studio::label_height() + studio::SEG_H + LABEL_GAP + studio::note_height(f, caption),
                Part::Spacing { .. } => return studio::label_height() + SLIDER_H,
                Part::Code { .. } => return studio::label_height() + studio::ROW,
                Part::Empty(_) => return studio::LINE,
                Part::Note(text) => return studio::note_height(f, text),
                Part::Readout { .. } => return studio::FIGURE_H,
                Part::Slider { .. } => return SLIDER_H,
                Part::Themes { .. } => return studio::label_height() + THEMES.len() as f32 * (studio::ROW + studio::seam()) - studio::seam(),
                Part::Key { .. } => return studio::KEY_H,
                Part::Offer => return studio::OFFER_H,
                Part::Figure { .. } => return studio::FIGURE_H,
                Part::Quiet { .. } => return studio::label_height() + studio::LINE,
                _ => {}
            }
        }
        match part {
            Part::Spacing { .. } => labelled(studio::BAR_H),
            Part::Rows { label, rows, .. } => {
                let rows: Vec<Row> = rows.iter().map(|(r, _)| r.clone()).collect();
                label.map_or(0.0, |_| fp::t().caption.line + LABEL_GAP) + parts::list_height(f, &rows, FULL)
            }
            Part::Code { .. } => labelled(code_height()),
            Part::Readout { big, bar, tag, .. } => {
                let style = if *big == Big::Xl { fp::t().readout_xl } else { fp::t().readout_lg };
                style.line + space::S4 + parts::caption_style().line + bar.map_or(0.0, |_| layout::STACK_MD + BAR) + tag.map_or(0.0, |_| space::S12 + TAG)
            }
            Part::Empty(_) => fp::t().readout_sm.line,
            Part::Figure { .. } => fp::t().readout_xl.line + space::S4 + parts::caption_style().line,
            Part::Quiet { line, .. } => labelled(parts::note_height(f, line, FULL)),
            Part::Key { .. } => fp::look().key,
            Part::Seg { caption, .. } => labelled(size::CONTROL_MD) + caption.map_or(0.0, |c| LABEL_GAP + parts::note_height(f, c, FULL)),
            Part::Choice { caption, .. } => labelled(size::CONTROL_MD) + LABEL_GAP + parts::note_height(f, caption, FULL),
            Part::Ramp { .. } => labelled(2.0 * ramp_cell() + layout::SEAM),
            Part::Presets { .. } => {
                let count = fp::look().settings.presets().len();
                let rows = count.div_ceil(CHIP_COLS) as f32;
                labelled(rows * (chip_size().1 + space::S8 + fp::t().caption.line) + (rows - 1.0) * space::S16)
            }
            Part::Themes { .. } => labelled(THEMES.len() as f32 * fp::look().row),
            Part::Slider { .. } => size::CONTROL_LG,
            Part::Note(text) => parts::note_height(f, text, FULL),
            Part::Offer => parts::offer_height(),
        }
    }

    /// The top of every part, in the page's own coordinates, and the page's whole height.
    fn place(&self, list: &[Part]) -> (Vec<f32>, f32) {
        let mut tops = Vec::with_capacity(list.len());
        let mut y = 0.0;
        for (i, part) in list.iter().enumerate() {
            if i > 0 {
                y += GAP;
            }
            tops.push(y);
            y += self.height(part);
        }
        (tops, y + space::S32)
    }

    /// Row `i` of part `n` as it is drawn now: its switch glides to where its setting stands,
    /// and its knob, held, stretches toward its travel on the spring `press` (switch.js).
    fn drawn_row(&self, n: usize, i: usize, r: &Row, act: &Act) -> Row {
        let mut row = self.gliding(r, act);
        if matches!(row.trail, Trail::Switch(_)) {
            let held = self.knob == Some((n, i));
            row.held = self.travel(PressKey::Knob(self.page(), n, i), held) / fp::tokens::press::TRAVEL;
        }
        row
    }

    /// A row as it is drawn now: its switch glides to where its setting stands.
    fn gliding(&self, r: &Row, act: &Act) -> Row {
        let s = &fp::look().settings;
        match act {
            Act::Shield(to) => r.clone().trail(Trail::Switch(self.seg_at("shield", !*to as usize))),
            Act::Switch { key, on, .. } => r.clone().trail(Trail::Switch(self.seg_at(key, s.is(key, on) as usize))),
            Act::ScreenAccess(to) => r.clone().trail(Trail::Switch(self.seg_at("screenAccess", !*to as usize))),
            Act::Usb(to) => r.clone().trail(Trail::Switch(self.seg_at("usbAccess", !*to as usize))),
            Act::Relay(to) => r.clone().trail(Trail::Switch(self.seg_at("relay", !*to as usize))),
            Act::Cellular(to) => r.clone().trail(Trail::Switch(self.seg_at("cellular", !*to as usize))),
            Act::May(k, to) => r.clone().trail(Trail::Switch(self.seg_at(MAY_KEYS[*k], !*to as usize))),
            _ => r.clone(),
        }
    }

    fn seg_at(&self, key: &'static str, chosen: usize) -> f32 {
        let mut moving = self.moving.borrow_mut();
        let m = moving.entry(key).or_insert_with(|| Motion::at(chosen as f32));
        m.aim(chosen as f32);
        m.advance(violet::frame::time(), &spring::SNAP, 0.002);
        m.value
    }

    pub fn draw(&self, cv: &mut Canvas, st: &Status, old: &Fonts) {
        let f = &self.fonts;
        let look = fp::look();
        let s = &look.settings;
        if self.pressed.is_none() && self.knob.is_none() && !self.back_pressed && !self.adding_pressed {
            // a key let go on a page that has gone (its back key, a large key) comes back there
            // too, so it is not still down when that page is seen again
            self.presses.let_go();
        }
        parts::ground(cv);
        let root = self.page() == Page::Root;
        let studio = studio::on();
        if studio {
            // (8 Dec) Studio: the name small and centred, the grey back key, the search field
            // with its magnifier
            // (the back key is drawn over the rows, after them; the name scrolls with them)
        } else {
            if !root {
                parts::back_moving(cv, self.back_pressed, self.travel(PressKey::Back(self.page()), self.back_pressed));
            }
            parts::title(cv, f, &heading(self.page(), st), !root);
            if root {
                parts::search(cv, f, layout::MARGIN, parts::head_follows(false), FULL, "Search settings", &self.search, self.typing);
            }
        }
        let mut blinking = false;
        let (top, bottom) = self.window(st);
        let x = layout::MARGIN;
        let list = self.parts(st);
        let (tops, _) = self.place(&list);
        let clip = cv.clip();
        let reach = self.reach(st);
        // (9 Dec, evening, the scroll edge: faceplate 3b48da0) in Studio what scrolls runs on under
        // the key at the foot to the screen's bottom edge (never under the keyboard)
        let low = if studio && self.kb_up() <= 0.0 { H } else { bottom };
        cv.set_clip(clip.intersect(fp::bounds(x, reach, FULL, low - reach)));
        // the list stands at its offset on whole device pixels, its words moved with it
        // (diag-look: they stepped a logical pixel at a time against their boxes)
        let off = fp::snap(self.scroll());
        cv.shifted(-fp::px(off), |cv| {
        if studio && root {
            studio::root_head(cv, f, &self.search, self.typing, -off);
        }
        if studio && !root {
            studio::name(cv, f, &heading(self.page(), st), false);
        }
        for (n, (part, at)) in list.iter().zip(&tops).enumerate() {
            let y = top + at - off;
            if y > low || y + self.height(part) < reach {
                if matches!(part, Part::Offer) {
                    // (out of sight its film's frame counts as drawn: it asks for no frames)
                    let mut clock = self.offer.borrow_mut();
                    clock.track(Some(self.search.trim()));
                    clock.frame();
                }
                continue;
            }
            match part {
                Part::Rows { label, rows, lamps } if studio => {
                    let rows: Vec<Row> = rows.iter().enumerate().map(|(i, (r, act))| self.drawn_row(n, i, r, act)).collect();
                    // (9 Dec, item 38) a row takes its pressed grey at once and fades back once let go
                    let page = self.page();
                    let tops = studio::list_toned(cv, f, y, *label, &rows, |i| self.tone(PressKey::Row(page, n, i), self.pressed == Some((n, i))));
                    for (i, lamp) in lamps.iter().enumerate() {
                        row_lamp(cv, x, FULL, tops[i], studio::row_height(f, &rows[i]), *lamp);
                        blinking |= *lamp == Lamp::Busy;
                    }
                }
                Part::Rows { label, rows, lamps } => {
                    let mut y = y;
                    if let Some(label) = label {
                        f.label(cv, fp::t().caption, label, x + layout::PAD, y, fp::g().ink_2);
                        y += fp::t().caption.line + LABEL_GAP;
                    }
                    // a switch glides to where its setting now stands
                    let rows: Vec<Row> = rows.iter().enumerate().map(|(i, (r, act))| fit_value(f, self.drawn_row(n, i, r, act))).collect();
                    let row_tops = parts::list(cv, f, x, y, FULL, &rows, self.pressed.filter(|(p, _)| *p == n).map(|(_, r)| r));
                    for (i, lamp) in lamps.iter().enumerate() {
                        row_lamp(cv, x, FULL, row_tops[i], row_tops[i + 1] - row_tops[i], *lamp);
                        blinking |= *lamp == Lamp::Busy;
                    }
                }
                // (9 Dec) in Studio the pairing code is a row (64, corner 23) under its name, 26 in
                Part::Code { label, code } if studio => {
                    let y = studio::part_name(cv, f, label, y);
                    violet::faceplate::studio::tile(cv, studio::X, y, studio::W, studio::ROW, fp::b().key);
                    let style = fp::t().title;
                    let mut gx = studio::X + 26.0;
                    let groups: Vec<String> = code.as_bytes().chunks(4).map(|g| String::from_utf8_lossy(g).into_owned()).collect();
                    let groups = if groups.len() == 3 { groups } else { vec!["\u{2014}".to_string()] };
                    for group in groups {
                        f.label(cv, style, &group, gx, y + (studio::ROW - style.line) / 2.0, fp::b().ink_1);
                        gx += f.width(style, &group) + space::S16;
                    }
                }
                Part::Code { label, code } => {
                    let y = y + parts::note(cv, f, label, x, y, FULL) + LABEL_GAP;
                    let bx = fp::b();
                    fp::plate(cv, fp::bounds(x, y, FULL, code_height()), bx.key);
                    let style = fp::t().title;
                    let mut gx = x + layout::PAD_LG;
                    let groups: Vec<String> = code.as_bytes().chunks(4).map(|g| String::from_utf8_lossy(g).into_owned()).collect();
                    let groups = if groups.len() == 3 { groups } else { vec!["\u{2014}".to_string()] };
                    for group in groups {
                        f.label(cv, style, &group, gx, y + layout::PAD, bx.ink_1);
                        gx += f.width(style, &group) + space::S16;
                    }
                }
                // (9 Dec) in Studio a page's readout is its one figure, centred (faceplate st-cellfig):
                // Battery, Power, Date and time; no bar, no tag with a lamp
                Part::Readout { value, unit, caption, .. } if studio => studio::figure(cv, f, y, value, unit, caption),
                Part::Readout { big, value, muted, unit, caption, bar, tag } => {
                    let g = fp::g();
                    let style = if *big == Big::Xl { fp::t().readout_xl } else { fp::t().readout_lg };
                    let vx = x + layout::PAD;
                    f.label(cv, style, value, vx, y, if *muted { g.ink_3 } else { g.ink_1 });
                    if !unit.is_empty() {
                        // the unit shares the figure's baseline (as parts::slider sets it)
                        let body = fp::t().body;
                        let unit_top = y + (style.line - body.line) / 2.0 + (style.size - body.size) * 0.36;
                        f.label(cv, body, unit, vx + f.width(style, value) + space::S2, unit_top, g.ink_3);
                    }
                    let mut yy = y + style.line + space::S4;
                    f.label(cv, parts::caption_style(), &caption.to_lowercase(), vx, yy, g.ink_2);
                    yy += parts::caption_style().line;
                    let wide = FULL - 2.0 * layout::PAD;
                    if let Some(share) = bar {
                        yy += layout::STACK_MD;
                        let trough = fp::bounds(vx, yy, wide, BAR);
                        fp::inner(cv, trough, parts::well(false));
                        let c = cv.clip();
                        cv.set_clip(c.intersect(fp::bounds(vx, yy, wide * share.clamp(0.0, 1.0), BAR)));
                        fp::inner(cv, trough, fp::b().level);
                        cv.set_clip(c);
                    }
                    if let Some((lamp, word)) = tag {
                        yy += space::S12;
                        let micro = fp::t().micro;
                        let w = space::S8 + size::LAMP_SM + space::S4 + f.width(micro, word) + space::S8;
                        fp::inner(cv, fp::bounds(vx, yy, w, TAG), parts::well(false));
                        if let Some(tone) = lamp_tone(*lamp) {
                            parts::lamp(cv, vx + space::S8 + size::LAMP_SM / 2.0, yy + TAG / 2.0, size::LAMP_SM, tone);
                        }
                        f.label(cv, micro, word, vx + space::S8 + size::LAMP_SM + space::S4, yy + (TAG - micro.line) / 2.0, fp::b().ink_1);
                    }
                }
                // (9 Dec) in Studio a page with nothing to list says so in one soft line, 28 in
                Part::Empty(text) if studio => {
                    studio::note(cv, f, text, y);
                }
                Part::Empty(text) => {
                    f.label(cv, fp::t().readout_sm, text, x + layout::PAD, y, fp::g().ink_1);
                }
                Part::Figure { value, unit, say } if studio => studio::figure(cv, f, y, value, unit, say),
                Part::Figure { value, unit, say } => {
                    // (Faceplate: the readout's figure, its unit and its caption under it)
                    let g = fp::g();
                    let style = fp::t().readout_xl;
                    let vx = x + layout::PAD;
                    f.label(cv, style, value, vx, y, g.ink_1);
                    if !unit.is_empty() {
                        let body = fp::t().body;
                        let unit_top = y + (style.line - body.line) / 2.0 + (style.size - body.size) * 0.36;
                        f.label(cv, body, unit, vx + f.width(style, value) + space::S2, unit_top, g.ink_3);
                    }
                    f.label(cv, parts::caption_style(), say, vx, y + style.line + space::S4, g.ink_2);
                }
                Part::Quiet { label, line } if studio => studio::quiet(cv, f, y, label, line),
                Part::Quiet { label, line } => {
                    let y = y + parts::note(cv, f, label, x, y, FULL) + LABEL_GAP;
                    parts::note(cv, f, line, x, y, FULL);
                }
                Part::Key { word, glyph, tone, .. } => {
                    let held = self.pressed == Some((n, 0));
                    parts::large_key_moving(cv, f, (x, y, FULL, fp::look().key), word, glyph, *tone, held, self.travel(PressKey::Part(self.page(), n), held));
                }
                Part::Seg { key, label, options, caption } if studio => {
                    let chosen = options.iter().position(|o| *o == s.get(key)).unwrap_or(0);
                    let mut y = studio::part_name(cv, f, label, y);
                    studio::seg(cv, f, x, y, FULL, options, self.seg_at(key, chosen), chosen);
                    y += studio::SEG_H + LABEL_GAP;
                    if let Some(caption) = caption {
                        studio::note(cv, f, caption, y);
                    }
                }
                Part::Choice { id, label, options, chosen, caption } if studio => {
                    let mut y = studio::part_name(cv, f, label, y);
                    studio::seg(cv, f, x, y, FULL, options, self.seg_at(id, *chosen), *chosen);
                    y += studio::SEG_H + LABEL_GAP;
                    studio::note(cv, f, caption, y);
                }
                Part::Spacing { key, label, max } => {
                    let y = if studio { studio::part_name(cv, f, label, y) } else { y + parts::note(cv, f, label, x, y, FULL) + LABEL_GAP };
                    let value = s.get(key);
                    let (shown, shift) = self.bar_at(key, value.parse::<f32>().unwrap_or(0.0) / max);
                    if studio {
                        // (9 Dec) Studio's slider: held, it greys and grows; past an end, it stretches
                        violet::faceplate::studio::slider(cv, f, x, y, FULL, shown, &format!("{value}pt"), None, self.held_at(key), shift);
                    } else {
                        studio::bar(cv, f, x + shift, y, FULL, shown, value, "pt", None);
                    }
                }
                Part::Seg { key, label, options, caption } => {
                    let chosen = options.iter().position(|o| *o == s.get(key)).unwrap_or(0);
                    let mut y = y + parts::note(cv, f, label, x, y, FULL) + LABEL_GAP;
                    parts::segmented(cv, f, x, y, FULL, options, self.seg_at(key, chosen), chosen, false);
                    y += size::CONTROL_MD + LABEL_GAP;
                    if let Some(caption) = caption {
                        parts::note(cv, f, caption, x, y, FULL);
                    }
                }
                Part::Choice { id, label, options, chosen, caption } => {
                    let mut y = y + parts::note(cv, f, label, x, y, FULL) + LABEL_GAP;
                    draw_choice_segmented(cv, f, x, y, FULL, options, self.seg_at(id, *chosen), *chosen);
                    y += size::CONTROL_MD + LABEL_GAP;
                    parts::note(cv, f, caption, x, y, FULL);
                }
                Part::Ramp { key, label } => {
                    let y = y + parts::note(cv, f, label, x, y, FULL) + LABEL_GAP;
                    let chosen = if *key == "ground" { s.ground } else { s.boxes };
                    let cell = ramp_cell();
                    for i in 0..=RAMP.len() {
                        let (cx, cy) = (x + (i % RAMP_COLS) as f32 * (cell + layout::SEAM), y + (i / RAMP_COLS) as f32 * (cell + layout::SEAM));
                        // the first field is the theme's own; then one field a step
                        let (fill, ink) = match i {
                            0 => (look.ground.key, look.ground.ink_2),
                            i => (look.theme.stone[i - 1], look.theme.stone[if i > 7 { 0 } else { 11 }]),
                        };
                        let field = fp::bounds(cx, cy, cell, cell);
                        fp::inner(cv, field, fill);
                        outline(cv, field, look.corner.inner, look.ground.line);
                        if i == 0 {
                            f.label_mid(cv, fp::t().fine, "auto", cx, cx + cell, cy + (cell - fp::t().fine.line) / 2.0, ink);
                        }
                        if chosen == i.checked_sub(1) {
                            parts::lamp(cv, cx + cell / 2.0, cy + cell - space::S4 - space::S2, space::S4, ink);
                        }
                    }
                }
                Part::Presets { label } => {
                    let y = y + parts::note(cv, f, label, x, y, FULL) + LABEL_GAP;
                    let (w, h) = chip_size();
                    let presets = s.presets();
                    let worn = presets.iter().position(|p| s.wears(p));
                    for (i, p) in presets.iter().enumerate() {
                        let (cx, cy) = (
                            x + layout::PAD + (i % CHIP_COLS) as f32 * (w + layout::SEAM),
                            y + (i / CHIP_COLS) as f32 * (h + space::S8 + fp::t().caption.line + space::S16),
                        );
                        // a preset as a small picture of itself: its ground, and a box on it
                        let theme = p.theme.map_or(look.theme, |t| &THEMES[t]);
                        let dark = p.ground.map_or(look.dark && s.ground.is_none() || s.dark_appearance(), |g| look::is_dark(theme, g));
                        let roles = if dark { &theme.dark } else { &theme.light };
                        let chip = fp::bounds(cx, cy, w, h);
                        fp::tile(cv, chip, p.ground.map_or(roles.chassis, |g| theme.stone[g]));
                        outline(cv, chip, look.corner.plate, roles.line);
                        let (bw, bh) = (w * 0.54, h * 0.46);
                        fp::inner(cv, fp::bounds(cx + (w - bw) / 2.0, cy + (h - bh) / 2.0, bw, bh), p.boxes.map_or(roles.key, |b| theme.stone[b]));
                        let on = worn == Some(i);
                        let ink = if on { look.ground.ink_1 } else { look.ground.ink_2 };
                        let mut tx = cx + space::S4;
                        let ty = cy + h + space::S8;
                        if on {
                            parts::lamp(cv, tx + space::S2, ty + fp::t().caption.line / 2.0, space::S4, ink);
                            tx += space::S4 + space::S4;
                        }
                        f.label(cv, parts::caption_style(), &f.fit(parts::caption_style(), &p.name, w - (tx - cx)), tx, ty, ink);
                    }
                }
                Part::Themes { label } if studio => {
                    let y = studio::part_name(cv, f, label, y);
                    let rows: Vec<Row> = THEMES.iter().map(|t| Row::new(capital(t.name)).trail(Trail::Check(false))).collect();
                    let page = self.page();
                    let tops = studio::list_toned(cv, f, y, None, &rows, |i| self.tone(PressKey::Row(page, n, i), self.pressed == Some((n, i))));
                    for (i, theme) in THEMES.iter().enumerate() {
                        let roles = if look.dark { &theme.dark } else { &theme.light };
                        let row = studio::row_height(f, &rows[i]);
                        let right = studio::X + studio::W - 26.0;
                        if i == s.theme {
                            fp::icon(cv, "check", right - 20.0, tops[i] + (row - 20.0) / 2.0, 20.0, look.boxes.ink_1);
                        }
                        // (settings.js `themes` in Studio: five discs of 12, 2 apart, 12 before the check)
                        let swatches = [roles.chassis, roles.strong, roles.accent, roles.active, roles.fault];
                        let left = right - 20.0 - 12.0 - (swatches.len() as f32 * 14.0 - 2.0);
                        for (k, tone) in swatches.into_iter().enumerate() {
                            cv.circle((left + k as f32 * 14.0 + 6.0) * fp::SCALE, (tops[i] + row / 2.0) * fp::SCALE, 6.0 * fp::SCALE, tone);
                        }
                    }
                }
                Part::Themes { label } => {
                    let y = y + parts::note(cv, f, label, x, y, FULL) + LABEL_GAP;
                    let rows: Vec<Row> = THEMES.iter().map(|t| Row::new(capital(t.name)).trail(Trail::Check(false))).collect();
                    let tops = parts::list(cv, f, x, y, FULL, &rows, self.pressed.filter(|(p, _)| *p == n).map(|(_, r)| r));
                    for (i, theme) in THEMES.iter().enumerate() {
                        let roles = if look.dark { &theme.dark } else { &theme.light };
                        let row = look.row;
                        let right = x + FULL - layout::PAD_LG;
                        if i == s.theme {
                            fp::icon(cv, "check", right - size::ICON_SM, tops[i] + (row - size::ICON_SM) / 2.0, size::ICON_SM, look.boxes.ink_3);
                        }
                        let swatches = [roles.chassis, roles.strong, roles.accent, roles.active, roles.fault];
                        let left = right - size::ICON_SM - space::S12 - (swatches.len() as f32 * space::S12 + (swatches.len() - 1) as f32 * space::S2);
                        for (k, tone) in swatches.into_iter().enumerate() {
                            fp::inner(cv, fp::bounds(left + k as f32 * (space::S12 + space::S2), tops[i] + (row - space::S12) / 2.0, space::S12, space::S12), tone);
                        }
                    }
                }
                Part::Slider { key, glyph } => {
                    let share = slider_share(key, st);
                    let value = ((share * 100.0).round() as u32).to_string();
                    let (shown, shift) = self.bar_at(key, share);
                    if studio {
                        // (9 Dec) Studio's slider (fp::studio::slider): the picture in the fill's disc
                        violet::faceplate::studio::slider(cv, f, x, y, FULL, shown, &format!("{value}%"), Some(parts::following(glyph, shown)), self.held_at(key), shift);
                    } else {
                        parts::slider(cv, f, x + shift, y, FULL, shown, &value, "%", glyph);
                    }
                }
                Part::Note(text) if studio => {
                    studio::note(cv, f, text, y);
                }
                Part::Note(text) => {
                    parts::note(cv, f, text, x, y, FULL);
                }
                Part::Offer if studio => {
                    // (Studio: a tile with the agent's ring, still; no film asks for frames)
                    self.offer.borrow_mut().track(None);
                    studio::offer(cv, f, y, self.search.trim(), self.pressed == Some((n, 0)));
                }
                Part::Offer => {
                    let mut clock = self.offer.borrow_mut();
                    clock.track(Some(self.search.trim()));
                    parts::offer(cv, f, x, y, FULL, "Add", self.search.trim(), clock.frame(), false, self.pressed == Some((n, 0)));
                }
            }
        }
        });
        if studio || !list.iter().any(|p| matches!(p, Part::Offer)) {
            self.offer.borrow_mut().track(None);
        }
        cv.set_clip(clip);
        self.blinking.set(blinking);
        self.blink_drawn.set(blink_lit());
        if studio {
            // (9 Dec, evening) the ground comes in under the band or the name once the page is
            // scrolled, and over the last of what runs under the key at the foot; the key is always
            // there on the first page: the agent writes the setting you ask for
            let foot = self.has_foot(st).then(|| self.add_key().0);
            studio::edges(cv, reach, foot, off, self.range(st).1);
            if !root {
                let over = fp::studio::edges(off, self.range(st).1).0;
                studio::back_over(cv, self.back_pressed, self.travel(PressKey::Back(self.page()), self.back_pressed), over);
            }
            if self.has_foot(st) {
                let (ky, _) = self.add_key();
                let word = if self.adding(st) { format!("Add \u{201c}{}\u{201d}", self.search.trim()) } else { "Add a setting".into() };
                studio::foot_key(cv, f, ky, &word, self.tone(PressKey::Add, self.adding_pressed), 0.0);
            }
        } else {
            // round 27: what scrolls is cut by the window's round corners and nothing else (no
            // blurred edge inside an application)
            parts::round_window(cv, x, top, FULL, bottom - top);
        }
        if !studio && self.adding(st) {
            // the key at the foot says it too, over the keyboard while it is up
            let (ky, kh) = self.add_key();
            parts::large_key_moving(cv, f, (layout::MARGIN, ky, FULL, kh), "Add a setting", "plus", Tone::Accent, self.adding_pressed, self.travel(PressKey::Add, self.adding_pressed));
        }
        if let Some((_, picture)) = not_built(self.page()) {
            self.draw_not_built(cv, f, picture);
        }
        if self.typing || self.keys.moving() {
            self.keys.draw(cv, old)
        } else {
            fp::home_indicator(cv)
        }
        if let Some(d) = self.dialog.as_ref().map(|(d, _)| d).or(self.closing.as_ref().map(|(d, _)| d)) {
            d.draw(cv, f);
        }
        if let Some(n) = &self.notice {
            n.draw(cv, f);
        }
    }

    pub fn key(&mut self, key: Key) {
        if self.keys.emoji_search_input(key) { return; }
        if key == Key::Go {
            self.stop_typing()
        } else {
            self.keys.press(key, &mut self.search, 128);
        }
        if let Some(top) = self.stack.last_mut() {
            top.1 = 0.0;
        }
    }

    /// What is under a point of the window: the part, a row or field of it, and what it does.
    fn hit(&self, st: &Status, x: f32, y: f32) -> Option<(usize, usize, Act)> {
        if let Some((name, _)) = not_built(self.page()) {
            // (Studio) the page of what is not built yet: Build with Violet, 8 in across
            let key = ask::ask_layout(1).0[0];
            return ((8.0..352.0).contains(&x) && (key..key + ask::KEY_H).contains(&y)).then_some((0, 0, Act::BuildPart(name)));
        }
        let (top, bottom) = self.window(st);
        if y < self.reach(st) || y >= bottom || !(layout::MARGIN..layout::MARGIN + FULL).contains(&x) {
            return None;
        }
        let s = &fp::look().settings;
        let f = &self.fonts;
        let list = self.parts(st);
        let (tops, _) = self.place(&list);
        let cy = y - top + self.scroll();
        for (n, (part, at)) in list.iter().zip(&tops).enumerate() {
            if cy < *at || cy >= at + self.height(part) {
                continue;
            }
            let inner = cy - at;
            let under_label = inner - parts::caption_style().line - LABEL_GAP;
            let studio = studio::on();
            let seg_h = if studio { studio::SEG_H } else { size::CONTROL_MD };
            let segment = |count| if studio { studio::seg_at(x, layout::MARGIN, FULL, count) } else { parts::segment_at(x, layout::MARGIN, FULL, count) };
            return match part {
                Part::Rows { label, rows, .. } if studio => {
                    let plain: Vec<Row> = rows.iter().map(|(r, _)| r.clone()).collect();
                    let tops = studio::row_tops(f, 0.0, label.is_some(), &plain);
                    // (a touch in the seam under a row is that row's)
                    let i = tops[..rows.len()].iter().rposition(|t| inner >= *t)?;
                    let (_, act) = &rows[i];
                    (*act != Act::None).then(|| (n, i, act.clone()))
                }
                Part::Themes { .. } if studio => {
                    let i = (under_label / (fp::look().row + studio::seam())).max(0.0) as usize;
                    (under_label >= 0.0 && i < THEMES.len()).then(|| (n, i, Act::Set("theme", THEMES[i].name.into())))
                }
                Part::Rows { label, rows, .. } => {
                    let mut edge = label.map_or(0.0, |_| fp::t().caption.line + LABEL_GAP);
                    for (i, (row, act)) in rows.iter().enumerate() {
                        let h = row.height(f, FULL);
                        if inner >= edge && inner < edge + h {
                            return (*act != Act::None).then(|| (n, i, act.clone()));
                        }
                        edge += h;
                    }
                    None
                }
                Part::Seg { key, options, .. } => (0.0..seg_h).contains(&under_label).then(|| {
                    let i = segment(options.len());
                    (n, i, Act::Set(key, options[i].to_string()))
                }),
                Part::Choice { id, options, .. } => (0.0..seg_h).contains(&under_label).then(|| {
                    let i = if studio { segment(options.len()) } else { choice_segment_at(f, x, layout::MARGIN, FULL, options) };
                    (n, i, Act::Choose(id, i))
                }),
                Part::Ramp { key, .. } => {
                    let pitch = ramp_cell() + layout::SEAM;
                    let (col, row) = (((x - layout::MARGIN) / pitch) as usize, (under_label / pitch).max(0.0) as usize);
                    let i = row * RAMP_COLS + col.min(RAMP_COLS - 1);
                    (under_label >= 0.0 && i <= RAMP.len()).then(|| (n, i, Act::Set(key, if i == 0 { "theme".into() } else { RAMP[i - 1].into() })))
                }
                Part::Presets { .. } => {
                    let (w, h) = chip_size();
                    let col = ((x - layout::MARGIN - layout::PAD) / (w + layout::SEAM)).max(0.0) as usize;
                    let row = (under_label / (h + space::S8 + fp::t().caption.line + space::S16)).max(0.0) as usize;
                    let i = row * CHIP_COLS + col.min(CHIP_COLS - 1);
                    (under_label >= 0.0 && i < s.presets().len()).then_some((n, i, Act::UsePreset(i)))
                }
                Part::Themes { .. } => {
                    let i = (under_label / fp::look().row).max(0.0) as usize;
                    (under_label >= 0.0 && i < THEMES.len()).then(|| (n, i, Act::Set("theme", THEMES[i].name.into())))
                }
                Part::Offer => Some((n, 0, Act::Ask)),
                Part::Key { act, .. } => Some((n, 0, act.clone())),
                Part::Slider { .. } | Part::Spacing { .. } | Part::Note(_) | Part::Code { .. } | Part::Readout { .. } | Part::Empty(_) | Part::Figure { .. } | Part::Quiet { .. } => None,
            };
        }
        None
    }

    fn slider_under(&self, st: &Status, y: f32) -> Option<&'static str> {
        let (top, _) = self.window(st);
        let list = self.parts(st);
        let (tops, _) = self.place(&list);
        let cy = y - top + self.scroll();
        let label = parts::caption_style().line + LABEL_GAP;
        list.iter().zip(&tops).find_map(|(part, at)| match part {
            Part::Slider { key, .. } if cy >= *at && cy < at + if studio::on() { SLIDER_H } else { size::CONTROL_LG } => Some(*key),
            Part::Spacing { key, .. } if cy >= at + label && cy < at + label + if studio::on() { SLIDER_H } else { studio::BAR_H } => Some(*key),
            _ => None,
        })
    }

    /// Leave the page in view. False on the first page: there is nothing to go back to.
    pub fn back(&mut self) -> bool {
        if self.stack.len() > 1 {
            self.stack.pop();
            self.list.set(self.scroll());
            self.slide = Some(false);
            if self.page() == Page::Root {
                println!("settings: Menu");
            }
            return true;
        }
        false
    }

    pub fn touch(&mut self, st: &Status, kind: u16, x: i32, y: i32) -> Option<Action> {
        use violet::device::*;
        // a touch that begins on the keyboard is the keyboard's until it lifts
        if self.typing && (self.on_keys || (kind == TOUCH_DOWN && y >= violet::keyboard::TOP)) {
            self.on_keys = kind != TOUCH_UP;
            for key in self.keys.touch(kind, x, y, &self.search.clone()) {
                self.key(key);
            }
            return None;
        }
        let (x, y) = (x as f32 / fp::SCALE, y as f32 / fp::SCALE);
        // a dialog is answered before anything else is touched
        if let Some((dialog, action)) = self.dialog.as_mut() {
            // A scrolled delete row can sit directly under the confirmation.
            // Reject the entire second press even if its release comes later.
            if kind == TOUCH_DOWN && matches!(action, Action::Uninstall(_))
                && dialog.opened.elapsed() < std::time::Duration::from_millis(400)
                && dialog.key_at(&self.fonts, x, y) == Some(0)
            {
                dialog.pressed = None;
                return None;
            }
            let answer = dialog.touch(&self.fonts, kind, x, y)?;
            let (dialog, then) = self.dialog.take()?;
            // it falls away first; what the answer asks for is done once it has gone
            dialog.close();
            self.closing = Some((dialog, answer.then_some(then)));
            return None;
        }
        // (while it falls away the scrim is still there: nothing under it is touched)
        if self.closing.is_some() {
            return None;
        }
        if self.page() != Page::Root {
            self.back_pressed = match kind {
                TOUCH_DOWN => {
                    // the back key is square: felt as it goes down
                    let on = back_hit(x, y);
                    if on {
                        fp::feel::haptic("press");
                    }
                    on
                }
                TOUCH_MOVE => self.back_pressed && back_hit(x, y),
                _ => false,
            };
        }
        let (_, bottom) = self.window(st);
        // (in Studio the first page's name and search field scroll with its rows)
        let reach = self.reach(st);
        if kind == TOUCH_DOWN && self.has_foot(st) {
            // the key at the foot, "Add a setting": a key, never the list's
            let (ky, kh) = self.add_key();
            if (layout::MARGIN..layout::MARGIN + FULL).contains(&x) && y >= ky && y < ky + kh {
                self.adding_pressed = true;
                // "Add a setting" is an accent key: felt as it goes down
                fp::feel::haptic("press");
                self.down = Some(Down { x, y, dragged: false, slider: None, ox: None, caught: false, foot: true });
                return None;
            }
        }
        if kind == TOUCH_DOWN {
            // a quick tap still showing its press is acted on before this touch is taken
            self.act_on_tap(st, Instant::now(), true);
            let slider = if y >= reach { self.slider_under(st, y).map(|key| (key, slider_share(key, st))) } else { None };
            let (view, most) = self.range(st);
            self.list.resize(view, most);
            if !self.list.moving() {
                self.list.set(self.scroll());
            }
            // (on a bar too: a vertical move that starts there is the list's)
            let caught = y >= reach && self.list.down(y, fp::scroll::stamp(self.stamp, Instant::now()), Instant::now());
            self.down = Some(Down { x, y, dragged: false, slider: slider.filter(|_| !caught), ox: None, caught, foot: false });
            if caught {
                self.held.cancel();
                self.show_held();
                return None;
            }
            // (a choice, a switch: what changes is the choice itself, not the row; a row that
            // ends in a switch: its knob, held, stretches toward its travel)
            let touch = self.hit(st, x, y).and_then(|(n, i, act)| {
                if self.switch_row(st, n, i) {
                    return Some(Touch::Knob(n, i));
                }
                let choice = matches!(act, Act::Set(..) | Act::Switch { .. } | Act::UsePreset(_) | Act::City(_) | Act::Shield(_) | Act::ScreenAccess(_) | Act::Usb(_) | Act::Relay(_) | Act::Cellular(_) | Act::Meter(_) | Act::May(..) | Act::Choose(..) | Act::Grant(..) | Act::Roaming);
                // a strong or accent key is felt as its press shows (fp-button)
                let felt = matches!(self.parts(st).get(n), Some(Part::Key { tone: Tone::Strong | Tone::Accent, .. }));
                (!choice).then_some(Touch::Row(n, i, felt))
            });
            // (9 Dec, the iOS audit) everything here is in the list, and the finger may be the
            // start of a scroll: its press waits until it stays still or lifts (fp::scroll::Held)
            self.held.down(touch, true, Instant::now());
            self.show_held();
            // a bar changes nothing as the finger comes down: a drag moves it from where it
            // is, a tap sets it there (slider.js)
            if let Some((_, share)) = slider {
                self.notches.start(share);
            }
            return None;
        }
        let Some(down) = self.down.as_mut() else { return None };
        if down.foot {
            let away = (x - down.x).hypot(y - down.y) > fp::tokens::press::CANCEL_DISTANCE;
            if kind == TOUCH_MOVE {
                self.adding_pressed &= !away;
                return None;
            }
            if kind == TOUCH_UP {
                self.down = None;
                let (ky, kh) = self.add_key();
                let inside = (layout::MARGIN..layout::MARGIN + FULL).contains(&x) && y >= ky && y < ky + kh;
                if std::mem::take(&mut self.adding_pressed) && inside {
                    self.stop_typing();
                    if self.search.trim().is_empty() {
                        // (settings.js: nothing asked yet, the agent opens to be told)
                        let _ = fp::request_open("agent");
                    } else {
                        let _ = fp::ask_agent(&format!("Add a setting: {}", self.search.trim()));
                    }
                }
            }
            return None;
        }
        if let Some((key, start)) = down.slider {
            use fp::tokens::gesture::SLOP;
            let (dx, dy) = (x - down.x, y - down.y);
            if down.ox.is_none() && kind == TOUCH_MOVE {
                if dx.hypot(dy) <= SLOP {
                    return None;
                }
                if dy.abs() > dx.abs() {
                    // up or down: the list scrolls, the bar is let be
                    down.slider = None;
                    down.dragged = true;
                    if down.y >= reach {
                        self.list.moved(y, fp::scroll::stamp(self.stamp, Instant::now()));
                        let at = self.list.offset();
                        if let Some(page) = self.stack.last_mut() {
                            page.1 = at;
                        }
                    }
                    return None;
                }
                // the slop is taken out, so the bar does not jump as the drag starts
                down.ox = Some(dx.signum() * SLOP);
            }
            return match (kind, down.ox) {
                (TOUCH_MOVE, Some(ox)) => {
                    // the finger's travel over the bar's width; past an end it gives a little
                    let raw = start + (dx - ox) / FULL;
                    let over = if raw < 0.0 { raw } else if raw > 1.0 { raw - 1.0 } else { 0.0 };
                    // (9 Dec) Studio's slider stretches toward the pull (fp::studio::slider_stretch);
                    // the system's own bar gives a little at its ends, no more
                    self.shift(key).set(if studio::on() { violet::faceplate::studio::slider_stretch(over * FULL) } else { rubberband(over * FULL, FULL) / 10.0 });
                    self.set_share(key, raw.clamp(0.0, 1.0))
                }
                (TOUCH_UP, Some(_)) => {
                    self.down = None;
                    self.shift(key).to(0.0, 0.0);
                    None
                }
                (TOUCH_UP, None) => {
                    // a tap: the bar is set there, and its fill goes there on `snap`
                    self.down = None;
                    let _ = start;
                    self.set_share(key, ((x - layout::MARGIN) / FULL).clamp(0.0, 1.0))
                }
                _ => None,
            };
        }
        if kind == TOUCH_MOVE {
            // the system's slop (10) before the list takes the finger: half of it cancelled a
            // tap after about a millimetre of a thumb's natural roll
            if !down.dragged && (y - down.y).abs() > fp::tokens::gesture::SLOP {
                down.dragged = true;
            }
            if down.dragged {
                self.held.cancel();
                self.pressed = None;
                self.knob = None;
            }
            let (dragged, began) = (down.dragged, down.y);
            let _ = bottom;
            if dragged && began >= reach {
                self.list.moved(y, fp::scroll::stamp(self.stamp, Instant::now()));
                let at = self.list.offset();
                if let Some(page) = self.stack.last_mut() {
                    page.1 = at;
                }
            }
            return None;
        }
        if kind != TOUCH_UP {
            return None;
        }
        let down = self.down.take()?;
        if down.dragged && down.y >= reach {
            self.held.cancel();
            self.show_held();
            // let go: the list goes on, or springs back from past an end
            self.list.up(fp::scroll::stamp(self.stamp, Instant::now()), Instant::now());
            return None;
        }
        if down.caught || down.dragged || (x - down.x).abs() > fp::tokens::gesture::SLOP {
            self.held.cancel();
            self.show_held();
            return None;
        }
        let lift = self.held.lift(Instant::now());
        self.show_held();
        if let fp::scroll::Lift::Flash(touch) = lift {
            // a quick tap in the list: its press is shown now, for a flash, and the tap is
            // acted on once it has been seen (`flashed`), so a page that opens slides over it
            if matches!(touch, Touch::Row(_, _, true)) {
                fp::feel::haptic("press");
            }
            self.tap_at = Some((x, y));
            return None;
        }
        self.activate(st, x, y)
    }

    /// A tap that lifted at `x`, `y` (logical px) is acted on: the back key, the search
    /// field, or what the list has there.
    fn activate(&mut self, st: &Status, x: f32, y: f32) -> Option<Action> {
        let top = self.window(st).0;
        if self.page() != Page::Root && back_hit(x, y) {
            self.back();
            return None;
        }
        let on_search = if studio::on() { studio::search_hit(y + self.scroll()) } else { y >= top - layout::STACK_MD - size::CONTROL_MD && y < top - layout::STACK_MD };
        if self.page() == Page::Root && on_search {
            let clear = if studio::on() { studio::clear_hit(x) } else { parts::search_clear_hit(x, layout::MARGIN, FULL) };
            if !self.search.is_empty() && clear {
                self.search.clear();
            }
            if !self.typing {
                // the keyboard rises from the bottom edge
                if !self.keys.moving() {
                    self.keys = Keyboard::with_action("search");
                }
                self.keys.show();
            }
            self.typing = true;
            return None;
        }
        let (n, i, act) = self.hit(st, x, y)?;
        self.stop_typing();
        if let Some(feel) = self.tap_feel(st, n, i, &act) {
            fp::feel::haptic(feel);
        }
        match act {
            Act::None => None,
            Act::Ask => {
                let _ = fp::ask_agent(&format!("Add a setting: {}", self.search.trim()));
                None
            }
            Act::Open(page) => {
                self.search.clear();
                self.stack.push((page, 0.0));
                self.list.set(0.0);
                self.slide = Some(true);
                self.keys_go_with_the_page();
                match page {
                    Page::Time => println!("settings: Time"),
                    Page::Apps => println!("settings: AgentApps"),
                    _ => {}
                }
                // (the connection test runs when its page opens; Privacy reads who was allowed what)
                match page {
                    Page::NetTest => Some(Action::NetTest),
                    Page::Privacy => Some(Action::App),
                    _ => None,
                }
            }
            Act::System(section) => {
                self.keys_go_with_the_page();
                Some(Action::System(section))
            }
            Act::Switch { key, on, off } => {
                look::set(key, if fp::look().settings.is(key, on) { off } else { on });
                None
            }
            Act::Set(key, value) => {
                if !(key == "look" && value == "your own") {
                    look::set(key, &value);
                }
                None
            }
            Act::UsePreset(i) => {
                if let Some(preset) = fp::look().settings.presets().get(i) {
                    look::use_preset(preset);
                }
                None
            }
            Act::SavePreset => {
                look::save_preset();
                None
            }
            Act::DropPreset(name) => {
                look::drop_preset(&name);
                None
            }
            Act::OpenAgent => Some(Action::OpenAgent),
            Act::VpnOpen => Some(Action::VpnOpen),
            Act::VpnStop => {
                self.dialog = Some((Dialog::new("Disconnect WireGuard?", "New network traffic will use the ordinary internet route.", "Disconnect", Tone::Fault), Action::VpnStop));
                None
            }
            Act::AskUnpairAgent => {
                self.dialog = Some((Dialog::new(
                    "Unpair this Mac?",
                    "This Mac will lose access to your Violet. Your apps and files stay on the phone. You can pair again with a new code.",
                    "Unpair", Tone::Fault,
                ), Action::UnpairAgent));
                None
            }
            Act::Shield(on) => Some(Action::Shield(on)),
            Act::Relay(on) => Some(Action::Relay(on)),
            Act::Meter(on) => Some(Action::Meter(on)),
            Act::Cellular(on) => Some(Action::Cellular(on)),
            Act::ScreenAccess(on) => Some(Action::ScreenAccess(on)),
            Act::Usb(on) => Some(Action::Usb(on)),
            Act::NewCode => Some(Action::NewCode),
            Act::City(i) => Some(Action::City(i)),
            Act::Passcode(kind) => Some(Action::Passcode(kind)),
            Act::RestoreHome(i) => st.installed.get(i).map(|a| Action::RestoreHome(a.name.clone())),
            Act::AskDelete(i) => {
                let a = st.installed.get(i)?;
                let ask = Dialog::new(format!("Delete {}?", a.title), format!("This deletes the app and its saved data from this phone. {} will be freed.", kb(a.bytes)), "Delete", Tone::Fault);
                self.dialog = Some((ask, Action::Uninstall(vec![a.name.clone()])));
                None
            }
            Act::AskDeleteAll => {
                let all: Vec<String> = st.installed.iter().map(|a| a.name.clone()).collect();
                let ask = Dialog::new(format!("Delete all {} applications?", all.len()), "They cannot be brought back.", "Delete all", Tone::Fault);
                self.dialog = Some((ask, Action::Uninstall(all)));
                None
            }
            Act::AskPowerOff => {
                // handset.js `poweroff`: the same sheet the held power key brings (Home's; to
                // power off is to slide). A system that cannot bring it yet answers otherwise,
                // and the row asks as every irreversible step does.
                if !power_sheet() {
                    self.dialog = Some((Dialog::new("Power off?", "", "Power off", Tone::Fault), Action::PowerOff));
                }
                None
            }
            Act::Build => {
                let _ = fp::ask_agent("Build an application");
                None
            }
            Act::BuildPart(name) => {
                let _ = fp::ask_agent(&format!("Build {name} for this phone"));
                None
            }
            Act::OpenApp(i) => {
                let a = st.installed.get(i)?;
                self.app = Some(a.name.clone());
                // its switches stand where this application's answers are, not the last one's
                self.moving.borrow_mut().retain(|k, _| !k.starts_with("may:"));
                self.stack.push((Page::App, 0.0));
                self.list.set(0.0);
                self.slide = Some(true);
                Some(Action::App)
            }
            Act::May(k, allow) => Some(Action::May(self.app()?, pages::MAY[k].0, allow)),
            Act::Choose("shieldMode", i) => Some(Action::ShieldMode(i)),
            Act::Choose("apnPreset", i) => Some(Action::CellularApnPreset(i)),
            Act::Choose("ipFamily", i) => Some(Action::CellularIpFamily(i)),
            Act::Choose(..) => None,
            Act::Release(name) => Some(Action::Release(name)),
            Act::Lock => Some(Action::Lock),
            Act::Flight => {
                self.tell("Flight mode", "Not on this phone yet");
                None
            }
            Act::Roaming => {
                self.tell("Roaming", "The phone cannot keep the data at home yet");
                None
            }
            Act::Retest => Some(Action::NetTest),
            Act::Grant(name, cap, allow) => Some(Action::Consent(name, cap, allow)),
            Act::Respace => {
                for (key, value) in [("seam", "4"), ("homeGap", "4"), ("homePad", "12")] {
                    look::set(key, value);
                }
                None
            }
            Act::TryAgent => {
                if violet::sys("get agent.ui").starts_with("1|") {
                    let seq = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis();
                    let _ = violet::sys(&format!("set agent.cmd settings{seq}:talk"));
                    None
                } else {
                    Some(Action::OpenAgent)
                }
            }
        }
    }

    /// What a touch on part `n` (its row or place `i`) that does `act` is felt as, at the
    /// moment it is let go: a switch thrown commits (and what it does with it: handset.js
    /// `may`, `release`); a new choice in a segmented control ticks, as does a new code;
    /// handing words to the agent presses.
    fn tap_feel(&self, st: &Status, n: usize, i: usize, act: &Act) -> Option<&'static str> {
        match act {
            Act::Shield(_) | Act::ScreenAccess(_) | Act::Usb(_) | Act::Relay(_) | Act::Cellular(_) | Act::May(..) | Act::Release(_) | Act::Switch { .. } => Some("commit"),
            Act::Respace | Act::Retest => Some("tick"),
            Act::Grant(..) => Some("commit"),
            Act::NewCode => Some("tick"),
            Act::Ask => Some("press"),
            Act::Set(..) | Act::Choose(..) => {
                let s = &fp::look().settings;
                let chosen = match self.parts(st).get(n)? {
                    Part::Seg { key, options, .. } => options.iter().position(|o| *o == s.get(key)).unwrap_or(0),
                    Part::Choice { chosen, .. } => *chosen,
                    _ => return None,
                };
                (chosen != i).then_some("tick")
            }
            _ => None,
        }
    }

    /// A bar's fill as it is drawn and how far it gives past an end (logical px), each on
    /// `snap` (slider.js `_shown`, `_shift`).
    fn shift(&self, key: &'static str) -> std::cell::RefMut<'_, Motion> {
        let name = match key {
            "brightness" => "shift:brightness",
            "seam" => "shift:seam",
            "homeGap" => "shift:homeGap",
            "homePad" => "shift:homePad",
            _ => "shift:volume",
        };
        std::cell::RefMut::map(self.moving.borrow_mut(), |m| m.entry(name).or_insert_with(|| Motion::at(0.0)))
    }

    /// The fill of a bar where it is drawn: one to one with a finger dragging it, else on
    /// `snap` toward its value (a tap, or a change made elsewhere); and how far it gives.
    fn bar_at(&self, key: &'static str, share: f32) -> (f32, f32) {
        let dragging = self.down.as_ref().is_some_and(|d| d.slider.is_some_and(|(k, _)| k == key) && d.ox.is_some());
        let (fill, shift) = match key {
            "brightness" => ("fill:brightness", "shift:brightness"),
            "seam" => ("fill:seam", "shift:seam"),
            "homeGap" => ("fill:homeGap", "shift:homeGap"),
            "homePad" => ("fill:homePad", "shift:homePad"),
            _ => ("fill:volume", "shift:volume"),
        };
        let mut moving = self.moving.borrow_mut();
        let now = Instant::now();
        let f = moving.entry(fill).or_insert_with(|| Motion::at(share));
        if dragging {
            f.set(share);
        } else {
            f.aim(share);
            f.advance(now, &spring::SNAP, 0.0005);
        }
        let shown = f.value;
        let s = moving.entry(shift).or_insert_with(|| Motion::at(0.0));
        s.advance(now, &spring::SNAP, 0.05);
        (shown, s.value)
    }

    /// (9 Dec, Studio's slider) How far the bar `key` is held (0 to 1, on the press spring): from
    /// the finger's coming down on it until it lifts, or the list takes the finger.
    fn held_at(&self, key: &'static str) -> f32 {
        let held = self.down.as_ref().is_some_and(|d| d.slider.is_some_and(|(k, _)| k == key));
        let name = match key {
            "brightness" => "held:brightness",
            "seam" => "held:seam",
            "homeGap" => "held:homeGap",
            "homePad" => "held:homePad",
            _ => "held:volume",
        };
        let mut moving = self.moving.borrow_mut();
        let m = moving.entry(name).or_insert_with(|| Motion::at(0.0));
        m.aim(if held { 1.0 } else { 0.0 });
        m.advance(Instant::now(), &spring::PRESS, 0.01);
        m.value
    }

    /// The bar `key` set to `share` (0 to 1).
    fn set_share(&mut self, key: &'static str, share: f32) -> Option<Action> {
        if let Some(max) = spacing_max(key) {
            // a spacing takes the nearest value the system keeps (Home and every application
            // read it at once), each new one felt as a step
            let value = spacing_pick(key, share, max);
            self.notches.moved(value.parse::<f32>().unwrap_or(0.0) / max);
            look::set(key, value);
            return None;
        }
        // a step of the bar is felt, a firmer one at either end (slider.js)
        let steps = if key == "brightness" { 100.0 } else { 15.0 };
        self.notches.moved((share * steps).round() / steps);
        match key {
            "brightness" => Some(Action::Brightness((share * 100.0).round() as u8)),
            "volume" => {
                let _ = violet::sys(&format!("volume {}", (share * 15.0).round() as u32));
                Some(Action::Sound)
            }
            _ => None,
        }
    }
}

/// The back key of a page: Studio's grey key of 44, or the square key.
fn back_hit(x: f32, y: f32) -> bool {
    if studio::on() {
        studio::back_hit(x, y)
    } else {
        parts::back_hit(x, y)
    }
}

/// Ask the system for the power sheet (runtime/open/power.rs, the sheet the held power key
/// brings on Home). True when it said it is coming; on the Mac, and on a system that does not
/// know the word yet, false.
/// What the phone is, as the system says (Settings › About).
fn device_name() -> String {
    if cfg!(any(test, target_os = "macos")) {
        return "Violet phone".into();
    }
    let name = violet::sys("device");
    let name = name.trim();
    if name.is_empty() || name.starts_with("error") { "Violet phone".into() } else { name.into() }
}

fn power_sheet() -> bool {
    if cfg!(any(test, target_os = "macos")) {
        return false;
    }
    violet::sys("power sheet") == "ok"
}

/// How far a spacing's bar runs (settings.js `spacing`: 0 to 16, 24 and 32 points).
fn spacing_max(key: &str) -> Option<f32> {
    match key {
        "seam" => Some(16.0),
        "homeGap" => Some(24.0),
        "homePad" => Some(32.0),
        _ => None,
    }
}

fn slider_share(key: &str, st: &Status) -> f32 {
    if let Some(max) = spacing_max(key) {
        return fp::look().settings.spacing(key) / max;
    }
    match key {
        "brightness" => st.brightness as f32 / 100.0,
        _ => st.volume.clamp(0, 15) as f32 / 15.0,
    }
}

/// The hairline the reference lays inside a colour field, so a field in the tone of what it
/// stands on can still be seen (`box-shadow: inset 0 0 0 1px var(--fp-line)`).
fn outline(cv: &mut Canvas, r: violet::Rect, radius: f32, line: u32) {
    let alpha = (line >> 24) as f32 / 255.0;
    let hair = fp::px(size::STROKE_HAIR).max(1);
    let k = fp::px(radius);
    if r.width() <= 2 * k || r.height() <= 2 * k {
        return;
    }
    for (x0, y0, x1, y1) in [(r.x0 + k, r.y0, r.x1 - k, r.y0 + hair), (r.x0 + k, r.y1 - hair, r.x1 - k, r.y1), (r.x0, r.y0 + k, r.x0 + hair, r.y1 - k), (r.x1 - hair, r.y0 + k, r.x1, r.y1 - k)] {
        cv.round_rect_alpha(violet::Rect::new(x0, y0, x1, y1), 0.0, line, alpha);
    }
    // the corners: a quarter ring each
    let rf = k as f32;
    let pi = std::f32::consts::PI;
    for (cx, cy, from, to) in [
        (r.x0 as f32 + rf, r.y0 as f32 + rf, pi / 2.0, pi),
        (r.x1 as f32 - rf, r.y0 as f32 + rf, 0.0, pi / 2.0),
        (r.x0 as f32 + rf, r.y1 as f32 - rf, -pi, -pi / 2.0),
        (r.x1 as f32 - rf, r.y1 as f32 - rf, -pi / 2.0, 0.0),
    ] {
        // (a corner scrolled out of the window is not drawn: and the canvas has nothing to
        // read there, above its top or under its foot)
        if !cv.clip().intersect(cv.bounds()).contains(cx as i32, cy as i32) {
            continue;
        }
        let under = cv.get(cx as i32, cy as i32);
        cv.arc(cx, cy, rf - hair as f32 / 2.0, hair as f32, from, to, violet::mix(under, line | 0xff00_0000, alpha));
    }
}

fn choice_segments(f: &Typography, w: f32, options: &[&str]) -> Vec<(f32, f32)> {
    let n = options.len();
    if n == 0 {
        return Vec::new();
    }
    let inner_w = w - 2.0 * space::S4;
    let equal = inner_w / n as f32;
    let style = fp::t().label;
    let pad = space::S8 * 2.0;
    let widths: Vec<f32> = if options.iter().all(|o| f.width(style, o) + pad <= equal) {
        vec![equal; n]
    } else {
        let needed: Vec<f32> = options.iter().map(|o| f.width(style, o) + pad).collect();
        let sum: f32 = needed.iter().sum();
        if sum <= inner_w {
            let extra = (inner_w - sum) / n as f32;
            needed.into_iter().map(|nw| nw + extra).collect()
        } else {
            let scale = inner_w / sum;
            needed.into_iter().map(|nw| nw * scale).collect()
        }
    };
    let mut out = Vec::with_capacity(n);
    let mut cursor = 0.0;
    for cw in widths {
        out.push((cursor, cw));
        cursor += cw;
    }
    out
}

fn draw_choice_segmented(cv: &mut Canvas, f: &Typography, x: f32, y: f32, w: f32, options: &[&str], at: f32, chosen: usize) {
    let (h, inset) = (size::CONTROL_MD, space::S4);
    let bx = fp::b();
    fp::plate(cv, fp::bounds(x, y, w, h), parts::well(false));
    let cells = choice_segments(f, w, options);
    if cells.is_empty() {
        return;
    }
    let last = cells.len() - 1;
    let clamped = at.clamp(0.0, last as f32);
    let lo = (clamped.floor() as usize).min(last);
    let hi = (lo + 1).min(last);
    let frac = clamped - lo as f32;
    let thumb_x = cells[lo].0 + (cells[hi].0 - cells[lo].0) * frac;
    let thumb_w = cells[lo].1 + (cells[hi].1 - cells[lo].1) * frac;
    fp::inner(cv, fp::bounds(x + inset + thumb_x, y + inset, thumb_w, h - 2.0 * inset), bx.key);
    let (ink_on, ink_off) = (bx.ink_1, bx.ink_2);
    for (i, (option, (off, cw))) in options.iter().zip(&cells).enumerate() {
        let left = x + inset + *off;
        let room = (cw - space::S8).max(0.0);
        let style = if f.width(fp::t().label, option) <= room {
            fp::t().label
        } else {
            fp::t().caption
        };
        let text = f.fit(style, option, room);
        f.label_mid(cv, style, &text, left, left + *cw, y + (h - style.line) / 2.0, if i == chosen { ink_on } else { ink_off });
    }
}

fn choice_segment_at(f: &Typography, x: f32, left: f32, w: f32, options: &[&str]) -> usize {
    let cells = choice_segments(f, w, options);
    let rel = x - left - space::S4;
    cells
        .iter()
        .position(|(off, cw)| rel < off + cw)
        .unwrap_or_else(|| cells.len().saturating_sub(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The keys a page sets, in order (segmented controls, ramps, presets, themes, picks and
    /// switches of the look).
    fn keys_of(at: Page, st: &Status) -> Vec<&'static str> {
        page(at, st)
            .iter()
            .flat_map(|part| match part {
                Part::Seg { key, .. } | Part::Ramp { key, .. } => vec![*key],
                Part::Presets { .. } => vec!["presets"],
                Part::Themes { .. } => vec!["theme"],
                Part::Rows { rows, .. } => {
                    let mut keys: Vec<&'static str> = Vec::new();
                    for (_, act) in rows {
                        let key = match act {
                            Act::Set(key, _) => Some(*key),
                            Act::Switch { key, .. } => Some(*key),
                            _ => None,
                        };
                        if let Some(key) = key.filter(|k| !keys.contains(k)) {
                            keys.push(key);
                        }
                    }
                    keys
                }
                _ => Vec::new(),
            })
            .collect()
    }

    /// HANDOFF section 0, "Appearance on the handset": every choice of the review panel is a
    /// setting, on the page of the reference's Settings that has it (settings.js at 3909347:
    /// Look, Colours, Display, Home screen, Agent), in the reference's order; the three that no
    /// page of the reference has stand at the end of the page of their kind; what the handset
    /// cannot do is left out rather than shown dead.
    #[test]
    fn every_choice_stands_on_the_reference_s_page_for_it() {
        let _held = look::hold_worn();
        look::wear(Settings::default());
        let st = Status::default();
        let table: &[(Page, &[&str])] = &[
            (Page::Look, &["look", "corner", "typeScale", "keys", "density", "tones", "fullIcon", "depth", "iconTheme", "pixelGrid", "notesIcon", "switchStyle", "agentDrop", "agentShade", "recKeys", "buildIcon", "agentKey"]),
            (Page::Colours, &["presets", "ground", "box"]),
            (Page::Display, &["appearance", "theme"]),
            (Page::Home, &["home", "searchBar", "topEdge", "dots", "join", "icons", "motion", "searchMove"]),
            (Page::Agent, &["agentSpeakMac", "agentLook", "edgeRows"]),
            (Page::Sound, &["haptics", "reduce"]),
        ];
        for (at, keys) in table {
            assert_eq!(&keys_of(*at, &st), keys, "{at:?}");
        }
        assert_eq!(title(Page::Home), "Home screen");
    }

    /// design-parity-9: the accent key (withdrawn in round 29) and the island (round 31) are
    /// offered by no page, and no search finds them.
    #[test]
    fn withdrawn_choices_are_offered_nowhere() {
        let _held = look::hold_worn();
        look::wear(Settings::default());
        let st = Status::default();
        for at in PAGES.into_iter().chain([Page::Root]) {
            let keys = keys_of(at, &st);
            assert!(!keys.contains(&"accentKey") && !keys.contains(&"agentIsle") && !keys.contains(&"agentForm"), "{at:?}: {keys:?}");
        }
        let all = names(&st);
        for gone in ["The accent key", "The island", "The agent at the top", "plain", "live", "tab", "hidden"] {
            assert!(!all.iter().any(|(name, _)| name == gone), "{gone}");
        }
    }

    /// settings.js `root`: the third group is Look, Colours, Display, Home screen, Sound and
    /// touch (there was one door, "Appearance"); the agent's row says On.
    #[test]
    fn the_first_page_has_the_reference_s_rows() {
        let _held = look::hold_worn();
        look::wear(Settings::default());
        let st = Status::default();
        let root = page(Page::Root, &st);
        assert_eq!(row_labels(&root[1]), ["Agent", "Applications"]);
        let Part::Rows { rows, .. } = &root[1] else { panic!() };
        assert_eq!(rows[0].0.value.as_deref(), Some("On"));
        assert_eq!(row_labels(&root[2]), ["Look", "Colours", "Display", "Home screen", "Sound and touch"]);
        let Part::Rows { rows, .. } = &root[2] else { panic!() };
        let acts: Vec<&Act> = rows.iter().map(|(_, a)| a).collect();
        assert_eq!(acts, [&Act::Open(Page::Look), &Act::Open(Page::Colours), &Act::Open(Page::Display), &Act::Open(Page::Home), &Act::Open(Page::Sound)]);
        assert_eq!(rows[3].0.value.as_deref(), Some("bento"));
    }

    /// Where a finger in the list lands on row `i` of part `n` that does what `want` asks: the
    /// middle of that row (logical px), at x 100.
    fn row_middle(menu: &Menu, st: &Status, want: impl Fn(usize, usize, &Act) -> bool) -> (usize, usize, f32) {
        let ys: Vec<(usize, usize, f32)> = (0..800)
            .map(|y| y as f32)
            .filter_map(|y| menu.hit(st, 100.0, y).filter(|(n, i, act)| want(*n, *i, act)).map(|(n, i, _)| (n, i, y)))
            .collect();
        let (n, i, first) = *ys.first().expect("such a row");
        let last = ys.iter().filter(|(m, j, _)| (*m, *j) == (n, i)).map(|(_, _, y)| *y).fold(first, f32::max);
        (n, i, ((first + last) / 2.0).round())
    }

    /// (9 Dec, the iOS audit: rows flashed grey at the start of every scroll) In the list a
    /// row's press waits, as UIScrollView's does: a touch that moves past the slop within
    /// 150 ms never draws the pressed fill; a still touch shows it at 150 ms and opens its page
    /// as it lifts; a quick tap shows it as it lifts, for the flash, and then opens the page.
    /// The back key, out of the list, is pressed on the frame it goes down.
    #[test]
    fn a_row_in_the_list_shows_its_press_once_the_finger_stays_still() {
        use std::time::Duration;
        use violet::device::{TOUCH_DOWN, TOUCH_MOVE, TOUCH_UP};
        // (the look is held for the whole test, and given back as default before it is let go)
        let _held = look::hold_worn();
        for studio in [false, true] {
            look::wear(if studio { look::settings_from(&[("form", "studio")]) } else { Settings::default() });
            let st = Status::default();
            let fonts = Fonts::faceplate();
            let opens = |_: usize, _: usize, act: &Act| matches!(act, Act::Open(_));
            let (n, i, y) = row_middle(&Menu::new(), &st, opens);
            let fill = |menu: &Menu, y: f32| {
                let mut c = Canvas::new(violet::W, violet::H);
                menu.draw(&mut c, &st, &fonts);
                // (the row's tile beside its words, 4 in from the window's edge)
                c.px[fp::px(y) as usize * violet::W + fp::px(layout::MARGIN + 4.0) as usize]
            };
            let rest = fill(&Menu::new(), y);
            // a scroll: past the slop at 60 ms; the fill is never drawn, before or after 150 ms
            let mut menu = Menu::new();
            touch_at(&mut menu, &st, TOUCH_DOWN, 100.0, y);
            assert_eq!(menu.pressed, None, "studio {studio}: nothing on the touch-down");
            assert_eq!(fill(&menu, y), rest);
            std::thread::sleep(Duration::from_millis(60));
            touch_at(&mut menu, &st, TOUCH_MOVE, 100.0, y - 16.0);
            std::thread::sleep(Duration::from_millis(120));
            menu.tick();
            assert_eq!(menu.pressed, None, "studio {studio}: a scroll presses nothing");
            // (the list went up 6: the row is drawn there, at rest)
            assert_eq!(fill(&menu, y - 6.0), rest, "studio {studio}: no grey under the finger");
            touch_at(&mut menu, &st, TOUCH_UP, 100.0, y - 16.0);
            assert_eq!(menu.page(), Page::Root);
            // still: nothing for 150 ms, then the fill, and its page as it lifts
            let mut menu = Menu::new();
            touch_at(&mut menu, &st, TOUCH_DOWN, 100.0, y);
            std::thread::sleep(Duration::from_millis(100));
            assert!(!menu.tick() && menu.pressed.is_none(), "studio {studio}: not yet at 100 ms");
            assert!(menu.wait().is_some_and(|w| w <= Duration::from_millis(50)), "the loop wakes for it");
            std::thread::sleep(Duration::from_millis(60));
            assert!(menu.tick(), "a frame for the press");
            assert_eq!(menu.pressed, Some((n, i)));
            assert_ne!(fill(&menu, y), rest, "studio {studio}: the pressed fill");
            assert_eq!(menu.touch(&st, TOUCH_UP, fp::px(100.0), fp::px(y)), None);
            assert_ne!(menu.page(), Page::Root, "studio {studio}: held, then let go: its page");
            // a quick tap: the fill as it lifts, the page once the flash is over
            let mut menu = Menu::new();
            menu.touch(&st, TOUCH_DOWN, fp::px(100.0), fp::px(y));
            assert_eq!(menu.pressed, None);
            menu.touch(&st, TOUCH_UP, fp::px(100.0), fp::px(y));
            assert_eq!(menu.pressed, Some((n, i)), "studio {studio}: shown as it lifts");
            assert_ne!(fill(&menu, y), rest);
            assert_eq!(menu.page(), Page::Root, "not acted on before its press is seen");
            assert!(!menu.flashed(&st));
            std::thread::sleep(fp::scroll::FLASH + Duration::from_millis(5));
            assert!(menu.flashed(&st), "studio {studio}: acted on after the flash");
            assert_eq!(menu.pressed, None);
            assert_ne!(menu.page(), Page::Root, "studio {studio}: a quick tap still opens the row's page");
            // the back key, out of the list: at once
            menu.touch(&st, TOUCH_DOWN, fp::px(30.0), fp::px(60.0));
            assert!(menu.back_pressed);
        }
        look::wear(Settings::default());
    }

    /// (9 Dec) A switch's knob, held, widens toward its travel on `press` (switch.js), once the
    /// finger has stayed still in the list; a quick tap stretches it as it lifts and flips the
    /// switch after the flash; a scroll leaves it alone.
    #[test]
    fn a_held_switch_stretches_its_knob_toward_its_travel() {
        use std::time::Duration;
        use violet::device::{TOUCH_DOWN, TOUCH_MOVE, TOUCH_UP};
        // (the look is held for the whole test, and given back as default before it is let go)
        let _held = look::hold_worn();
        for studio in [false, true] {
            look::wear(if studio { look::settings_from(&[("form", "studio")]) } else { Settings::default() });
            let st = Status::default();
            let mut menu = Menu::new();
            menu.open("sound");
            let haptics = |_: usize, _: usize, act: &Act| matches!(act, Act::Switch { key: "haptics", .. });
            let (n, i, y) = row_middle(&menu, &st, haptics);
            let knob = |menu: &Menu| {
                let Part::Rows { rows, .. } = &menu.parts(&st)[n] else { panic!() };
                menu.drawn_row(n, i, &rows[i].0, &rows[i].1).held
            };
            // a scroll: never held
            touch_at(&mut menu, &st, TOUCH_DOWN, 100.0, y);
            touch_at(&mut menu, &st, TOUCH_MOVE, 100.0, y + 16.0);
            std::thread::sleep(Duration::from_millis(170));
            menu.tick();
            assert_eq!(menu.knob, None, "studio {studio}");
            assert_eq!(knob(&menu), 0.0);
            touch_at(&mut menu, &st, TOUCH_UP, 100.0, y + 16.0);
            // held still: the knob, not the row, and it widens on its spring
            let mut menu = Menu::new();
            menu.open("sound");
            touch_at(&mut menu, &st, TOUCH_DOWN, 100.0, y);
            std::thread::sleep(Duration::from_millis(160));
            menu.tick();
            assert_eq!((menu.pressed, menu.knob), (None, Some((n, i))), "studio {studio}");
            assert_eq!(knob(&menu), 0.0, "from rest");
            std::thread::sleep(Duration::from_millis(40));
            let part = knob(&menu);
            assert!(part > 0.1 && part < 1.0, "studio {studio}: on its way: {part}");
            std::thread::sleep(Duration::from_millis(300));
            assert!((knob(&menu) - 1.0).abs() < 0.02, "studio {studio}: stretched");
            // let go: it flips, and the knob narrows back
            assert!(fp::look().is("haptics", "on"));
            touch_at(&mut menu, &st, TOUCH_UP, 100.0, y);
            assert!(fp::look().is("haptics", "off"), "studio {studio}: thrown");
            assert_eq!(menu.knob, None);
            // (turned back on the frame drawn after the lift, from where it stood)
            assert!(knob(&menu) > 0.9, "studio {studio}: it narrows on its spring, not at once");
            std::thread::sleep(Duration::from_millis(400));
            assert!(knob(&menu) < 0.02, "studio {studio}: back at rest");
            // a quick tap: stretched as it lifts, thrown after the flash
            let mut menu = Menu::new();
            menu.open("sound");
            menu.touch(&st, TOUCH_DOWN, fp::px(100.0), fp::px(y));
            menu.touch(&st, TOUCH_UP, fp::px(100.0), fp::px(y));
            assert_eq!(menu.knob, Some((n, i)));
            assert!(fp::look().is("haptics", "off"), "not yet");
            std::thread::sleep(fp::scroll::FLASH + Duration::from_millis(5));
            assert!(menu.flashed(&st));
            assert!(fp::look().is("haptics", "on"), "studio {studio}: thrown after the flash");
            assert_eq!(menu.knob, None);
        }
        look::wear(Settings::default());
    }

    /// settings.js `sound` and `display`: Touch signals and Reduce motion are switches under the
    /// volume; Dark appearance a switch under the brightness, the themes under it. A switch
    /// thrown sets its setting to the other value at once, and is felt as a commit.
    #[test]
    fn sound_and_display_have_their_switches() {
        let _held = look::hold_worn();
        look::wear(Settings::default());
        let st = Status::default();
        let sound = page(Page::Sound, &st);
        assert!(matches!(sound[0], Part::Slider { key: "volume", .. }));
        assert_eq!(row_labels(&sound[1]), ["Touch signals", "Reduce motion"]);
        let Part::Rows { rows, .. } = &sound[1] else { panic!() };
        assert_eq!(rows[0].0.trail, Trail::Switch(1.0), "touch signals on by default");
        assert_eq!(rows[1].0.trail, Trail::Switch(0.0), "motion not reduced by default");
        assert_eq!(rows[0].0.caption.as_deref(), Some("The handset answers a press with a tap"));
        let display = page(Page::Display, &st);
        assert!(matches!(display[0], Part::Slider { key: "brightness", .. }));
        assert_eq!(row_labels(&display[1]), ["Dark appearance"]);
        assert!(matches!(display[2], Part::Themes { label: "Theme" }));
        // thrown: the setting takes the other value
        let mut menu = Menu::new();
        menu.open("sound");
        let (top, _) = menu.window(&st);
        let list = menu.parts(&st);
        let (tops, _) = menu.place(&list);
        let y = top + tops[1] + 10.0;
        let (_, _, act) = menu.hit(&st, 300.0, y).unwrap();
        assert_eq!(act, Act::Switch { key: "haptics", on: "on", off: "off" });
        assert_eq!(menu.tap_feel(&st, 1, 0, &act), Some("commit"));
        use violet::device::{TOUCH_DOWN, TOUCH_UP};
        touch_at(&mut menu, &st, TOUCH_DOWN, 300.0, y);
        assert_eq!(menu.pressed, None, "a switch: the row is not pressed");
        touch_at(&mut menu, &st, TOUCH_UP, 300.0, y);
        assert!(fp::look().is("haptics", "off"), "turned off");
        touch_at(&mut menu, &st, TOUCH_DOWN, 300.0, y);
        touch_at(&mut menu, &st, TOUCH_UP, 300.0, y);
        assert!(fp::look().is("haptics", "on"), "and on again");
        look::wear(Settings::default());
    }

    /// handset.js `agent`: under the agent's row, "Your Mac" with Pair with your Mac (the
    /// agent's own pairing) and the relay it reaches the Mac through; then Summon, then how its
    /// voice is drawn.
    #[test]
    fn the_agent_page_has_your_mac() {
        let _held = look::hold_worn();
        look::wear(Settings::default());
        let st = Status { relay_at: "relay.chariots.sh".into(), ..Status::default() };
        let parts = page(Page::Agent, &st);
        assert_eq!(row_labels(&parts[0]), ["Agent"]);
        let Part::Rows { label, rows, .. } = &parts[1] else { panic!() };
        assert_eq!(*label, Some("Your Mac"));
        assert_eq!(rows.iter().map(|(r, _)| r.label.as_str()).collect::<Vec<_>>(), ["Pair with your Mac", "Relay"]);
        assert_eq!((&rows[0].1, rows[1].0.value.as_deref()), (&Act::OpenAgent, Some("relay.chariots.sh")));
        assert!(matches!(&parts[2], Part::Rows { label: Some("Screen sharing"), .. }));
        let Part::Rows { label: voice_label, rows: voice_rows, .. } = &parts[3] else { panic!() };
        assert_eq!(*voice_label, Some("Voice replies"));
        assert_eq!(voice_rows[0].0.label, "Speak replies to Mac messages");
        assert_eq!(voice_rows[0].0.trail, Trail::Switch(0.0), "off by default for new and existing installs");
        assert!(matches!(voice_rows[0].1, Act::Switch { key: "agentSpeakMac", on: "on", off: "off" }));
        assert!(matches!(&parts[4], Part::Rows { label: Some("Summon"), .. }));
        assert!(matches!(&parts[5], Part::Rows { label: Some("Voice animation"), .. }));
        let paired = page(Page::Agent, &Status { agent_paired: true, ..st.clone() });
        let Part::Rows { rows, lamps, .. } = &paired[1] else { panic!() };
        assert_eq!((rows[0].0.label.as_str(), lamps[0]), ("Your Mac", Lamp::On));
        for current in [false, true] {
            let access = page(Page::Agent, &Status { screen_pair_ready: true, screen_access: current, ..st.clone() });
            let Part::Rows { rows, .. } = &access[2] else { panic!() };
            assert_eq!(rows[0].0.label, "Allow screen access");
            assert_eq!(rows[0].1, Act::ScreenAccess(!current));
        }
        // the relay as a host name: the setting's, else the agent's own
        assert_eq!(relay_host("https://relay.chariots.sh/"), "relay.chariots.sh");
        assert_eq!(relay_host("192.168.1.20:8787"), "192.168.1.20:8787");
        assert!(!relay_host("").is_empty() && !relay_host("").contains("://"));
    }

    /// handset.js `poweroff` brings the power sheet; where the system cannot (here, and on a
    /// system that does not know the word), Power off asks first in a dialog.
    #[test]
    fn power_off_asks_first_where_there_is_no_sheet() {
        use violet::device::{TOUCH_DOWN, TOUCH_UP};
        let _held = look::hold_worn();
        look::wear(Settings::default());
        let st = Status { battery: 91, ..Status::default() };
        let mut menu = Menu::new();
        menu.open("power");
        let (top, _) = menu.window(&st);
        let list = menu.parts(&st);
        let (tops, _) = menu.place(&list);
        let y = top + tops[list.len() - 1] + 10.0;
        assert_eq!(menu.hit(&st, 100.0, y).map(|(_, _, a)| a), Some(Act::AskPowerOff));
        touch_at(&mut menu, &st, TOUCH_DOWN, 100.0, y);
        touch_at(&mut menu, &st, TOUCH_UP, 100.0, y);
        let (d, then) = menu.dialog.as_ref().expect("a dialog");
        assert_eq!((d.heading.as_str(), then), ("Power off?", &Action::PowerOff));
    }

    /// How long one whole frame takes to draw on the processor (the software path), for
    /// the report on smoothness: `cargo test -p settings --release -- --ignored --nocapture frame_time`.
    #[test]
    #[ignore]
    fn frame_time() {
        let _held = look::hold_worn();
        look::wear(Settings::default());
        let st = Status::default();
        let fonts = Fonts::faceplate();
        let mut cv = Canvas::new(violet::W, violet::H);
        for (name, page) in [("first page", None), ("Colours", Some("colours")), ("Look", Some("look"))] {
            let mut menu = Menu::new();
            if let Some(page) = page {
                menu.open(page);
            }
            menu.draw(&mut cv, &st, &fonts);
            let start = Instant::now();
            let frames = 200;
            for _ in 0..frames {
                menu.draw(&mut cv, &st, &fonts);
            }
            println!("Settings, {name}: {:.2} ms a frame (whole screen)", start.elapsed().as_secs_f64() * 1000.0 / frames as f64);
        }
        // a search that found nothing, the keyboard open: the whole screen, and the film's rows
        // alone (perf-8)
        let mut menu = Menu::new();
        menu.search = "zz".into();
        menu.typing = true;
        menu.draw(&mut cv, &st, &fonts);
        let (top, _) = menu.window(&st);
        let film = parts::offer_film(layout::MARGIN, top);
        let rows = violet::Rect::new(0, film.y0, violet::W as i32, film.y1);
        for (name, clip) in [("whole screen", cv.bounds()), ("the film's rows alone", rows)] {
            cv.set_clip(clip);
            let start = Instant::now();
            let frames = 200;
            for _ in 0..frames {
                menu.draw(&mut cv, &st, &fonts);
            }
            println!("Settings, the offer's film, {name}: {:.3} ms a frame", start.elapsed().as_secs_f64() * 1000.0 / frames as f64);
        }
        cv.reset_clip();
    }

    /// The header's choices live together on Agent, which remains reachable in Studio.
    /// Selecting a style checks exactly that stored value and leaves the row count intact.
    #[test]
    fn voice_animation_and_edge_rows_are_reachable_in_every_look() {
        let _held = look::hold_worn();
        let st = Status::default();
        for form in ["faceplate", "studio"] {
            for chosen in ["edge", "glow", "bars", "wave", "gauge", "lamp"] {
                look::wear(look::settings_from(&[("form", form), ("agentLook", chosen), ("edgeRows", "ramp")]));
                assert!(page(Page::Root, &st).iter().any(|p| matches!(p,
                    Part::Rows { rows, .. } if rows.iter().any(|(_, a)| *a == Act::Open(Page::Agent))
                )), "Agent is reachable in {form}");
                let parts = page(Page::Agent, &st);
                let Part::Rows { rows, .. } = parts.iter().find(|p| matches!(p, Part::Rows { label: Some("Voice animation"), .. })).unwrap() else { unreachable!() };
                assert_eq!(rows.iter().map(|(r, _)| r.label.as_str()).collect::<Vec<_>>(), ["Edge", "Glow", "Bars", "Wave", "Gauge", "Lamp"]);
                assert_eq!(rows.iter().filter(|(r, _)| r.trail == Trail::Check(true)).count(), 1);
                for ((row, act), style) in rows.iter().zip(["edge", "glow", "bars", "wave", "gauge", "lamp"]) {
                    assert_eq!(*act, Act::Set("agentLook", style.into()));
                    assert_eq!(row.trail, Trail::Check(style == chosen));
                }
                let Part::Seg { key, label, options, caption } = parts.iter().find(|p| matches!(p, Part::Seg { key: "edgeRows", .. })).unwrap() else { unreachable!() };
                assert_eq!((*key, *label, *options), ("edgeRows", "Edge rows", &["two", "ramp"][..]));
                assert!(caption.unwrap().starts_with("Used by Edge."));
                assert!(fp::look().is("edgeRows", "ramp"));
                let old_keys = keys_of(Page::Look, &st);
                assert!(!old_keys.contains(&"agentForm") && !old_keys.contains(&"agentLook") && !old_keys.contains(&"edgeRows"));
            }
        }
    }

    fn touch_at(menu: &mut Menu, st: &Status, kind: u16, x: f32, y: f32) -> Option<Action> {
        let got = menu.touch(st, kind, (x * fp::SCALE) as i32, (y * fp::SCALE) as i32);
        // (a quick tap in the list shows its press for a flash and is acted on after it: here
        // at once, as the loop would 80 ms later)
        if kind == violet::device::TOUCH_UP && menu.act_on_tap(st, Instant::now(), true) {
            return got.or_else(|| menu.answered());
        }
        got
    }

    /// The brightness bar is dragged by the finger's travel from where it stood (the slop
    /// taken out), never jumps to the finger as it comes down, gives a little past its end and
    /// springs back; a vertical move that starts on it is the list's; a tap sets it there.
    #[test]
    fn a_bar_follows_the_finger_from_where_it_stood_and_lets_the_list_scroll() {
        use violet::device::{TOUCH_DOWN, TOUCH_MOVE, TOUCH_UP};
        let _held = look::hold_worn();
        look::wear(Settings::default());
        let st = Status { brightness: 50, ..Status::default() };
        let mut menu = Menu::new();
        menu.stack.push((Page::Display, 0.0));
        let mut c = Canvas::new(violet::W, violet::H);
        menu.draw(&mut c, &st, &Fonts::faceplate());
        let y = (0..800).map(|y| y as f32).find(|&y| menu.slider_under(&st, y).is_some()).expect("a bar") + 10.0;
        let x0 = layout::MARGIN + FULL * 0.8;
        // down far from where the fill ends: nothing changes
        assert_eq!(touch_at(&mut menu, &st, TOUCH_DOWN, x0, y), None);
        assert_eq!(touch_at(&mut menu, &st, TOUCH_MOVE, x0 + 4.0, y), None, "under the slop");
        // 10 of slop then 0.1 of the width: from 50 to 60, not to where the finger is (80+)
        let to = touch_at(&mut menu, &st, TOUCH_MOVE, x0 + 10.0 + FULL * 0.1, y);
        assert!(matches!(to, Some(Action::Brightness(60))), "{to:?}");
        // past the end it gives a little, a tenth of the rubber band
        let to = touch_at(&mut menu, &st, TOUCH_MOVE, x0 + 10.0 + FULL * 0.7, y);
        assert!(matches!(to, Some(Action::Brightness(100))));
        let give = menu.shift("brightness").value;
        assert!(give > 0.0 && give < FULL * 0.2 / 10.0 + 0.01, "{give}");
        touch_at(&mut menu, &st, TOUCH_UP, x0 + 10.0 + FULL * 0.7, y);
        assert!(menu.shift("brightness").moving() && menu.shift("brightness").target == 0.0);
        // a vertical move that starts on the bar is the list's: the bar is let be
        assert_eq!(touch_at(&mut menu, &st, TOUCH_DOWN, x0, y), None);
        assert_eq!(touch_at(&mut menu, &st, TOUCH_MOVE, x0 + 2.0, y + 30.0), None);
        assert!(menu.down.as_ref().is_some_and(|d| d.slider.is_none() && d.dragged));
        touch_at(&mut menu, &st, TOUCH_UP, x0 + 2.0, y + 30.0);
        // a tap sets it where it is touched; the fill goes there on `snap`, not in one frame
        // (on a list at rest: the one just let go past its end is still coming back)
        let mut menu = Menu::new();
        menu.stack.push((Page::Display, 0.0));
        menu.draw(&mut c, &st, &Fonts::faceplate());
        assert_eq!(touch_at(&mut menu, &st, TOUCH_DOWN, layout::MARGIN + FULL * 0.2, y), None);
        let to = touch_at(&mut menu, &st, TOUCH_UP, layout::MARGIN + FULL * 0.2, y);
        assert!(matches!(to, Some(Action::Brightness(20))), "{to:?}");
        let (shown, _) = menu.bar_at("brightness", 0.2);
        assert!(shown > 0.45, "{shown}");
    }

    #[test]
    fn studio_applications_allow_individual_management_without_bulk_delete() {
        let _held = look::hold_worn();
        look::wear(look::settings_from(&[("form", "studio"), ("look", "Studio"), ("theme", "studio")]));
        let mut st = Status { installed: super::pages::parse_installed("tide\t421888\tTide table\n"), ..Status::default() };
        let acts = |parts: Vec<Part>| -> Vec<Act> {
            parts.into_iter().flat_map(|part| match part { Part::Rows { rows, .. } => rows.into_iter().map(|(_, act)| act).collect(), _ => Vec::new() }).collect()
        };
        assert!(acts(page(Page::Root, &st)).contains(&Act::Open(Page::Apps)));
        let app_list = acts(page(Page::Apps, &st));
        assert!(app_list.contains(&Act::OpenApp(0)));
        assert!(!app_list.contains(&Act::AskDeleteAll));
        st.uses = Some(super::pages::Uses { name: "tide".into(), may: None });
        let management = acts(app_page(&st));
        assert!(management.contains(&Act::RestoreHome(0)), "hidden apps can be restored");
        assert!(management.contains(&Act::AskDelete(0)), "deletion requires confirmation");
    }

    /// The row of the application's own page that deletes asks first, in a dialog, and nothing
    /// is deleted until its answer (handset.js `confirm`, `appdel`); Cancel deletes nothing.
    #[test]
    fn deleting_an_application_asks_first() {
        use violet::device::{TOUCH_DOWN, TOUCH_UP};
        let _held = look::hold_worn();
        look::wear(Settings::default());
        let mut st = Status { installed: super::pages::parse_installed("tide\t421888\tTide table\n"), ..Status::default() };
        let mut menu = Menu::new();
        menu.open("apps");
        let (top, _) = menu.window(&st);
        // the list's row opens the application's page (round 26)
        let first = top + fp::t().caption.line + LABEL_GAP + 10.0;
        assert_eq!(touch_at(&mut menu, &st, TOUCH_DOWN, 100.0, first), None);
        assert_eq!(touch_at(&mut menu, &st, TOUCH_UP, 100.0, first), Some(Action::App), "its page, not a dialog");
        assert!(menu.dialog.is_none());
        assert_eq!((menu.page(), menu.app()), (Page::App, Some("tide".to_string())));
        st.uses = Some(super::pages::Uses { name: "tide".into(), may: None });
        // the last row of the page: "Delete Tide table"
        let list = menu.parts(&st);
        let (tops, _) = menu.place(&list);
        let (top, _) = menu.window(&st);
        let row = top + tops[3] + 10.0;
        let (_, _, act) = menu.hit(&st, 100.0, row).unwrap();
        assert_eq!(act, Act::AskDelete(0));
        assert_eq!(touch_at(&mut menu, &st, TOUCH_DOWN, 100.0, row), None);
        assert_eq!(touch_at(&mut menu, &st, TOUCH_UP, 100.0, row), None, "nothing is deleted yet");
        let (dialog, then) = menu.dialog.as_ref().expect("a dialog");
        assert_eq!((dialog.heading.as_str(), dialog.yes, then), ("Delete Tide table?", "Delete", &Action::Uninstall(vec!["tide".into()])));
        assert_eq!(dialog.message, "This deletes the app and its saved data from this phone. 412 KB will be freed.");
        let (_, keys) = dialog.frames(&menu.fonts);
        // A second tap on the same screen area cannot confirm deletion.
        touch_at(&mut menu, &st, TOUCH_DOWN, 100.0, keys[0] + 10.0);
        menu.dialog.as_mut().unwrap().0.opened -= std::time::Duration::from_secs(1);
        touch_at(&mut menu, &st, TOUCH_UP, 100.0, keys[0] + 10.0);
        assert!(menu.dialog.is_some());
        // Cancel: it falls away, nothing done
        assert_eq!(touch_at(&mut menu, &st, TOUCH_DOWN, 100.0, keys[1] + 10.0), None);
        assert_eq!(touch_at(&mut menu, &st, TOUCH_UP, 100.0, keys[1] + 10.0), None);
        assert!(menu.dialog.is_none());
        assert_eq!(fall_away(&mut menu), None);
        // again, and the answer: done once the dialog has gone (handset.js `confirm`)
        touch_at(&mut menu, &st, TOUCH_DOWN, 100.0, row);
        touch_at(&mut menu, &st, TOUCH_UP, 100.0, row);
        menu.dialog.as_mut().unwrap().0.opened -= std::time::Duration::from_secs(1);
        touch_at(&mut menu, &st, TOUCH_DOWN, 100.0, keys[0] + 10.0);
        assert_eq!(touch_at(&mut menu, &st, TOUCH_UP, 100.0, keys[0] + 10.0), None, "not while it falls");
        assert_eq!(fall_away(&mut menu), Some(Action::Uninstall(vec!["tide".into()])));
    }

    /// The dialog that falls away is let go to its end; what its answer asked for.
    fn fall_away(menu: &mut Menu) -> Option<Action> {
        let (d, _) = menu.closing.as_ref().expect("a dialog falling away");
        assert!(d.moving());
        d.rise.borrow_mut().advance(Instant::now() + std::time::Duration::from_secs(2));
        assert!(menu.tick());
        assert!(menu.closing.is_none());
        menu.answered()
    }

    /// Answered, the dialog falls back on the closing glide, from rest, never past the foot,
    /// and nothing under it is touched until it has gone; Cancel asks for nothing.
    #[test]
    fn a_dialog_falls_away_on_the_glide() {
        use std::time::Duration;
        use violet::device::{TOUCH_DOWN, TOUCH_UP};
        use violet::faceplate::spring::GLIDE_CLOSE;
        let _held = look::hold_worn();
        look::wear(Settings::default());
        let st = Status::default();
        let mut menu = Menu::new();
        menu.dialog = Some((Dialog::new("Power off?", "", "Power off", Tone::Fault), Action::PowerOff));
        menu.dialog.as_ref().unwrap().0.rise.borrow_mut().advance(Instant::now() + Duration::from_secs(2));
        let (_, keys) = menu.dialog.as_ref().unwrap().0.frames(&menu.fonts);
        touch_at(&mut menu, &st, TOUCH_DOWN, 100.0, keys[0] + 10.0);
        let before = Instant::now();
        assert_eq!(touch_at(&mut menu, &st, TOUCH_UP, 100.0, keys[0] + 10.0), None);
        let (d, then) = menu.closing.as_ref().unwrap();
        assert_eq!(then, &Some(Action::PowerOff));
        // under a tenth of the way at the first frame; one closing response in, nine tenths
        // or more of it gone, but still on its way
        let at = Instant::now();
        let p = d.rise.borrow_mut().advance(before + Duration::from_millis(16));
        assert!(p > 0.9 && p <= 1.0, "{p}");
        let p = d.rise.borrow_mut().advance(at + Duration::from_secs_f32(GLIDE_CLOSE));
        assert!(p >= 0.0 && p <= 0.1, "{p}");
        assert!(!menu.deep() && menu.animating());
        // a touch now presses nothing
        assert_eq!(touch_at(&mut menu, &st, TOUCH_DOWN, 100.0, 300.0), None);
        assert_eq!(menu.pressed, None);
        assert_eq!(fall_away(&mut menu), Some(Action::PowerOff));
        assert!(!menu.animating());
    }

    /// Round 27: a notice comes out of the island and goes back on the glide; while it stands
    /// it asks for no frame, only to be woken when it is to leave.
    #[test]
    fn a_notice_comes_and_goes_on_the_glide() {
        let mut menu = Menu::new();
        menu.tell("Maps", "runs again");
        let n = menu.notice.as_ref().unwrap();
        assert!(n.top() < 0.0, "out of the island, from above the screen");
        assert!(menu.animating());
        let now = Instant::now();
        let n = menu.notice.as_mut().unwrap();
        n.drop.advance(now + std::time::Duration::from_secs(1));
        assert_eq!(n.top(), parts::NOTICE_TOP);
        assert!(!n.step(now + std::time::Duration::from_secs(1)));
        assert!(!menu.animating(), "standing still: no frames");
        let wait = menu.wait().expect("woken to leave");
        assert!(wait <= std::time::Duration::from_millis(NOTICE_MS as u64));
        // it leaves on the closing tau, and is gone
        let n = menu.notice.as_mut().unwrap();
        let later = Instant::now() + std::time::Duration::from_millis(NOTICE_MS as u64);
        assert!(n.step(later));
        assert!(n.moving());
        n.drop.advance(later + std::time::Duration::from_secs(1));
        assert!(menu.tick());
        assert!(menu.notice.is_none());
    }

    #[test]
    fn unpair_mac_is_visible_and_requires_confirmation() {
        use std::time::Duration;
        use violet::device::{TOUCH_DOWN, TOUCH_UP};
        let _held = look::hold_worn();
        look::wear(Settings::default());
        let st = Status { agent_paired: true, ..Status::default() };
        let mut menu = Menu::new();
        menu.stack.push((Page::Agent, 0.0));
        let (_, _, row) = row_middle(&menu, &st, |_, _, act| *act == Act::AskUnpairAgent);
        assert_eq!(touch_at(&mut menu, &st, TOUCH_DOWN, 100.0, row), None);
        assert_eq!(touch_at(&mut menu, &st, TOUCH_UP, 100.0, row), None);
        let (d, action) = menu.dialog.as_ref().expect("the visible row opens confirmation");
        assert_eq!(action, &Action::UnpairAgent);
        assert_eq!(d.heading, "Unpair this Mac?");
        d.rise.borrow_mut().advance(Instant::now() + Duration::from_secs(2));
        let (_, keys) = d.frames(&menu.fonts);
        touch_at(&mut menu, &st, TOUCH_DOWN, 100.0, keys[1] + 10.0);
        assert_eq!(touch_at(&mut menu, &st, TOUCH_UP, 100.0, keys[1] + 10.0), None);
        assert_eq!(fall_away(&mut menu), None, "Cancel sends no unpair command");
        touch_at(&mut menu, &st, TOUCH_DOWN, 100.0, row);
        touch_at(&mut menu, &st, TOUCH_UP, 100.0, row);
        let d = &menu.dialog.as_ref().unwrap().0;
        d.rise.borrow_mut().advance(Instant::now() + Duration::from_secs(2));
        let (_, keys) = d.frames(&menu.fonts);
        touch_at(&mut menu, &st, TOUCH_DOWN, 100.0, keys[0] + 10.0);
        touch_at(&mut menu, &st, TOUCH_UP, 100.0, keys[0] + 10.0);
        assert_eq!(fall_away(&mut menu), Some(Action::UnpairAgent));
        let unpaired = page(Page::Agent, &Status::default());
        assert!(!unpaired.iter().any(|part| matches!(part, Part::Rows { rows, .. } if rows.iter().any(|(_, a)| *a == Act::AskUnpairAgent))));
    }

    /// The dialog stands 12 from the foot and the sides, its keys 64 high and 2 apart
    /// (handoff/screens/agent-unpair.json: the plate at 540, the keys at 658 and 724).
    #[test]
    fn the_dialog_measures_as_the_reference() {
        let _held = look::hold_worn();
        look::wear(Settings::default());
        let f = Typography::load();
        let d = Dialog::new("Unpair Studio Mac?", "The agent forgets this Mac and shows a new code.", "Unpair", Tone::Fault);
        let (top, keys) = d.frames(&f);
        assert_eq!(keys, [658.0, 724.0]);
        assert_eq!(top + d.plate_height(&f) + 2.0, 658.0);
    }

    /// Phone Link: on and off at once is a switch, its state a lamp and a word.
    #[test]
    fn phone_link_has_switches_and_lamps() {
        let _held = look::hold_worn();
        look::wear(Settings::default());
        let st = Status { shield_known: true, shield_on: true, shield_linked: true, shield_rules: 3, relay: "online".into(), relay_on: true, code: "3FA94C0B17DE".into(), ..Status::default() };
        let parts = page(Page::Link, &st);
        let Part::Rows { rows, lamps, .. } = &parts[0] else { panic!() };
        assert_eq!(rows[0].1, Act::Shield(false));
        assert_eq!((rows[1].0.label.as_str(), lamps[1]), ("Linked to your Mac", Lamp::On));
        let Part::Rows { rows, lamps, .. } = &parts[1] else { panic!() };
        assert_eq!(rows[0].1, Act::Relay(false));
        assert_eq!((rows[1].0.label.as_str(), lamps[1]), ("Online through your phone", Lamp::On));
        assert!(matches!(&parts[2], Part::Code { code, .. } if code == "3FA94C0B17DE"));
        assert!(!parts.iter().any(|p| matches!(p, Part::Rows { rows, .. } if rows.iter().any(|(_, a)| *a == Act::NewCode))), "no new code while it is on");
    }

    #[test]
    fn a_search_finds_a_setting_by_its_name_and_says_where_it_is() {
        let _held = look::hold_worn();
        look::wear(Settings::default());
        let all = names(&Status::default());
        assert!(all.contains(&("Corners".into(), Page::Look)));
        assert!(all.contains(&("Shape of a dot".into(), Page::Home)));
        assert!(all.contains(&("diamond".into(), Page::Home)));
        assert!(all.contains(&("Touch signals".into(), Page::Sound)));
        assert!(all.contains(&("Dark appearance".into(), Page::Display)));
    }

    #[test]
    fn a_search_that_finds_nothing_offers_the_agent_and_a_key_at_the_foot() {
        let _held = look::hold_worn();
        look::wear(Settings::default());
        let mut menu = Menu::new();
        let st = Status::default();
        menu.search = "night shift".into();
        assert!(menu.adding(&st));
        let (top, bottom) = menu.window(&st);
        let (ky, kh) = menu.add_key();
        assert!((bottom - (ky - layout::SEAM)).abs() < 0.01, "the list stops over the key");
        assert!((kh - fp::look().key).abs() < 0.01, "a module high at rest");
        let (_, _, act) = menu.hit(&st, 100.0, top + 10.0).unwrap();
        assert_eq!(act, Act::Ask);
        menu.typing = true;
        let (ky, kh) = menu.add_key();
        let kb = H - violet::keyboard::HEIGHT;
        assert!((kb - (ky + kh) - 8.0).abs() < 0.5, "8 over the keyboard: {}", kb - (ky + kh));
        menu.search = "wi".into();
        assert!(!menu.adding(&st), "something found: no key");
    }

    /// perf-8: a search that found nothing shows the bar that hands it to the agent. When its
    /// film steps and nothing else moves (the keyboard may stand open and still), only the
    /// film's rows, at the screen's width, are drawn again, and they make the screen drawn
    /// whole; with a dialog over the page, the whole screen is drawn.
    #[test]
    fn the_offer_s_film_alone_draws_only_its_rows() {
        use std::time::Duration;
        let _held = look::hold_worn();
        look::wear(Settings::default());
        let st = Status::default();
        let fonts = Fonts::faceplate();
        let mut menu = Menu::new();
        menu.search = "zz".into();
        menu.typing = true;
        let mut shown = Canvas::new(violet::W, violet::H);
        menu.draw(&mut shown, &st, &fonts);
        assert!(menu.film_rows(&st).is_none(), "nothing new to show yet");
        let wait = menu.wait().expect("the film's next step");
        assert!(wait > Duration::ZERO && wait <= Duration::from_micros(83_600), "{wait:?}");
        std::thread::sleep(wait);
        assert!(menu.tick(), "the film stepped");
        let rows = menu.film_rows(&st).expect("the film alone, the keyboard open and still");
        assert_eq!((rows.x0, rows.x1, rows.height()), (0, violet::W as i32, fp::px(size::ICON_LG)));
        shown.set_clip(rows);
        menu.draw(&mut shown, &st, &fonts);
        shown.reset_clip();
        let mut whole = Canvas::new(violet::W, violet::H);
        menu.draw(&mut whole, &st, &fonts);
        assert!(shown.px[..] == whole.px[..], "the rows drawn alone are the screen drawn whole");
        assert!(menu.film_rows(&st).is_none(), "drawn: nothing new until its next step");
        // its next step, under a dialog: the whole screen
        std::thread::sleep(menu.wait().expect("the next step"));
        assert!(menu.tick());
        assert!(menu.film_rows(&st).is_some());
        menu.dialog = Some((Dialog::new("Power off?", "", "Power off", Tone::Fault), Action::PowerOff));
        assert!(menu.film_rows(&st).is_none(), "a dialog over the page");
        menu.dialog = None;
        // a key typed with it: the whole screen
        menu.search.push('q');
        menu.film_alone = false;
        assert!(menu.film_rows(&st).is_none(), "a key typed");
    }

    /// handset.js and the shared parts: a switch thrown commits, a new choice of a segmented
    /// control ticks (the one already chosen does not), the back key presses on touch-down,
    /// and a touch beside a dialog that must be answered warns.
    #[test]
    fn switches_commit_a_new_choice_ticks_and_a_dialog_warns() {
        use violet::device::TOUCH_DOWN;
        use violet::faceplate::feel;
        let _held = look::hold_worn();
        look::wear(Settings::default());
        let st = Status::default();
        let mut menu = Menu::new();
        menu.open("Look");
        let list = menu.parts(&st);
        let (n, chosen, count) = list
            .iter()
            .enumerate()
            .find_map(|(n, p)| match p {
                Part::Seg { key, options, .. } => Some((n, options.iter().position(|o| *o == fp::look().settings.get(key)).unwrap_or(0), options.len())),
                _ => None,
            })
            .expect("a segmented control on Look");
        assert_eq!(menu.tap_feel(&st, n, chosen, &Act::Set("switchStyle", String::new())), None);
        assert_eq!(menu.tap_feel(&st, n, (chosen + 1) % count, &Act::Set("switchStyle", String::new())), Some("tick"));
        assert_eq!(menu.tap_feel(&st, 0, 0, &Act::Shield(true)), Some("commit"));
        assert_eq!(menu.tap_feel(&st, 0, 0, &Act::Open(Page::Look)), None);
        feel::record(true);
        menu.touch(&st, TOUCH_DOWN, fp::px(30.0), fp::px(60.0));
        assert!(menu.back_pressed, "pressed on the frame it goes down");
        assert_eq!(feel::take(), ["press"]);
        let f = Typography::load();
        let mut ask = Dialog::new("Delete Chess?", "It cannot be brought back.", "Delete", Tone::Fault);
        assert_eq!(ask.touch(&f, TOUCH_DOWN, 180.0, 100.0), None);
        assert_eq!(feel::take(), ["warning"]);
        feel::record(false);
    }

    /// The back key of a page and the keys of a dialog go down on the spring `press` (not 2 px
    /// in one frame) and come back on it: frames are asked for while they move, none once
    /// they rest.
    #[test]
    fn keys_go_down_and_back_on_the_press_spring_and_then_rest() {
        use std::time::Duration;
        use violet::device::{TOUCH_DOWN, TOUCH_MOVE};
        use violet::faceplate::tokens::press::TRAVEL;
        let _held = look::hold_worn();
        look::wear(Settings::default());
        let st = Status::default();
        let old = Fonts::faceplate();
        let mut cv = Canvas::new(violet::W, violet::H);
        let mut menu = Menu::new();
        menu.open("Look");
        menu.draw(&mut cv, &st, &old);
        assert!(!menu.animating(), "nothing moves before the touch");
        touch_at(&mut menu, &st, TOUCH_DOWN, 30.0, 60.0);
        assert!(menu.back_pressed);
        menu.draw(&mut cv, &st, &old);
        assert!(menu.animating(), "frames while the back key goes down");
        std::thread::sleep(Duration::from_millis(30));
        let part = menu.travel(PressKey::Back(menu.page()), true);
        assert!(part > 0.0 && part < TRAVEL, "part of the way down: {part}");
        // the finger slides off: the key comes back on its spring, then the menu rests
        touch_at(&mut menu, &st, TOUCH_MOVE, 200.0, 60.0);
        assert!(!menu.back_pressed);
        menu.draw(&mut cv, &st, &old);
        assert!(menu.animating(), "frames while it comes back");
        std::thread::sleep(Duration::from_millis(400));
        assert!(!menu.animating() && menu.travel(PressKey::Back(menu.page()), false) == 0.0);
        menu.cancel_touch();
        // a dialog's answer: down and back the same way, once it has risen
        let f = Typography::load();
        let mut ask = Dialog::new("Delete Chess?", "It cannot be brought back.", "Delete", Tone::Fault);
        ask.draw(&mut cv, &f);
        std::thread::sleep(Duration::from_millis(900));
        ask.draw(&mut cv, &f);
        assert!(!ask.moving(), "risen and still");
        let yes = ask.frames(&f).1[0] + 10.0;
        assert_eq!(ask.touch(&f, TOUCH_DOWN, 180.0, yes), None);
        ask.draw(&mut cv, &f);
        assert!(ask.moving(), "its key goes down");
        std::thread::sleep(Duration::from_millis(300));
        assert!(!ask.moving() && (ask.presses.travel(0, true) - TRAVEL).abs() < 0.05, "held down, at rest");
        ask.touch(&f, TOUCH_MOVE, 180.0, yes - 200.0);
        ask.draw(&mut cv, &f);
        assert!(ask.moving(), "it comes back");
        std::thread::sleep(Duration::from_millis(400));
        assert!(!ask.moving());
    }

    /// A back key held all the way down and tapped takes its page away: it comes back all the
    /// same, unseen, so the page opened again shows it at rest (not springing up as the page
    /// comes in). A press a drag from the edge takes away is at rest at once: the page the
    /// finger carries was drawn with it at rest.
    #[test]
    fn a_back_key_let_go_as_its_page_goes_is_at_rest_when_the_page_comes_again() {
        use std::time::{Duration, Instant};
        use violet::device::{TOUCH_DOWN, TOUCH_UP};
        use violet::faceplate::tokens::press::TRAVEL;
        let _held = look::hold_worn();
        look::wear(Settings::default());
        let st = Status::default();
        let old = Fonts::faceplate();
        let mut cv = Canvas::new(violet::W, violet::H);
        let mut menu = Menu::new();
        let wait_at_rest = |menu: &Menu, message: &str| {
            let deadline = Instant::now() + Duration::from_secs(2);
            while menu.presses.moving() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(!menu.presses.moving(), "{message}");
        };
        menu.open("Look");
        menu.draw(&mut cv, &st, &old);
        touch_at(&mut menu, &st, TOUCH_DOWN, 30.0, 60.0);
        menu.draw(&mut cv, &st, &old);
        wait_at_rest(&menu, "held all the way down");
        assert!((menu.travel(PressKey::Back(Page::Look), true) - TRAVEL).abs() < 0.05);
        touch_at(&mut menu, &st, TOUCH_UP, 30.0, 60.0);
        assert_eq!(menu.page(), Page::Root, "back to the first page");
        menu.draw(&mut cv, &st, &old);
        assert!(menu.presses.moving(), "the back key of Look comes back, unseen");
        wait_at_rest(&menu, "released key returns to rest");
        menu.open("Look");
        assert_eq!(menu.travel(PressKey::Back(menu.page()), false), 0.0, "at rest, not down");
        // a drag from the edge takes the press away
        touch_at(&mut menu, &st, TOUCH_DOWN, 30.0, 60.0);
        menu.draw(&mut cv, &st, &old);
        std::thread::sleep(Duration::from_millis(60));
        menu.cancel_touch();
        assert!(!menu.presses.moving() && menu.travel(PressKey::Back(menu.page()), false) == 0.0);
    }

    /// Round 27: the search keyboard rises and falls on the glide; a page found by search
    /// takes it away with the first page (it does not fall over the page that arrives).
    #[test]
    fn a_page_found_by_search_takes_the_keyboard_with_the_first_page() {
        use violet::device::{TOUCH_DOWN, TOUCH_UP};
        let _held = look::hold_worn();
        look::wear(Settings::default());
        let st = Status::default();
        let mut menu = Menu::new();
        menu.search = "Passcode".into();
        menu.typing = true;
        menu.keys.show();
        assert!(menu.keys.moving() && menu.kb_up() < 0.01, "it rises from the bottom edge");
        menu.keys.advance(Instant::now() + std::time::Duration::from_secs(2));
        assert!((menu.kb_up() - 1.0).abs() < 0.001);
        let (top, _) = menu.window(&st);
        let y = (0..60).map(|i| top + 4.0 * i as f32).find(|&y| matches!(menu.hit(&st, 100.0, y), Some((_, _, Act::Open(Page::Passcode))))).expect("Passcode found");
        assert_eq!(touch_at(&mut menu, &st, TOUCH_DOWN, 100.0, y), None);
        assert_eq!(touch_at(&mut menu, &st, TOUCH_UP, 100.0, y), None);
        assert_eq!((menu.page(), menu.take_slide()), (Page::Passcode, Some(true)));
        assert!(!menu.typing && !menu.keys.moving() && menu.kb_up() == 0.0);
    }

    #[test]
    fn a_touch_on_a_field_of_the_ramp_names_its_step() {
        let _held = look::hold_worn();
        look::wear(Settings::default());
        let mut menu = Menu::new();
        menu.open("colours");
        let st = Status::default();
        let (top, _) = menu.window(&st);
        // under the presets (two rows of chips) stands the ground's ramp: label (16) + 8, then two rows of seven fields
        let chips = 16.0 + 8.0 + 2.0 * (chip_size().1 + 8.0 + 16.0) + 16.0;
        let y = top + chips + 24.0 + 16.0 + 8.0 + ramp_cell() / 2.0;
        let (_, _, act) = menu.hit(&st, 12.0 + ramp_cell() / 2.0, y).unwrap();
        assert_eq!(act, Act::Set("ground", "theme".into()));
        let (_, _, act) = menu.hit(&st, 12.0 + 4.5 * (ramp_cell() + 4.0), y + ramp_cell() + 4.0).unwrap();
        assert_eq!(act, Act::Set("ground", "850".into()));
    }

    fn row_labels(part: &Part) -> Vec<String> {
        match part {
            Part::Rows { rows, .. } => rows.iter().map(|(r, _)| r.label.clone()).collect(),
            _ => Vec::new(),
        }
    }

    /// Round 26 (handset.js `app`): one application's page: its size, what it may use with a
    /// switch and a word each, the line, and Delete. The switches stand where the system says;
    /// a switch that is touched asks for the other place.
    #[test]
    fn an_application_says_what_it_may_use() {
        use violet::device::{TOUCH_DOWN, TOUCH_UP};
        let _held = look::hold_worn();
        look::wear(Settings::default());
        let installed = super::pages::parse_installed("tide\t421888\tTide table\nweather\t704512\tWeather\n");
        let may = super::pages::parse_uses("net=allow location=allow mic=deny camera=ask");
        let st = Status { installed, uses: Some(super::pages::Uses { name: "weather".into(), may }), ..Status::default() };
        assert_eq!(heading(Page::App, &st), "Weather");
        let parts = page(Page::App, &st);
        assert_eq!(parts.len(), 4);
        let Part::Rows { rows, .. } = &parts[0] else { panic!() };
        assert_eq!((rows[0].0.label.as_str(), rows[0].0.value.as_deref()), ("Size", Some("688 KB")));
        let Part::Rows { label, rows, .. } = &parts[1] else { panic!() };
        assert_eq!(*label, Some("It may use"));
        let words: Vec<(&str, &str)> = rows.iter().map(|(r, _)| (r.label.as_str(), r.caption.as_deref().unwrap())).collect();
        assert_eq!(
            words,
            [
                ("The network", "Reach other machines"),
                ("Where you are", "Read the phone\u{2019}s position"),
                ("The microphone", "Hear"),
                ("The camera", "See"),
                ("Bluetooth", "Reach devices near you"),
                ("Install applications", "Put other applications on the phone")
            ]
        );
        let acts: Vec<&Act> = rows.iter().map(|(_, a)| a).collect();
        assert_eq!(acts, [&Act::May(0, false), &Act::May(1, false), &Act::May(2, true), &Act::May(3, true), &Act::May(4, true), &Act::May(5, true)]);
        assert!(matches!(&parts[2], Part::Note(t) if t.starts_with("An application asks the first time it needs one of these.")));
        assert_eq!(row_labels(&parts[3]), ["Delete Weather"]);
        // touched, the microphone's switch asks for "allow"
        let mut menu = Menu::new();
        menu.open("apps");
        menu.app = Some("weather".into());
        menu.stack.push((Page::App, 0.0));
        let (top, _) = menu.window(&st);
        let list = menu.parts(&st);
        let (tops, _) = menu.place(&list);
        let mic = top + tops[1] + fp::t().caption.line + LABEL_GAP + rows[0].0.height(&menu.fonts, FULL) + rows[1].0.height(&menu.fonts, FULL) + 10.0;
        assert_eq!(touch_at(&mut menu, &st, TOUCH_DOWN, 300.0, mic), None);
        assert_eq!(touch_at(&mut menu, &st, TOUCH_UP, 300.0, mic), Some(Action::May("weather".into(), "mic", true)));
        // until the system tells, nothing can be turned: every switch off, every row disabled
        let unknown = Status { uses: Some(super::pages::Uses { name: "weather".into(), may: None }), ..st.clone() };
        let Part::Rows { rows, .. } = &page(Page::App, &unknown)[1] else { panic!() };
        assert!(rows.iter().all(|(r, a)| r.disabled && *a == Act::None && r.trail == Trail::Switch(0.0)));
    }

    /// Round 26 (handset.js `link`): while the shield is on, what it does is chosen under it,
    /// with the line for the chosen one; each application it froze has a row that releases it.
    #[test]
    fn the_shield_says_what_it_does_and_releases_what_it_froze() {
        use violet::device::{TOUCH_DOWN, TOUCH_UP};
        let _held = look::hold_worn();
        look::wear(Settings::default());
        let st = Status { shield_known: true, shield_on: true, shield_linked: true, shield_rules: 3, shield_mode: Some(1), frozen: vec!["Maps".into(), "Chess".into()], relay: "off".into(), ..Status::default() };
        let parts = page(Page::Link, &st);
        assert_eq!(row_labels(&parts[0]), ["Violet Shield", "Froze Maps, Chess", "Release Maps", "Release Chess", "Pair with your Mac"]);
        let Part::Rows { rows, .. } = &parts[0] else { panic!() };
        assert_eq!(rows[2].0.caption.as_deref(), Some("It runs again until your Mac says otherwise"));
        assert_eq!(rows[3].1, Act::Release("Chess".into()));
        let Part::Choice { label, options, chosen, caption, .. } = &parts[1] else { panic!("what the shield does, under it") };
        assert_eq!((*label, options.as_slice(), *chosen), ("What the shield does", &["Monitor", "Enforce", "Strict"][..], 1));
        assert_eq!(*caption, "Enforce: an application that breaks a rule is frozen until you release it.");
        assert_eq!(row_labels(&parts[2])[0], "Phone internet");
        // Strict, touched
        let mut menu = Menu::new();
        menu.open("link");
        let (top, _) = menu.window(&st);
        let list = menu.parts(&st);
        let (tops, _) = menu.place(&list);
        let y = top + tops[1] + parts::caption_style().line + LABEL_GAP + 10.0;
        assert_eq!(touch_at(&mut menu, &st, TOUCH_DOWN, 300.0, y), None);
        assert_eq!(touch_at(&mut menu, &st, TOUCH_UP, 300.0, y), Some(Action::ShieldMode(2)));
        // off, or not told: no choice
        for st in [Status { shield_on: false, ..st.clone() }, Status { shield_mode: None, ..st.clone() }] {
            assert!(!page(Page::Link, &st).iter().any(|p| matches!(p, Part::Choice { .. })));
        }
    }

    /// USB access stands after the passcode (and the fingerprint) and says On or Off; its one
    /// switch asks for the other. A phone with no cable to keep has no such row or page.
    #[test]
    fn usb_access_has_a_row_a_switch_and_plain_words() {
        let _held = look::hold_worn();
        look::wear(Settings::default());
        let off = Status { usb_here: true, ..Status::default() };
        let on = Status { usb_on: true, ..off.clone() };
        for (st, value, caption) in [(&off, "Off", "Computers are kept out"), (&on, "On", "A computer can use this phone")] {
            let root = page(Page::Root, st);
            let group = root.iter().find(|p| matches!(p, Part::Rows { .. }) && row_labels(p).iter().any(|l| l == "Passcode")).expect("the passcode's group");
            let Part::Rows { rows, .. } = group else { unreachable!() };
            let row = rows.iter().find(|(r, _)| r.label == "USB access").expect("a row");
            assert_eq!((row.0.value.as_deref(), &row.1), (Some(value), &Act::Open(Page::Usb)));
            let body = page(Page::Usb, st);
            let Part::Rows { rows, .. } = &body[0] else { panic!() };
            assert_eq!((rows[0].0.caption.as_deref(), &rows[0].1), (Some(caption), &Act::Usb(!st.usb_on)));
            assert!(names(st).contains(&("USB access".into(), Page::Usb)));
        }
        let unsaved = page(Page::Usb, &Status { usb_unsaved: true, ..off.clone() });
        assert!(matches!(&unsaved[1], Part::Note(n) if n.starts_with("Off for now. It could not be saved")));
        let none = Status::default();
        assert!(!names(&none).iter().any(|(n, _)| n == "USB access"));
        assert!(!page(Page::Root, &none).iter().any(|p| matches!(p, Part::Rows { .. }) && row_labels(p).iter().any(|l| l == "USB access")));
    }

    /// Round 26: the first row of the passcode's keys is Lock now.
    #[test]
    fn a_passcode_can_lock_now() {
        let _held = look::hold_worn();
        look::wear(Settings::default());
        let on = page(Page::Passcode, &Status { passcode: true, ..Status::default() });
        assert_eq!(row_labels(&on[1]), ["Lock now", "Change passcode", "Turn off"]);
        let Part::Rows { rows, .. } = &on[1] else { panic!() };
        assert_eq!(rows[0].1, Act::Lock);
        let off = page(Page::Passcode, &Status::default());
        assert_eq!(row_labels(&off[1]), ["Set passcode"]);
    }

    /// Round 26 (settings.js `home`): Home screen's top edge with the design's words; the accent
    /// key, withdrawn in round 29, is not there.
    #[test]
    fn home_screen_has_the_top_edge_and_no_accent_key() {
        let _held = look::hold_worn();
        look::wear(Settings::default());
        let parts = page(Page::Home, &Status::default());
        let segs: Vec<(&str, &str, &[&str])> = parts
            .iter()
            .filter_map(|p| match p {
                Part::Seg { key, label, options, .. } => Some((*key, *label, *options)),
                _ => None,
            })
            .collect();
        assert!(segs.contains(&("topEdge", "The top edge", &["glass", "frost"][..])));
        assert!(segs.contains(&("join", "Dots melt into lines", &["dots", "chosen", "slots", "strokes", "lines"][..])));
        assert!(!segs.iter().any(|(key, ..)| *key == "accentKey"));
    }

    /// Round 27: a dialog rises on the glide: never past its place.
    #[test]
    fn a_dialog_rises_without_passing_its_place() {
        let d = Dialog::new("Delete Weather?", "", "Delete", Tone::Fault);
        let mut most: f32 = 0.0;
        let start = Instant::now();
        while d.moving() && start.elapsed().as_secs_f32() < 2.0 {
            let mut rise = d.rise.borrow_mut();
            most = most.max(rise.advance(Instant::now()));
        }
        assert!(most <= 1.0 && !d.moving());
    }

    /// A busy lamp steps twice a second: the page asks for a frame when it steps, and none
    /// between (it was a frame every frame while one was shown).
    #[test]
    fn a_busy_lamp_asks_for_a_frame_only_when_it_steps() {
        let _held = look::hold_worn();
        look::wear(Settings::default());
        let st = Status { shield_known: true, shield_on: true, ..Status::default() };
        let mut menu = Menu::new();
        menu.open("link");
        let mut cv = Canvas::new(violet::W, violet::H);
        menu.draw(&mut cv, &st, &Fonts::faceplate());
        assert!(menu.blinking.get(), "Waiting for your Mac: a busy lamp");
        assert!(!menu.animating());
        let wait = menu.wait().expect("a wait until it steps");
        assert!(wait <= std::time::Duration::from_millis(BLINK_MS as u64 / 2 + 1));
    }

    #[test]
    fn qemu_test_targets_hit_expected_rows() {
        let _held = look::hold_worn();
        look::wear(Settings::default());
        let st = Status::default();
        let mut menu = Menu::new();
        assert!(parts::back_hit(100.0 / fp::SCALE, 113.0 / fp::SCALE));
        assert!(matches!(menu.hit(&st, 180.0, 388.0 / fp::SCALE), Some((_, _, Act::System(Section::Wifi)))));
        assert!(matches!(menu.hit(&st, 180.0, 1014.0 / fp::SCALE), Some((_, _, Act::Open(Page::Apps)))));
        let (_, max_root) = menu.range(&st);
        menu.stack.last_mut().unwrap().1 = max_root;
        assert!(matches!(menu.hit(&st, 180.0, (2166.0 - 1068.0) / fp::SCALE), Some((_, _, Act::Open(Page::Time)))));
        menu.open("time");
        let (_, max_time) = menu.range(&st);
        menu.stack.last_mut().unwrap().1 = max_time;
        assert!(matches!(menu.hit(&st, 180.0, 1122.0 / fp::SCALE), Some((_, _, Act::City(16)))));
    }

    #[test]
    fn mobile_data_page_about_row_and_notice_behave_cleanly() {
        let _held = look::hold_worn();
        look::wear(Settings::default());
        let mut st = Status::default();
        pages::cellular_status_parse(
            &mut st,
            "available=1 enabled=1 probe=0 default=1 state=online sim=ready reg=home ps=1 rat=lte bars=3 rsrp=-95 rssi=-70 plmn=310-260 carrier=542d4d6f62696c65 apn=fast.t-mobile.com ip=v6 wds=2 clat=1 mtu=1420 v4=192.0.0.4 wds_err=0 iccid=89012600001234\n",
        );
        let root_rows = page(Page::Root, &st);
        assert!(matches!(&root_rows[0], Part::Rows { rows, .. } if rows.iter().any(|(r, a)| r.label == "Mobile data" && *a == Act::Open(Page::Cellular))));
        let about = page(Page::About, &st);
        assert!(matches!(&about[1], Part::Rows { rows, .. } if rows.iter().any(|(r, _)| r.label == "Mobile data" && r.value.as_deref() == Some("T-Mobile \u{00b7} LTE"))));
        let cell = page(Page::Cellular, &st);
        assert!(cell.iter().any(|p| matches!(p, Part::Note(msg) if *msg == "Data only \u{2014} no voice calls, SMS, or 911")));
        let value = |parts: &[Part], label: &str| {
            parts
                .iter()
                .find_map(|p| match p {
                    Part::Rows { rows, .. } => rows.iter().find(|(r, _)| r.label == label).map(|(r, _)| r.value.clone()),
                    _ => None,
                })
                .flatten()
        };
        // (9 Dec) what the radio knows, in the design's rows
        assert_eq!(value(&cell, "Carrier").as_deref(), Some("T-Mobile"));
        assert_eq!(value(&cell, "Network").as_deref(), Some("LTE"));
        assert_eq!(value(&cell, "Signal").as_deref(), Some("good \u{b7} -95 dBm"));
        assert_eq!(value(&cell, "Access point").as_deref(), Some("fast.t-mobile.com"));
        assert_eq!(value(&cell, "SIM").as_deref(), Some("ready \u{b7} \u{2026}1234"));
        st.cell_default = false;
        let standby = page(Page::Cellular, &st);
        assert_eq!(value(&standby, "Network").as_deref(), Some("LTE \u{b7} standing by"));
        st.cell_default = true;
        let mut menu = Menu::new();
        menu.open("cellular");
        let mut cv = Canvas::new(violet::W, violet::H);
        menu.draw(&mut cv, &st, &Fonts::faceplate());

        // When Mobile data is turned OFF, stale clat/v4 fields must not show in Address.
        let mut off_st = st.clone();
        off_st.cell_enabled = false;
        off_st.cell_state = "idle".into();
        assert_eq!(value(&page(Page::Apn, &off_st), "Address").as_deref(), Some("Disconnected"));
        assert_eq!(value(&page(Page::Apn, &st), "Address").as_deref(), Some("IPv6 + 464XLAT (192.0.0.4)"));

        // Access point: the three access points are rows, the one in use checked, each touched
        // chooses it (upstream's preset, CellularApnPreset)
        let mut menu = Menu::new();
        menu.open("apn");
        let (top, bottom) = menu.window(&st);
        let mut found = Vec::new();
        let mut y = top;
        while y < bottom {
            if let Some((_, _, Act::Choose("apnPreset", i))) = menu.hit(&st, 180.0, y) {
                if found.last() != Some(&i) {
                    found.push(i);
                }
            }
            y += 2.0;
        }
        assert_eq!(found, [0, 1, 2]);
        let apn = page(Page::Apn, &st);
        let checked: Vec<bool> = apn
            .iter()
            .find_map(|p| match p {
                Part::Rows { label: Some("Which one"), rows, .. } => Some(rows.iter().map(|(r, _)| r.trail == Trail::Check(true)).collect()),
                _ => None,
            })
            .unwrap();
        assert_eq!(checked, [false, true, false]);
    }

    /// The phone as the owner has it: Studio.
    fn studio_worn() {
        look::wear(look::settings_from(&[("form", "studio"), ("look", "Studio"), ("theme", "studio"), ("seam", "4"), ("switchStyle", "soft")]));
    }

    fn online() -> Status {
        let mut st = Status::default();
        pages::cellular_status_parse(
            &mut st,
            "available=1 enabled=1 probe=0 default=1 state=online sim=ready reg=home ps=1 rat=lte bars=3 rsrp=-84 rssi=-70 plmn=310-260 carrier=542d4d6f62696c65 apn=fast.t-mobile.com ip=v6 wds=2 clat=1 mtu=1420 v4=192.0.0.4 wds_err=0 iccid=89012600001234\n",
        );
        st
    }

    /// The first part of a page and the line of every row of a list, by label.
    fn row_value(parts: &[Part], label: &str) -> Option<String> {
        parts.iter().find_map(|p| match p {
            Part::Rows { rows, .. } => rows.iter().find(|(r, _)| r.label == label).map(|(r, _)| r.value.clone().unwrap_or_default()),
            _ => None,
        })
    }

    /// Every action a touch on a page hands Settings, from the top of its window to its foot,
    /// the page scrolled as far as it goes as well.
    fn acts_on(menu: &mut Menu, st: &Status) -> Vec<Act> {
        let mut out = Vec::new();
        let (_, most) = menu.range(st);
        for scroll in [0.0, most] {
            menu.stack.last_mut().unwrap().1 = scroll;
            let (top, bottom) = menu.window(st);
            let mut y = top;
            while y < bottom {
                if let Some((_, _, act)) = menu.hit(st, 180.0, y) {
                    if !out.contains(&act) {
                        out.push(act);
                    }
                }
                y += 2.0;
            }
        }
        menu.stack.last_mut().unwrap().1 = 0.0;
        out
    }

    /// (9 Dec, handoff owner-cell) Mobile data in Studio: first among the connections with the
    /// signal and "T-Mobile · LTE"; its page opens on the figure (the signal: the phone counts no
    /// bytes), the two switches, The network, and the connection test.
    #[test]
    fn mobile_data_opens_on_its_figure_and_the_network() {
        let _held = look::hold_worn();
        studio_worn();
        let st = online();
        let root = page(Page::Root, &st);
        let Part::Rows { rows, label: None, .. } = &root[1] else { panic!("the connections") };
        assert_eq!((rows[0].0.label.as_str(), rows[0].0.icon, rows[0].0.value.as_deref()), ("Mobile data", Some("signal"), Some("T-Mobile \u{b7} LTE")));
        assert_eq!(rows[1].0.label, "Wi-Fi");
        let cell = page(Page::Cellular, &st);
        assert!(matches!(&cell[0], Part::Figure { value, unit, say } if value == "-84" && unit == "dBm" && say == "the signal now, good \u{b7} T-Mobile"));
        assert_eq!(row_labels(&cell[1]), ["Mobile data", "Roaming"]);
        assert!(matches!(&cell[2], Part::Rows { label: Some("The network"), .. }));
        assert_eq!(row_labels(&cell[2]), ["Carrier", "Network", "Signal", "Access point", "SIM"]);
        assert_eq!(row_labels(&cell[3]), ["Test the connection"]);
        // the figure measures as the design's: 24, the figure 64, 6, its line, 32
        let menu = Menu::new();
        assert_eq!(menu.height(&cell[0]), 146.0);
        // the radio without its signal yet: the network's name; no SIM: what to do
        let mut quiet = st.clone();
        quiet.cell_rsrp = 0;
        assert!(matches!(&page(Page::Cellular, &quiet)[0], Part::Figure { value, unit, .. } if value == "T-Mobile" && unit.is_empty()));
        quiet.cell_sim = "absent".into();
        let none = page(Page::Cellular, &quiet);
        assert!(matches!(&none[0], Part::Figure { value, say, .. } if value == "\u{2013}" && say == "put a SIM in to use mobile data"));
        assert!(!none.iter().any(|p| matches!(p, Part::Rows { label: Some("The network"), .. })), "no SIM, no network to list");
        // every row there is touched: the switch, Roaming, Access point, the test
        let mut menu = Menu::new();
        menu.open("cellular");
        let acts = acts_on(&mut menu, &st);
        for want in [Act::Cellular(false), Act::Roaming, Act::Open(Page::Apn), Act::Open(Page::NetTest)] {
            assert!(acts.contains(&want), "{want:?} in {acts:?}");
        }
        let mut cv = Canvas::new(violet::W, violet::H);
        menu.draw(&mut cv, &st, &Fonts::faceplate());
    }

    /// (9 Dec, handoff owner-nettest) The connection test: opening its page runs it; the figure
    /// is the speed down, the rows what it checked; without a network it says what to turn on.
    #[test]
    fn the_connection_test_runs_when_opened_and_says_what_it_found() {
        use super::super::nettest::{Outcome, Step};
        let _held = look::hold_worn();
        studio_worn();
        let mut st = online();
        st.net = Outcome { running: false, started: true, names: Step::Took(21), trip: Step::Took(48), page: Step::Took(180), down: Some(304) };
        let test = page(Page::NetTest, &st);
        assert!(matches!(&test[0], Part::Figure { value, unit, say } if value == "30" && unit == "Mbps" && say == "down, the speed a page loads at"));
        assert_eq!(row_labels(&test[1]), ["The network", "Names", "A page", "Round trip"]);
        assert_eq!(row_value(&test, "The network").as_deref(), Some("T-Mobile, LTE"));
        assert_eq!(row_value(&test, "Names").as_deref(), Some("found \u{b7} 21 ms"));
        assert_eq!(row_value(&test, "A page").as_deref(), Some("loaded \u{b7} 180 ms"));
        assert_eq!(row_value(&test, "Round trip").as_deref(), Some("48 ms"));
        assert_eq!(row_labels(&test[2]), ["Test again"]);
        // on Wi-Fi, the network is its name; the speed not read: the page's time
        st.cell_default = false;
        st.wifi_up = true;
        st.wifi = "Studio".into();
        st.net.down = None;
        let test = page(Page::NetTest, &st);
        assert_eq!(row_value(&test, "The network").as_deref(), Some("Wi-Fi, Studio"));
        assert!(matches!(&test[0], Part::Figure { value, unit, .. } if value == "180" && unit == "ms"));
        // still running: what has not been found yet waits
        st.net = Outcome { running: true, started: true, names: Step::Took(21), ..Outcome::default() };
        let test = page(Page::NetTest, &st);
        assert!(matches!(&test[0], Part::Figure { say, .. } if say == "testing it now"));
        assert_eq!(row_value(&test, "A page").as_deref(), Some("\u{2026}"));
        // nothing carries data
        let mut off = Status::default();
        off.wifi = "Not connected".into();
        let none = page(Page::NetTest, &off);
        assert!(matches!(&none[0], Part::Figure { value, say, .. } if value == "\u{2013}" && say == "turn on Wi-Fi or mobile data"));
        assert!(!has_network(&off) && has_network(&st));
        // its row on Mobile data opens it and runs it; Test again runs it again
        let mut menu = Menu::new();
        menu.open("cellular");
        let st = online();
        let (_, most) = menu.range(&st);
        menu.stack.last_mut().unwrap().1 = most;
        let (top, bottom) = menu.window(&st);
        let y = (0..((bottom - top) as i32)).map(|d| top + d as f32).find(|&y| matches!(menu.hit(&st, 180.0, y), Some((_, _, Act::Open(Page::NetTest))))).expect("the row");
        assert_eq!(touch_at(&mut menu, &st, violet::device::TOUCH_DOWN, 180.0, y), None);
        assert_eq!(touch_at(&mut menu, &st, violet::device::TOUCH_UP, 180.0, y), Some(Action::NetTest));
        assert_eq!(menu.page(), Page::NetTest);
        assert!(acts_on(&mut menu, &st).contains(&Act::Retest));
    }

    /// (9 Dec, handoff owner-privacy) Privacy: all permissions the system asks for, in the
    /// design's order and words; each with the applications answered, a switch on for those
    /// allowed (off takes it back) and off for those refused (on lets them ask again); a group
    /// nobody has asked for says so; a system that does not tell says that.
    #[test]
    fn privacy_lists_who_was_allowed_each_permission() {
        let _held = look::hold_worn();
        studio_worn();
        let mut st = Status::default();
        st.installed = pages::parse_installed("rounds\t2048\tRounds\n");
        st.consents = pages::parse_consents("compass location=allow\nrecorder mic=allow\nrounds net=allow jit=deny usb-serial=allow\n", &st.installed);
        let parts = page(Page::Privacy, &st);
        let groups: Vec<&str> = parts
            .iter()
            .filter_map(|p| match p {
                Part::Rows { label, .. } => *label,
                Part::Quiet { label, .. } => Some(*label),
                _ => None,
            })
            .collect();
        assert_eq!(groups, ["Where you are", "Microphone", "Camera", "The internet", "Bluetooth", "Install apps", "Run code it writes", "The paired agent", "USB serial port"]);
        let Part::Rows { rows, .. } = &parts[8] else { panic!("USB serial port") };
        assert_eq!((rows[0].0.trail, &rows[0].1), (Trail::Switch(1.0), &Act::Grant("rounds".into(), "usb-serial", false)));
        assert_eq!(row_labels(&parts[0]), ["Compass"]);
        assert!(matches!(&parts[2], Part::Quiet { label: "Camera", line: "No app has asked" }));
        let Part::Rows { rows, .. } = &parts[6] else { panic!("Run code it writes") };
        assert_eq!((rows[0].0.trail, &rows[0].1), (Trail::Switch(0.0), &Act::Grant("rounds".into(), "jit", true)));
        let Part::Rows { rows, .. } = &parts[3] else { panic!("The internet") };
        assert_eq!((rows[0].0.trail, &rows[0].1), (Trail::Switch(1.0), &Act::Grant("rounds".into(), "net", false)));
        // a switch thrown hands Settings the answer to give the system
        let mut menu = Menu::new();
        menu.open("privacy");
        let (top, bottom) = menu.window(&st);
        let y = (0..((bottom - top) as i32)).map(|d| top + d as f32).find(|&y| matches!(menu.hit(&st, 180.0, y), Some((_, _, Act::Grant(..))))).expect("Compass' switch");
        assert_eq!(touch_at(&mut menu, &st, violet::device::TOUCH_DOWN, 300.0, y), None);
        assert_eq!(touch_at(&mut menu, &st, violet::device::TOUCH_UP, 300.0, y), Some(Action::Consent("compass".into(), "location", false)));
        let mut cv = Canvas::new(violet::W, violet::H);
        menu.draw(&mut cv, &st, &Fonts::faceplate());
        // the first page opens it, and it reads who was allowed what
        let root = page(Page::Root, &st);
        assert!(root.iter().any(|p| matches!(p, Part::Rows { rows, .. } if rows.iter().any(|(r, a)| r.label == "Privacy" && *a == Act::Open(Page::Privacy)))));
        st.consents = None;
        assert!(matches!(page(Page::Privacy, &st).as_slice(), [Part::Note(_)]));
    }

    #[test]
    fn about_device_name_omits_moto_branding() {
        assert_eq!(device_name(), "Violet phone");
        let mut menu = Menu::new();
        menu.open("about");
        let parts = menu.parts(&Status::default());
        let dev = parts
            .iter()
            .find_map(|p| match p {
                Part::Rows { rows, .. } => rows.iter().find(|(r, _)| r.label == "Device").and_then(|(r, _)| r.value.clone()),
                _ => None,
            })
            .expect("Device row in Settings -> About");
        assert_eq!(dev, "Violet phone");
    }

    /// Studio keeps Applications available. Look and Colours stay hidden.
    /// Bluetooth and Hotspot open the page of what is not built yet, whose
    /// name says so and whose one key hands it to the agent.
    #[test]
    fn studio_leaves_out_what_does_not_work_yet() {
        let _held = look::hold_worn();
        look::wear(look::settings_from(&[("form", "studio"), ("look", "Studio"), ("theme", "studio")]));
        let st = Status::default();
        let acts: Vec<Act> = page(Page::Root, &st).into_iter().flat_map(|p| match p { Part::Rows { rows, .. } => rows.into_iter().map(|(_, a)| a).collect(), _ => Vec::new() }).collect();
        for gone in [Page::Look, Page::Colours] {
            assert!(!acts.contains(&Act::Open(gone)), "{gone:?} is not on Studio's first page");
        }
        assert!(acts.contains(&Act::Open(Page::Apps)), "Applications remains reachable in Studio");
        assert!(acts.contains(&Act::Open(Page::Bluetooth)) && acts.contains(&Act::Open(Page::Hotspot)));
        for (at, name) in [(Page::Bluetooth, "Bluetooth"), (Page::Hotspot, "Hotspot")] {
            assert_eq!(heading(at, &st), format!("{name} is not built yet."));
            let mut menu = Menu::new();
            menu.stack.push((at, 0.0));
            assert!(menu.parts(&st).is_empty() && menu.animating(), "{name}: drawn whole, its picture and ring moving");
            // Build with Violet: the Store's key, 8 in, 24 over the foot
            let key = ask::ask_layout(1).0[0];
            assert_eq!(menu.hit(&st, 180.0, key + 30.0), Some((0, 0, Act::BuildPart(name))));
            assert_eq!(menu.hit(&st, 180.0, key - 30.0), None);
            let mut cv = Canvas::new(violet::W, violet::H);
            menu.draw(&mut cv, &st, &Fonts::faceplate());
            // the key is black in the middle of its foot
            assert_eq!(cv.px[fp::px(key + 5.0) as usize * violet::W + fp::px(180.0) as usize] & 0xFFFFFF, 0);
        }
        // the system's own form keeps them all, and its Bluetooth
        look::wear(Settings::default());
        assert_eq!(heading(Page::Hotspot, &st), "Hotspot");
        let acts: Vec<Act> = page(Page::Root, &st).into_iter().flat_map(|p| match p { Part::Rows { rows, .. } => rows.into_iter().map(|(_, a)| a).collect(), _ => Vec::new() }).collect();
        assert!(acts.contains(&Act::Open(Page::Look)) && acts.contains(&Act::Open(Page::Apps)) && acts.contains(&Act::System(Section::Bluetooth)));
    }

    /// (9 Dec, faceplate 8332971, item 49) Studio's slider: 56 high; pulled past an end it
    /// stretches toward the pull, 10 at the most; held, it greys and grows on the press spring.
    #[test]
    fn studio_s_slider_stretches_and_is_held() {
        use violet::faceplate::studio::{slider_stretch, PRESSED, TILE};
        assert_eq!(SLIDER_H, 56.0);
        assert_eq!(slider_stretch(0.0), 0.0);
        assert!(slider_stretch(60.0) > 6.0 && slider_stretch(60.0) < 6.4 && slider_stretch(-6000.0) > -10.001 && slider_stretch(-6000.0) < -9.99);
        let _held = look::hold_worn();
        look::wear(look::settings_from(&[("form", "studio"), ("look", "Studio"), ("theme", "studio")]));
        let st = Status { brightness: 50, ..Status::default() };
        let fonts = Fonts::faceplate();
        let mut menu = Menu::new();
        menu.open("display");
        let y = (0..800).map(|y| y as f32).find(|&y| menu.slider_under(&st, y).is_some()).expect("the brightness") + 28.0;
        let tone = |menu: &Menu| {
            let mut c = Canvas::new(violet::W, violet::H);
            menu.draw(&mut c, &st, &fonts);
            // the track at the right end, beside the value
            c.px[fp::px(y) as usize * violet::W + fp::px(340.0) as usize]
        };
        assert_eq!(tone(&menu), TILE);
        touch_at(&mut menu, &st, violet::device::TOUCH_DOWN, 300.0, y);
        let t0 = Instant::now();
        // (it grows on the press spring as it is drawn: frames for 0.4 s)
        while t0.elapsed() < std::time::Duration::from_millis(400) {
            let _ = tone(&menu);
        }
        assert_eq!(tone(&menu), PRESSED, "held, the finger's grey");
        touch_at(&mut menu, &st, violet::device::TOUCH_UP, 300.0, y);
    }
}
