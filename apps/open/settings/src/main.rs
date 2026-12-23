//! Settings: Wi-Fi, Bluetooth, the phone link (Violet Shield and Phone
//! internet), the clock's city, the applications Violet Agent built, the
//! passcode, power off, and About. Everything but Wi-Fi, Bluetooth and Updates
//! is a page of the Faceplate menu (faceplate.rs).
mod bluetooth;
mod fingerprint;
mod pages;
mod faceplate;
mod wifi;
mod wifi_ui;
mod fetch;
mod nettest;
mod updates;
mod studio;

use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};

use pages::{Section, Status};
use violet::device::{TOUCH_DOWN, TOUCH_MOVE, TOUCH_UP};
use violet::{Canvas, Fonts, Screen, CITIES};

/// Settings' saved Phone Internet choice, which the runtime restores after a
/// restart (runtime/open/wifi.rs): "on CODE" or "off CODE".
const RELAY_SAVED: &str = "/data/relay";

fn new_code() -> String {
    let mut bytes = [0u8; 6];
    if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
        use std::io::Read;
        let _ = f.read_exact(&mut bytes);
    }
    bytes.iter().map(|b| format!("{b:02X}")).collect()
}

/// The page another app asked Settings to open at ("ui.settings", an in-RAM
/// setting; Home sets "wifi", "updates", or "updates-start"), taken once.
/// Returns `(section, auto_start_update)`.
fn requested_section() -> Option<(Section, bool)> {
    let asked = violet::sys("get ui.settings");
    let res = match asked.trim() {
        "wifi" => (Section::Wifi, false),
        "fingerprint" => (Section::Fingerprint, false),
        "updates" => (Section::Updates, false),
        "updates-start" => (Section::Updates, true),
        _ => return None,
    };
    let _ = violet::sys("set ui.settings -");
    Some(res)
}

fn status() -> Status {
    let sh = violet::fields(&violet::sys("shield"));
    let bt = violet::fields(&violet::sys("bluetooth"));
    let st = violet::fields(&violet::sys("status"));
    let pw = violet::fields(&violet::sys("power"));
    let percent = |v: Option<&String>| v.and_then(|v| v.parse().ok()).filter(|b| (0..=100).contains(b));
    // what the shield does is asked only while it is on: the page shows it then alone
    let on = sh.get("on").is_some_and(|v| v == "1");
    let screen = violet::fields(&violet::sys("screen-access status"));
    let usb = violet::fields(&violet::sys("usb"));
    let (fp_ready, fp_enrolled, fp_unlock) = fingerprint::probe_summary();
    let mut out = Status {
        shield_mode: if on { pages::parse_shield_mode(&violet::sys("shield-mode")) } else { None },
        uses: None,
        usb_phase: st.get("usb_phase").and_then(|s| s.parse().ok()),
        wifi: wifi::App::summary(),
        vpn: violet::sys("vpn status").trim().into(),
        bt_on: bt.get("on").is_some_and(|v| v == "1"),
        bt_open: bt.get("open").is_some_and(|v| v == "1"),
        bt_bonds: bt.get("bonds").and_then(|v| v.parse().ok()).unwrap_or(0),
        shield_known: sh.contains_key("linked"),
        shield_on: sh.get("on").is_some_and(|v| v == "1"),
        shield_linked: sh.get("linked").is_some_and(|v| v == "1"),
        shield_rules: sh.get("rules").and_then(|v| v.parse().ok()).unwrap_or(0),
        frozen: sh.get("frozen").filter(|v| *v != "-").map(|v| v.split(',').map(String::from).collect()).unwrap_or_default(),
        relay: String::new(),
        relay_failure: 0,
        relay_on: false,
        code: String::new(),
        battery: percent(st.get("battery")).or_else(|| percent(pw.get("battery"))).unwrap_or(-1),
        charge: pw.get("charge").cloned().unwrap_or_default(),
        volume: st.get("volume").and_then(|v| v.parse().ok()).unwrap_or(-1),
        brightness: violet::sys("brightness").trim().parse::<u8>().ok().filter(|&b| b <= 100).unwrap_or(100),
        city: violet::sys("get time.city").parse().ok().filter(|&n: &usize| n < CITIES.len()).unwrap_or(0),
        clock_set: violet::time::network_time().is_some(),
        minute: violet::time::now_utc() / 60,
        installed: pages::parse_installed(&violet::sys("installed")),
        passcode: violet::fields(&violet::sys("passcode")).get("set").is_some_and(|v| v == "1"),
        fp_ready,
        fp_enrolled,
        fp_unlock,
        update_ready: false,
        agent_paired: violet::sys("get agent.ui").starts_with("1|"),
        usb_here: usb.get("here").is_some_and(|v| v == "1"),
        usb_on: usb.get("on").is_some_and(|v| v == "1"),
        screen_access: screen.get("on").is_some_and(|v| v == "1"),
        screen_pair_ready: screen.get("paired").is_some_and(|v| v == "1"),
        screen_save_failed: screen.get("save_failed").is_some_and(|v| v == "1"),
        relay_at: faceplate::relay_host(&violet::sys("get relay")),
        wifi_up: violet::wifi::state().connected != 0,
        ..Status::default()
    };
    out.meter_allowed = violet::fields(&violet::sys("meter")).get("allowed").map(|s| s == "1");
    pages::cellular_status_parse(&mut out, &violet::sys("cellular"));
    out
}

fn relay_state(s: &mut Status) {
    let r = violet::fields(&violet::sys("relay"));
    s.relay = r.get("state").cloned().unwrap_or_else(|| "unavailable".into());
    s.relay_failure = r.get("failure").and_then(|v| v.parse().ok()).unwrap_or(0);
}

struct App {
    menu: faceplate::Menu,
    section: Section,
    status: Status,
    wifi: wifi::App,
    bt: bluetooth::App,
    updates: updates::App,
    fp: fingerprint::App,
    code: String,
    relay_on: bool,
    /// The system's keypad was asked to set or remove the passcode: what it was before.
    passcode_asked: Option<(&'static str, bool)>,
    screen_access_asked: bool,
    /// USB access went off and that was not saved.
    usb_unsaved: bool,
    /// The connection test (Settings › Mobile data › Test the connection).
    test: nettest::Test,
}

impl App {
    /// Keep the choice and the code; false when /data could not take them.
    fn keep_relay(&self) -> bool {
        let text = format!("{} {}\n", if self.relay_on { "on" } else { "off" }, self.code);
        std::fs::write(RELAY_SAVED, text).is_ok()
    }

    fn save_relay(&mut self) {
        if !self.keep_relay() {
            self.menu.tell("Could not save the code", "");
        }
    }

    fn go(&mut self, section: Section) {
        println!("settings: {:?}", section);
        self.section = section;
        if section == Section::Menu {
            self.menu.reset();
        }
        self.refresh();
        if section == Section::Wifi {
            self.wifi.enter();
        }
        if section == Section::Bluetooth {
            self.bt.enter();
        } else {
            self.bt.leave();
        }
        if section == Section::Updates {
            self.updates.enter();
        }
        if section == Section::Fingerprint {
            self.fp.enter(self.status.passcode);
        } else {
            self.fp.leave();
        }
    }

    fn refresh(&mut self) {
        self.status = status();
        if self.status.screen_save_failed {
            self.menu.tell("Screen access stayed off", "The permission could not be saved");
        }
        if self.section == Section::Menu {
            relay_state(&mut self.status);
        }
        // the application whose page is open: what it may use
        self.status.uses = self.menu.app().map(|name| pages::Uses { may: pages::parse_uses(&violet::sys(&pages::uses_command(&name))), name });
        self.usb_unsaved &= !self.status.usb_on;
        self.status.usb_unsaved = self.usb_unsaved;
        self.status.relay_on = self.relay_on;
        self.status.code = self.code.clone();
        self.status.update_ready = self.updates.ready();
        self.status.net = self.test.outcome();
        // Privacy open: every application's answers (runtime/open/manifest.rs `consents`)
        if self.menu.on_privacy() {
            self.status.consents = pages::parse_consents(&violet::sys("consents"), &self.status.installed);
        }
    }

    /// What a touch on the menu asked for.
    fn act(&mut self, action: faceplate::Action) {
        use faceplate::Action;
        match action {
            Action::System(section) => self.go(section),
            Action::Brightness(pct) => self.set_brightness(pct),
            Action::OpenAgent => {
                let _ = violet::sys("open /apps/agent");
            }
            Action::UnpairAgent => {
                let answer = violet::sys("agent-unpair");
                if answer.trim() == "ok" {
                    let _ = violet::sys("open /apps/agent");
                } else {
                    self.menu.tell("Could not unpair", "Try again in a moment");
                }
            }
            Action::VpnOpen => {
                let answer = violet::sys("open /apps/wireguard");
                if answer.trim().starts_with("error") { self.menu.tell("WireGuard is unavailable", ""); }
            }
            Action::VpnStop => {
                if violet::sys("vpn stop").trim() != "ok" { self.menu.tell("Could not disconnect VPN", ""); }
                self.refresh();
            }
            Action::Sound => self.refresh(),
            Action::Shield(on) => {
                let answer = violet::sys(if on { "shield-link on" } else { "shield-link off" });
                println!("settings: Violet Shield {} -> {answer}", if on { "on" } else { "off" });
                match answer.as_str() {
                    "ok saved" => {}
                    "ok unsaved" => self.menu.tell("Could not save", "this lasts until a restart"),
                    _ => self.menu.tell("Could not change Violet Shield", ""),
                }
                self.refresh();
            }
            Action::ScreenAccess(on) => {
                let answer = violet::sys(if on { "screen-access on" } else { "screen-access off" });
                match answer.as_str() {
                    "pending" => self.screen_access_asked = true,
                    "ok" => {}
                    "error revocation not saved" => self.menu.tell("Screen access is off for now", "Could not save Off for the next restart"),
                    "error pair first" => self.menu.tell("Pair Violet Agent with your Mac first", ""),
                    _ => self.menu.tell("Could not change screen access", "Try again in a moment"),
                }
                self.refresh();
            }
            // On is Display's question, over this screen: what came of it is read when Settings is
            // in front again. Off needs nothing.
            Action::Usb(on) => {
                let answer = violet::sys(if on { "usb on" } else { "usb off" });
                println!("settings: usb access {} -> {answer}", if on { "on" } else { "off" });
                match answer.as_str() {
                    "ok" => self.usb_unsaved = false,
                    "ok pending" => {}
                    "error not saved" => self.usb_unsaved = true,
                    "error no storage" => self.menu.tell("Could not change USB access", "This phone has no storage to keep it on"),
                    _ => self.menu.tell("Could not change USB access", "Try again in a moment"),
                }
                self.refresh();
            }
            Action::Relay(on) => {
                let answer = if on { violet::sys(&format!("relay on {}", self.code)) } else { violet::sys("relay off") };
                if answer == "ok" {
                    self.relay_on = on;
                    self.save_relay();
                    println!("settings: phone internet {}", if on { "on" } else { "off" });
                } else {
                    self.menu.tell("The radio is busy", "try again in a moment");
                }
                self.refresh();
            }
            Action::Meter(on) => {
                let answer = violet::sys(if on { "meter allow" } else { "meter revoke" });
                if answer == violet::TOUCH_THE_PHONE {
                    let (title, note) = violet::A_HAND_LINES;
                    self.menu.tell(title, note);
                } else if answer != "ok" {
                    self.menu.tell("Could not save permission", "Try again in a moment");
                }
                self.refresh();
            }
            Action::Cellular(on) => {
                let answer = violet::sys(if on { "cellular on" } else { "cellular off" });
                println!("settings: cellular {} -> {answer}", if on { "on" } else { "off" });
                if answer != "ok" {
                    self.menu.tell("Could not change Mobile data", "");
                }
                self.refresh();
            }
            Action::CellularApnPreset(i) => {
                let cmd = match i {
                    1 => "cellular apn fast.t-mobile.com v6",
                    2 => "cellular apn wholesale v4",
                    _ => "cellular apn auto",
                };
                if violet::sys(cmd) != "ok" {
                    self.menu.tell("Could not update APN", "");
                }
                self.refresh();
            }
            Action::CellularIpFamily(i) => {
                let fam = match i {
                    1 => "v4v6",
                    2 => "v4",
                    _ => "v6",
                };
                let apn = if self.status.cell_apn.is_empty() { "fast.t-mobile.com" } else { &self.status.cell_apn };
                if violet::sys(&format!("cellular apn {apn} {fam}")) != "ok" {
                    self.menu.tell("Could not update IP version", "");
                }
                self.refresh();
            }
            Action::NewCode => {
                self.code = new_code();
                self.save_relay();
                self.refresh();
            }
            Action::City(i) => {
                if violet::sys(&format!("set time.city {i}")) == "ok" {
                    self.status.city = i;
                    println!("settings: time city {}", CITIES[i]);
                }
            }
            Action::RestoreHome(name) => {
                let answer = violet::sys(&format!("set home.restore {name}"));
                if answer == "ok" {
                    let opened = violet::sys("home");
                    if opened != "ok" {
                        self.menu.tell("Could not open Home", opened.trim());
                    }
                } else {
                    self.menu.tell("Could not show the app on Home", answer.trim());
                }
            }
            Action::Uninstall(names) => {
                for name in &names {
                    let answer = violet::sys(&format!("uninstall {name}"));
                    println!("settings: uninstall {name} -> {answer}");
                    if answer != "ok" {
                        let title = self.status.installed.iter().find(|a| &a.name == name).map_or(name.clone(), |a| a.title.clone());
                        self.menu.tell(format!("Could not delete {title}"), answer.trim());
                    }
                }
                self.refresh();
                // its own page goes when the application has gone (handset.js `appdel`)
                if self.menu.app().is_some_and(|open| !self.status.installed.iter().any(|a| a.name == open)) {
                    self.menu.back();
                    self.refresh();
                }
            }
            Action::App => self.refresh(),
            Action::May(name, cap, allow) => {
                let answer = violet::sys(&pages::may_command(&name, cap, allow));
                println!("settings: {name} may use {cap}: {allow} -> {answer}");
                self.refresh();
            }
            Action::ShieldMode(i) => {
                let (_, word, _) = pages::SHIELD_MODES[i.min(pages::SHIELD_MODES.len() - 1)];
                let answer = violet::sys(&format!("shield-mode {word}"));
                println!("settings: shield mode {word} -> {answer}");
                match answer.as_str() {
                    "ok saved" => {}
                    "ok unsaved" => self.menu.tell("Could not save", "this lasts until a restart"),
                    _ => self.menu.tell("Could not change Violet Shield", ""),
                }
                self.refresh();
            }
            Action::Release(name) => {
                let answer = violet::sys(&format!("shield-release {name}"));
                println!("settings: release {name} -> {answer}");
                // (handset.js `release`: the notice "{name} · runs again")
                if answer == "ok" {
                    self.menu.tell(name, "runs again");
                } else {
                    self.menu.tell(format!("Could not release {name}"), "");
                }
                self.refresh();
            }
            Action::Lock => {
                // the system's lock screen takes the screen (sysui.rs: Settings in front)
                let answer = violet::sys("lock");
                println!("settings: lock now -> {answer}");
            }
            // The runtime takes the screen and asks for the digits itself; Settings hears
            // FOCUS_GAINED when it is done, and says what changed.
            Action::Passcode(kind) => {
                let answer = violet::sys(&format!("passcode {kind}"));
                println!("settings: passcode {kind} -> {answer}");
                if answer == "ok" {
                    self.passcode_asked = Some((kind, self.status.passcode));
                } else {
                    self.menu.tell("Could not start", "try again");
                }
            }
            Action::NetTest => {
                // (without a network there is nothing to test: the page says what to turn on)
                self.refresh();
                if faceplate::has_network(&self.status) {
                    self.test.start();
                    self.refresh();
                }
            }
            Action::Consent(name, cap, allow) => {
                let answer = violet::sys(&pages::may_command(&name, cap, allow));
                println!("settings: {name} {cap}: {} -> {answer}", if allow { "asks again" } else { "taken back" });
                let title = pages::app_title(&name, &self.status.installed);
                if answer != "ok" {
                    self.menu.tell(format!("Could not change {title}"), "");
                } else if allow {
                    self.menu.tell(title, "asks the next time it needs it");
                }
                self.refresh();
            }
            Action::PowerOff => {
                println!("settings: powering off");
                let answer = violet::sys("power off");
                // Still here: the phone did not go down.
                println!("settings: power off -> {answer}");
                if answer != "ok" {
                    self.menu.tell("Could not power off", "");
                }
            }
        }
    }

    fn set_brightness(&mut self, pct: u8) {
        let pct = pct.clamp(5, 100);
        if let Ok(applied) = violet::sys(&format!("brightness {pct}")).trim().parse::<u8>() {
            self.status.brightness = applied;
        } else {
            self.status.brightness = pct;
        }
        println!("settings: brightness {}%", self.status.brightness);
    }

    /// The page in view is over another and can be drawn back from the left edge: a page of
    /// the menu over another, or Wi-Fi, Bluetooth and Updates (pages over the menu) at their
    /// first page.
    fn can_go_back(&self) -> bool {
        match self.section {
            Section::Menu => self.menu.deep(),
            Section::Wifi => self.wifi.at_top(),
            Section::Bluetooth => self.bt.at_top(),
            Section::Updates => self.updates.at_top(),
            Section::Fingerprint => self.fp.at_top(),
        }
    }

    /// The page in view, nothing on it pressed.
    fn draw_unpressed(&mut self, cv: &mut Canvas, fonts: &Fonts) {
        let st = self.status.clone();
        match self.section {
            Section::Menu => self.menu.draw_unpressed(cv, &st, fonts),
            Section::Wifi => self.wifi.draw(cv, fonts),
            Section::Bluetooth => self.bt.draw(cv, fonts),
            Section::Updates => self.updates.draw(cv, fonts),
            Section::Fingerprint => self.fp.draw(cv, fonts),
        }
    }

    /// The page under the one in view, as it stands.
    fn draw_under(&mut self, cv: &mut Canvas, fonts: &Fonts) {
        let st = self.status.clone();
        match self.section {
            Section::Menu => self.menu.draw_under(cv, &st, fonts),
            _ => self.menu.draw_unpressed(cv, &st, fonts),
        }
    }

    /// The finger that is down now draws the page back: nothing it touched is pressed.
    fn cancel_touch(&mut self) {
        match self.section {
            Section::Menu => self.menu.cancel_touch(),
            Section::Wifi => self.wifi.cancel_touch(),
            Section::Bluetooth => self.bt.pressed = None,
            Section::Updates => self.updates.cancel_touch(),
            Section::Fingerprint => self.fp.cancel_touch(),
        }
    }

    /// Back to the page under the one in view, at once (the drag back let it go).
    fn go_back(&mut self) {
        match self.section {
            Section::Menu => {
                self.menu.back();
                let _ = self.menu.take_slide();
            }
            _ => self.go(Section::Menu),
        }
    }

    /// True when the screen needs drawing.
    fn touch(&mut self, kind: u16, x: i32, y: i32) -> bool {
        match self.section {
            Section::Menu => {
                let status = self.status.clone();
                if let Some(action) = self.menu.touch(&status, kind, x, y) {
                    self.act(action);
                }
                // (a touch-down is drawn too: a row or key shows its press the moment the finger lands)
            }
            Section::Updates => {
                self.updates.touch(kind, x, y);
                if self.updates.exit {
                    self.go(Section::Menu);
                }
            }
            Section::Wifi => {
                self.wifi.touch(kind, x, y);
                if self.wifi.exit {
                    self.go(Section::Menu);
                }
            }
            Section::Bluetooth => {
                self.bt.touch(kind, x, y);
                if self.bt.exit {
                    self.go(Section::Menu);
                }
            }
            Section::Fingerprint => {
                self.fp.touch(kind, x, y);
                if let Some(kind) = self.fp.pending_passcode.take() {
                    self.act(faceplate::Action::Passcode(kind));
                }
                if self.fp.exit {
                    self.go(Section::Menu);
                }
            }
        }
        true
    }
}

/// A page drawn back by the finger from the left edge (Faceplate round 21, pane.js; as
/// Notes does): it follows the finger one to one from where it stood, the slop taken out, the
/// wrong way it resists; let go, it leaves on iOS's rule (`back::release`, 9 Dec), and glides
/// there with the hand's speed.
#[derive(Default)]
struct EdgeDrag {
    /// Where a finger came down in the strip at the left edge, on a page that can go back
    /// (logical px).
    from: Option<(f32, f32)>,
    /// The page's left edge, in the panel's pixels, while it is held.
    at: Option<f32>,
    /// Where the page stood when the finger took it (panel px: 0, or where a page on its way
    /// was caught), and the slop taken out once the drag was recognised (logical px).
    start: f32,
    ox: Option<f32>,
    /// It was caught on its way; and whether the finger has moved it since.
    caught: bool,
    moved: bool,
    /// The finger's samples by the touch's own times (gesture.js Tracker).
    trail: violet::faceplate::spring::Tracker,
}

impl EdgeDrag {
    /// The finger at (lx, ly) logical px, at `t_us`: the page's new left edge (panel px) once
    /// it is the finger's, else None.
    fn follow(&mut self, lx: f32, ly: f32, t_us: u64) -> Option<f32> {
        use violet::faceplate::{spring::rubberband, tokens::gesture, SCALE};
        let (sx, sy) = self.from?;
        let (dx, dy) = (lx - sx, ly - sy);
        self.trail.add(t_us, lx, ly);
        self.moved |= dx.hypot(dy) > gesture::SLOP;
        let ox = match self.ox {
            Some(ox) => ox,
            None if dx > gesture::SLOP && dx > dy.abs() => *self.ox.insert(gesture::SLOP.min(dx)),
            None => {
                // another way past the slop: it is not the edge's (gesture.js drag, axis x)
                if dx.hypot(dy) > gesture::SLOP {
                    self.from = None;
                }
                return None;
            }
        };
        let v = self.start / SCALE + dx - ox;
        let v = if v < 0.0 { rubberband(v, violet::W as f32 / SCALE) } else { v };
        self.at = Some(v * SCALE);
        self.at
    }

    /// Let go at `at` (panel px): whether the page leaves, and the speed it goes with
    /// (logical px a second). Caught on its way and let go without moving it, it goes on to
    /// its place.
    fn release(&mut self, at: f32) -> (bool, f32) {
        use violet::faceplate::SCALE;
        if self.caught && !self.moved {
            return (false, 0.0);
        }
        // (9 Dec) iOS's rule (faceplate interactions.swipeBack): where it is + 0.35 s of its speed
        // and acceleration past half the width, a flick 4.25 times as fast
        let w = violet::W as f32 / SCALE;
        violet::faceplate::back::release(&self.trail, at / SCALE / w, w)
    }
}

/// The pages that move, as Settings' loop keeps them: one on its way (`slide`), one a finger
/// holds (`edge`), the two pictures they are made of, and the section last drawn.
struct Pages<'a> {
    slide: &'a mut Option<Slide>,
    edge: &'a mut EdgeDrag,
    top: &'a mut Canvas,
    under: &'a mut Canvas,
    last_section: &'a mut Section,
}

/// What a touch came to.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Touched {
    /// The finger has a page, or caught one on its way: `c` is the frame to show now.
    Shown,
    /// A page was let go and glides on (the loop draws it).
    LetGo,
    /// The app's own touch: whether the screen needs drawing.
    App(bool),
}

/// A touch as Settings' loop takes it from the system (and as the tests feed it): on a page
/// that can go back, the strip at the left edge draws it back (os/pane.js; iOS's rule,
/// `back::release`); anything else is the app's. (9 Dec: Wi-Fi, Bluetooth and Updates are
/// pages over the menu too; before, only the menu's own pages could be drawn back, and a
/// swipe from the edge of Wi-Fi was a tap on the row under the finger.)
fn touch_event(app: &mut App, p: Pages, fonts: &Fonts, c: &mut Canvas, (kind, ex, ey): (u16, i32, i32), t_us: u64, now: Instant) -> Touched {
    use violet::faceplate::SCALE;
    let (lx, ly) = (ex as f32 / SCALE, ey as f32 / SCALE);
    let deep = app.can_go_back();
    if kind == TOUCH_DOWN {
        *p.edge = EdgeDrag::default();
        match p.slide.as_mut() {
            // a page on its way in (or back) is caught by the strip at its left edge, where it
            // is; the finger then carries it
            Some(s) if deep => {
                if let Some(x) = s.catch(lx) {
                    *p.slide = None;
                    app.cancel_touch();
                    *p.edge = EdgeDrag { from: Some((lx, ly)), at: Some(x), start: x, ox: Some(0.0), caught: true, ..EdgeDrag::default() };
                    p.edge.trail.start(t_us, lx, ly);
                    compose(c, p.top, p.under, x);
                    return Touched::Shown;
                }
            }
            Some(_) => {}
            None if deep && lx < violet::faceplate::back::edge() => {
                p.edge.from = Some((lx, ly));
                p.edge.trail.start(t_us, lx, ly);
                // the page and the one under it are drawn now, while nothing moves, so the
                // first frame of the drag is only put together
                app.draw_unpressed(p.top, fonts);
                app.draw_under(p.under, fonts);
            }
            None => {}
        }
    }
    if let (TOUCH_MOVE, Some(_)) = (kind, p.edge.from) {
        let held = p.edge.at.is_some();
        if let Some(at) = p.edge.follow(lx, ly, t_us) {
            if !held {
                // the page lets go of the touch and follows the finger
                app.cancel_touch();
            }
            compose(c, p.top, p.under, at);
            return Touched::Shown;
        }
    }
    if let (TOUCH_UP, Some(at)) = (kind, p.edge.at) {
        p.edge.trail.add(t_us, lx, ly);
        let (leave, speed) = p.edge.release(at);
        let tapped = p.edge.caught && !p.edge.moved;
        *p.edge = EdgeDrag::default();
        // a page caught on its way and let go where it was caught was tapped, not drawn: it goes
        // on arriving, and the tap is the page's, where the finger is on it (CI's QEMU taps the
        // back key while Wi-Fi still slides in; on the phone a key is tapped as the page comes)
        if tapped {
            *p.slide = Some(Slide::arrive(at, 0.0, now));
            let x = ex - at.round() as i32;
            app.touch(TOUCH_DOWN, x, ey);
            return Touched::App(app.touch(TOUCH_UP, x, ey));
        }
        // let go far enough: the page goes, and that is felt (pane.js); it glides out
        // (closing) or back (opening) from where it is, at the hand's speed
        if leave {
            violet::faceplate::feel::haptic("tick");
            app.go_back();
            *p.last_section = app.section;
            *p.slide = Some(Slide::leave(at, speed * SCALE, now));
        } else {
            *p.slide = Some(Slide::arrive(at, speed * SCALE, now));
        }
        return Touched::LetGo;
    }
    Touched::App(app.touch(kind, ex, ey))
}

/// A page on its way from the right or back to it, drawn over the page under it: its left
/// edge (panel px) on the one movement (spring::Glide), and whether the page on top is the one
/// the app shows (it arrives, or comes back) or the one under it (the top one leaves).
struct Slide {
    x: violet::faceplate::spring::Glide,
    on_top: bool,
}

impl Slide {
    /// To its place from `from`, at `speed` (panel px a second): a finger's when it let the page
    /// go, whichever way it went (spring::Glide::release: let go still moving right, the page
    /// goes on with the hand, turns and comes back; it stopped dead there), or 0 from rest.
    fn arrive(from: f32, speed: f32, now: Instant) -> Self {
        let mut x = violet::faceplate::spring::Glide::at(from);
        x.release(0.0, true, speed, now);
        Slide { x, on_top: true }
    }
    fn leave(from: f32, speed: f32, now: Instant) -> Self {
        let mut x = violet::faceplate::spring::Glide::at(from);
        x.release(violet::W as f32, false, speed, now);
        Slide { x, on_top: false }
    }
    /// The page arriving is sent back at once: the same movement turns, with the speed it has.
    fn turn_back(&mut self, now: Instant) {
        self.on_top = false;
        self.x.to(violet::W as f32, false, 0.0, now);
    }
    /// A finger at `lx` (logical px) on the strip at the left edge of a page that arrives or
    /// comes back: it is caught where it is (its left edge, panel px).
    fn catch(&mut self, lx: f32) -> Option<f32> {
        use violet::faceplate::SCALE;
        let left = self.x.value / SCALE;
        (self.on_top && lx >= left && lx < left + violet::faceplate::back::edge()).then(|| {
            self.x.set(self.x.value);
            self.x.value
        })
    }
}

/// The page with its left edge at `split` (panel pixels) over the page under it, which
/// gives way by 0.3 of the travel (interactions.push.UNDER), dimmed, with the page's shadow.
fn compose(c: &mut Canvas, page: &Canvas, under: &Canvas, split: f32) {
    let (w, h) = (violet::W, violet::H);
    let split = (split.round().max(0.0) as usize).min(w);
    let shift = ((w - split) as f32 * violet::faceplate::interactions::push::UNDER).round() as usize;
    // (9 Dec) the page under it dimmed and the shadow at the edge, as iOS (fp::back::Shade),
    // in the same pass as the copy
    let shade = violet::faceplate::back::Shade::new(split, w);
    for y in 0..h {
        let row = y * w;
        shade.copy(&mut c.px[row..row + split], &under.px[row + shift..row + shift + split]);
        c.px[row + split..row + w].copy_from_slice(&page.px[row..row + w - split]);
    }
}

fn main() {
    let mut screen = Screen::open().expect("no screen");
    let events = violet::events().expect("no events");
    let fonts = Fonts::faceplate();
    let mut c = screen.canvas();
    let saved = std::fs::read_to_string(RELAY_SAVED).unwrap_or_default();
    let mut words = saved.split_whitespace();
    let relay_on = words.next() == Some("on");
    let code = words.next().filter(|c| c.len() == 12).map(String::from).unwrap_or_else(new_code);
    let mut app = App {
        menu: faceplate::Menu::new(),
        section: Section::Menu,
        status: status(),
        wifi: wifi::App::new(),
        bt: bluetooth::App::new(),
        updates: updates::App::new(),
        fp: fingerprint::App::new(),
        code,
        relay_on,
        passcode_asked: None,
        screen_access_asked: false,
        usb_unsaved: false,
        test: nettest::Test::default(),
    };
    if saved.is_empty() {
        app.keep_relay();
    }
    app.refresh();
    if let Some((section, auto_start)) = requested_section() {
        app.go(section);
        if auto_start && section == Section::Updates {
            app.updates.start();
        }
    }
    println!("settings: ready, city={}", CITIES[app.status.city]);
    let draw = |c: &mut Canvas, app: &App| {
        match app.section {
            Section::Menu => app.menu.draw(c, &app.status, &fonts),
            Section::Wifi => app.wifi.draw(c, &fonts),
            Section::Bluetooth => app.bt.draw(c, &fonts),
            Section::Updates => app.updates.draw(c, &fonts),
            Section::Fingerprint => app.fp.draw(c, &fonts),
        }
    };
    // A page from the right, and back (spring::Glide, the one movement): it is drawn one frame
    // at a time in the loop, so the touches go on being read while it moves; what lies under it
    // gives way the other way by 0.3 of its travel (interactions.push.under). `top` is the
    // page that moves, `under` the one it moves over.
    let mut slide: Option<Slide> = None;
    let mut edge = EdgeDrag::default();
    let mut top = Canvas::new(violet::W, violet::H);
    let mut under = Canvas::new(violet::W, violet::H);
    let mut last_section = app.section;
    let mut dirty = true;
    let mut last_poll = Instant::now();
    let mut wifi_poll = Instant::now();
    // an event was handled since the last frame was drawn
    let mut touched = true;
    // something besides the offer's film asked for the next frame (a movement under way or just
    // ended, a dialog's answer, a status that changed): it is drawn whole
    let mut others = true;
    // another application is in front
    let mut behind = false;
    let mut root_shown = false;
    loop {
        if dirty || slide.is_some() {
            // the instant of the frame being drawn, on the panel's grid (diag-perf M1)
            let now = violet::frame::time();
            if app.section == Section::Wifi {
                // the keyboard, and the password card riding on it, to this frame
                app.wifi.advance(now);
            }
            let asked = if !dirty {
                None
            } else if app.section != last_section && (last_section == Section::Menu || app.section == Section::Menu) {
                Some(last_section == Section::Menu)
            } else {
                // a page of Settings arrives from the right and leaves to the right
                app.menu.take_slide().filter(|_| app.section == Section::Menu)
            };
            match (asked, slide.as_mut()) {
                // the page that is arriving is sent back: it turns where it is
                (Some(false), Some(s)) if s.on_top => {
                    draw(&mut under, &app);
                    s.turn_back(now);
                }
                (Some(push), _) => {
                    if push {
                        under.px.copy_from_slice(&c.px);
                        draw(&mut top, &app);
                        slide = Some(Slide::arrive(violet::W as f32, 0.0, now));
                    } else {
                        top.px.copy_from_slice(&c.px);
                        draw(&mut under, &app);
                        slide = Some(Slide::leave(0.0, 0.0, now));
                    }
                }
                // what the app shows changed while a page moves: that page is drawn again
                (None, Some(s)) if dirty => draw(if s.on_top { &mut top } else { &mut under }, &app),
                _ => {}
            }
            last_section = app.section;
            match slide.as_mut() {
                Some(s) => {
                    s.x.advance(now);
                    compose(&mut c, &top, &under, s.x.value.clamp(0.0, violet::W as f32));
                    screen.show_all(&c);
                    // at rest the screen is the page the app shows: drawn whole once more
                    dirty = !s.x.moving();
                    others = true;
                    if dirty {
                        slide = None;
                    }
                }
                // a page the finger holds stays where the finger has it
                None if edge.at.is_some() => {
                    compose(&mut c, &top, &under, edge.at.unwrap_or(0.0));
                    screen.show_all(&c);
                    dirty = false;
                    others = true;
                }
                None => {
                    let alone = !touched && !others && app.section == Section::Menu;
                    match alone.then(|| app.menu.film_rows(&app.status)).flatten() {
                        // the offer's film alone (perf-8): drawn in its rows and only they are
                        // shown, at its own 12 frames a second, not a movement for the meter
                        Some(rows) => {
                            c.set_clip(rows);
                            draw(&mut c, &app);
                            c.reset_clip();
                            if !rows.is_empty() {
                                violet::frame::paced();
                                screen.show(&c, rows);
                            }
                        }
                        None => {
                            if alone && app.menu.film_only() {
                                // (the film alone under something that stands still over it)
                                violet::frame::paced();
                            }
                            draw(&mut c, &app);
                            screen.show_all(&c);
                            // Settings can start and draw while Home warms it in the background.
                            if !root_shown && app.section == Section::Menu
                                && violet::fields(&violet::sys("status")).get("focused").is_some_and(|v| *v == "1")
                            {
                                root_shown = true;
                                println!("settings: root shown, city={}", CITIES[app.status.city]);
                            }
                        }
                    }
                    dirty = false;
                    touched = false;
                    others = false;
                }
            }
        }
        let moving = match app.section {
            Section::Menu => app.menu.animating(),
            Section::Bluetooth => app.bt.moving(),
            // a key on its way down or back
            Section::Wifi => app.wifi.moving(),
            Section::Updates => app.updates.moving(),
            Section::Fingerprint => app.fp.moving(),
        };
        if moving {
            // a thumb or a key is on its way: one frame at a time until it rests
            dirty = true;
            others = true;
        }
        let animating = (app.section == Section::Wifi && app.wifi.animating())
            || app.section == Section::Bluetooth
            || (app.section == Section::Updates && app.updates.animating())
            || (app.section == Section::Fingerprint && app.fp.animating());
        if app.section == Section::Menu {
            let ticked = app.menu.tick();
            // behind another application the offer's film does not play on: no frame, and no
            // wake, for it alone (the search is cleared when Settings comes back)
            dirty |= ticked && !(behind && app.menu.film_only());
            // a quick tap in the list, its press shown for a flash, is acted on now (9 Dec)
            if app.menu.flashed(&app.status) {
                dirty = true;
                others = true;
            }
            // a dialog's answer is done once the dialog has fallen away (round 27)
            if let Some(action) = app.menu.answered() {
                app.act(action);
                dirty = true;
                others = true;
            }
        }
        let timeout = if dirty || slide.is_some() { violet::frame::due() } else if animating { Duration::from_millis(120) } else { Duration::from_secs(1) };
        let timeout = app.menu.wait().filter(|_| app.section == Section::Menu && !behind).map_or(timeout, |w| w.min(timeout));
        let mut next = match events.recv_timeout(timeout) {
            Ok(e) => Some(e),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => return,
        };
        // Handle everything that queued up, then draw once.
        touched |= next.is_some();
        while let Some(e) = next {
            if e.kind == violet::device::LIFECYCLE && e.value == violet::device::FOCUS_LOST {
                behind = true;
                app.menu.cancel_emoji_touch();
                if app.section == Section::Fingerprint {
                    app.fp.set_behind(true, app.status.passcode);
                }
            } else if e.focus_gained() {
                behind = false;
                violet::faceplate::refresh();
                let requested = requested_section();
                if std::mem::take(&mut app.screen_access_asked) && requested.is_none() {
                    app.refresh();
                } else if let Some((section, auto_start)) = requested {
                    app.go(section);
                    if auto_start && section == Section::Updates {
                        app.updates.start();
                    }
                } else {
                    app.refresh();
                    if app.section == Section::Fingerprint {
                        app.fp.set_behind(false, app.status.passcode);
                    } else {
                        app.go(app.section);
                    }
                }
                if let Some((kind, was)) = app.passcode_asked.take() {
                    // the design's notices at the end of a passcode flow (os/system.js)
                    match (kind, was, app.status.passcode) {
                        ("off", true, false) => {
                            let _ = violet::sys("set fp.unlock 0");
                            app.refresh();
                            if app.section == Section::Fingerprint {
                                app.fp.set_behind(false, false);
                            }
                            app.menu.tell("Passcode off", "");
                        }
                        ("set", false, true) => app.menu.tell("Passcode set", ""),
                        _ => {}
                    }
                }
                dirty = true;
            } else if matches!(e.kind, TOUCH_DOWN | TOUCH_MOVE | TOUCH_UP) {
                app.menu.stamp = e.t_us;
                let now = Instant::now();
                let t_us = violet::faceplate::scroll::stamp(e.t_us, now);
                let pages = Pages { slide: &mut slide, edge: &mut edge, top: &mut top, under: &mut under, last_section: &mut last_section };
                match touch_event(&mut app, pages, &fonts, &mut c, (e.kind, e.x, e.y), t_us, now) {
                    // the finger has a page, or caught one on its way: shown at once
                    Touched::Shown => {
                        screen.show_all(&c);
                        next = events.try_recv().ok();
                        continue;
                    }
                    // a page let go glides on, drawn by the loop
                    Touched::LetGo => {
                        next = events.try_recv().ok();
                        continue;
                    }
                    Touched::App(d) => dirty |= d,
                }
            } else if app.section==Section::Menu && app.menu.typing && violet::keyboard::from_event(&e).is_some(){app.menu.key(violet::keyboard::from_event(&e).unwrap()); dirty=true;
            } else if let (Section::Wifi, Some(k)) = (app.section, violet::keyboard::from_event(&e)) {
                // A Bluetooth keyboard types the password too.
                app.wifi.hardware_key(k);
                dirty = true;
            } else if let (Section::Fingerprint, Some(k)) = (app.section, violet::keyboard::from_event(&e)) {
                app.fp.hardware_key(k);
                dirty = true;
            }
            next = events.try_recv().ok();
        }
        if app.section == Section::Updates {
            // The download runs in its own thread; follow its progress.
            dirty = true;
            if !behind {
                app.updates.tick();
            }
        } else if app.section == Section::Wifi {
            dirty |= app.wifi.tick(&mut wifi_poll);
        } else if app.section == Section::Bluetooth {
            dirty |= app.bt.tick();
        } else if app.section == Section::Fingerprint {
            dirty |= app.fp.tick();
            if let Some(kind) = app.fp.pending_passcode.take() {
                app.act(faceplate::Action::Passcode(kind));
            }
            if app.fp.exit {
                app.go(Section::Menu);
            }
        } else if last_poll.elapsed() >= Duration::from_secs(if app.menu.on_link() { 1 } else { 3 }) {
            last_poll = Instant::now();
            let before = app.status.clone();
            app.refresh();
            if before != app.status {
                dirty = true;
                others = true;
            }
        }
    }
}

/// The swipe back fed as the phone feeds it: device px and the touch's own times through
/// `touch_event`, the loop's entry point (9 Dec: on the phone, a swipe from the left edge of
/// Settings › Wi-Fi did not move the page and was taken as a tap on the row under the finger).
#[cfg(test)]
mod swipe_back {
    use super::*;
    use violet::device::{TOUCH_DOWN, TOUCH_MOVE, TOUCH_UP};

    fn app() -> App {
        App {
            menu: faceplate::Menu::new(),
            section: Section::Menu,
            status: Status::default(),
            wifi: wifi::App::new(),
            bt: bluetooth::App::new(),
            updates: updates::App::new(),
            fp: fingerprint::App::new(),
            code: "3FA94C0B17DE".into(),
            relay_on: false,
            passcode_asked: None,
            screen_access_asked: false,
        usb_unsaved: false,
            test: nettest::Test::default(),
        }
    }

    /// What the loop keeps, and the frame it shows.
    struct Lp { slide: Option<Slide>, edge: EdgeDrag, top: Canvas, under: Canvas, last: Section, c: Canvas }

    impl Lp {
        fn new(app: &App) -> Self {
            Lp { slide: None, edge: EdgeDrag::default(), top: Canvas::new(violet::W, violet::H), under: Canvas::new(violet::W, violet::H), last: app.section, c: Canvas::new(violet::W, violet::H) }
        }
        fn touch(&mut self, app: &mut App, fonts: &Fonts, kind: u16, x: i32, y: i32, t_ms: u64) -> Touched {
            let pages = Pages { slide: &mut self.slide, edge: &mut self.edge, top: &mut self.top, under: &mut self.under, last_section: &mut self.last };
            touch_event(app, pages, fonts, &mut self.c, (kind, x, y), t_ms * 1000, Instant::now())
        }
    }

    /// The coordinator's injection on the phone (fogona-host touch): down at 24, 800, moves to
    /// 30, 50, 80, 120, 170, 230 and 300 every 40 ms, up at 300 (device px, 720 wide).
    fn the_phones_swipe(app: &mut App, lp: &mut Lp, fonts: &Fonts, from: i32) -> Vec<Touched> {
        let mut out = vec![lp.touch(app, fonts, TOUCH_DOWN, from, 800, 0)];
        for (i, x) in [30, 50, 80, 120, 170, 230, 300].into_iter().enumerate() {
            out.push(lp.touch(app, fonts, TOUCH_MOVE, x, 800, 40 * (i as u64 + 1)));
        }
        out
    }

    #[test]
    fn wifi_is_drawn_back_by_its_left_edge_and_the_row_under_the_finger_is_not_tapped() {
        let fonts = Fonts::faceplate();
        for from in [24, 4] {
            let mut app = app();
            app.go(Section::Wifi);
            app.wifi.show(&["SugarCat", "Harbour", "Low sun", "Glass", "Meridian", "Slow lane", "Paper kite", "North wall", "Tin roof", "Half light"]);
            assert!(app.can_go_back(), "Wi-Fi is a page over the menu");
            let mut lp = Lp::new(&app);
            let got = the_phones_swipe(&mut app, &mut lp, &fonts, from);
            // the touch-down is the row's (it shows its press); from the first move past the slop
            // the page is the finger's, every frame
            assert_eq!(got[0], Touched::App(true));
            assert!(got[2..].iter().all(|t| *t == Touched::Shown), "{got:?}");
            // held at 300: the page's left edge where the finger is, less the slop (device px)
            let at = lp.edge.at.expect("the finger has the page");
            assert!((at - (300 - from) as f32 + 2.0 * violet::faceplate::interactions::swipe_back::SLOP).abs() < 1.0, "{at}");
            // the frame shows it: Wi-Fi's own picture from that column on
            let col = at.round() as usize + 8;
            assert_eq!(lp.c.px[400 * violet::W + col], lp.top.px[400 * violet::W + col - at.round() as usize]);
            // let go: it leaves to the menu, gliding from where it is, and nothing was tapped
            assert_eq!(lp.touch(&mut app, &fonts, TOUCH_UP, 300, 800, 320), Touched::LetGo);
            assert_eq!(app.section, Section::Menu, "back on the menu");
            assert!(app.wifi.at_top(), "no password card was opened");
            assert!(lp.slide.as_ref().is_some_and(|s| !s.on_top), "the page glides out from where it was let go");
        }
    }

    #[test]
    fn a_page_of_the_menu_is_drawn_back_the_same_way() {
        let fonts = Fonts::faceplate();
        let mut app = app();
        app.menu.open("display");
        assert!(app.can_go_back());
        let mut lp = Lp::new(&app);
        let got = the_phones_swipe(&mut app, &mut lp, &fonts, 24);
        assert!(got[2..].iter().all(|t| *t == Touched::Shown), "{got:?}");
        assert_eq!(lp.touch(&mut app, &fonts, TOUCH_UP, 300, 800, 320), Touched::LetGo);
        assert!(!app.menu.deep(), "back on the first page");
    }

    /// CI's QEMU test (targets/qemu/test_open_apps.py `back`): a tap at (100, 113), the press and
    /// the release queued together, takes Wi-Fi back to the menu, in either look.
    #[test]
    fn the_back_key_tapped_takes_wifi_back_to_the_menu() {
        let fonts = Fonts::faceplate();
        for studio in [false, true] {
            let _look = violet::faceplate::look::hold_worn();
            violet::faceplate::look::wear(violet::faceplate::look::settings_from(&[("form", if studio { "studio" } else { "faceplate" })]));
            let mut app = app();
            app.go(Section::Wifi);
            app.wifi.show(&["SugarCat", "Harbour", "Low sun"]);
            let mut lp = Lp::new(&app);
            let down = lp.touch(&mut app, &fonts, TOUCH_DOWN, 100, 113, 0);
            let up = lp.touch(&mut app, &fonts, TOUCH_UP, 100, 113, 0);
            assert_eq!(app.section, Section::Menu, "studio {studio}: {down:?} {up:?}");
        }
    }

    /// CI's QEMU test taps Wi-Fi's back key while the page still slides in: the finger lands on
    /// the page's strip, is not moved, and the tap is the page's: back to the menu, and the page
    /// that was arriving turns back.
    #[test]
    fn a_tap_on_a_page_still_arriving_is_the_pages_tap() {
        let fonts = Fonts::faceplate();
        let mut app = app();
        app.go(Section::Wifi);
        app.wifi.show(&["SugarCat", "Harbour", "Low sun"]);
        let mut lp = Lp::new(&app);
        // Wi-Fi's left edge 40 device px in, on its way to 0
        lp.slide = Some(Slide::arrive(40.0, 0.0, Instant::now()));
        let down = lp.touch(&mut app, &fonts, TOUCH_DOWN, 100, 113, 0);
        assert_eq!(down, Touched::Shown, "the strip catches the page");
        let up = lp.touch(&mut app, &fonts, TOUCH_UP, 100, 113, 0);
        assert!(matches!(up, Touched::App(_)), "{up:?}");
        assert_eq!(app.section, Section::Menu, "the back key was tapped");
        assert!(lp.slide.is_some(), "the page goes on from where it was");
        assert!(lp.edge.at.is_none());
    }

    /// (9 Dec) Wi-Fi drawn back a little and let go while the finger still moves right, slowly
    /// enough that it comes back (iOS's rule, fp::back): the page goes on with the hand, turns
    /// and comes back to its place; its speed at the release is the hand's, no frame stands
    /// still and it never passes its place (Slide::arrive stopped it dead: Glide::to takes a
    /// hand only toward the target).
    #[test]
    fn let_go_still_moving_right_the_page_goes_on_with_the_hand_turns_and_comes_back() {
        use std::time::Duration;
        use violet::faceplate::SCALE;
        let fonts = Fonts::faceplate();
        let mut app = app();
        app.go(Section::Wifi);
        app.wifi.show(&["SugarCat", "Harbour", "Low sun"]);
        let mut lp = Lp::new(&app);
        // down at 24 and right 8 device px every 16 ms (250 logical px a second), to 120
        assert_eq!(lp.touch(&mut app, &fonts, TOUCH_DOWN, 24, 800, 0), Touched::App(true));
        for k in 1..=12u64 {
            lp.touch(&mut app, &fonts, TOUCH_MOVE, 24 + 8 * k as i32, 800, 16 * k);
        }
        let at = lp.edge.at.expect("the finger has the page");
        assert_eq!(lp.touch(&mut app, &fonts, TOUCH_UP, 120, 800, 16 * 12), Touched::LetGo);
        let t0 = Instant::now();
        assert_eq!(app.section, Section::Wifi, "not far enough: it comes back");
        let s = lp.slide.as_mut().expect("the page glides back from where it was let go");
        assert!(s.on_top && s.x.target == 0.0);
        // the hand's speed, right: 250 logical px a second
        let hand = 250.0 * SCALE;
        let v = s.x.speed_now(t0);
        assert!((v - hand).abs() < 0.1 * hand, "{v} {hand}");
        let (mut last, mut peak) = (at, at);
        for k in 1..=120u64 {
            let x = s.x.advance(t0 + Duration::from_millis(8 * k));
            assert!(x >= 0.0, "past its place: {x}");
            if !s.x.moving() {
                assert_eq!(x, 0.0);
                break;
            }
            assert!(x != last, "frame {k} stood still at {x}");
            peak = peak.max(x);
            last = x;
        }
        assert!(peak > at, "it went on to the right before it turned: {peak} {at}");
        assert!(!s.x.moving() && s.x.value == 0.0);
    }

    #[test]
    fn outside_the_strip_or_on_the_menu_itself_it_is_the_apps_touch() {
        let fonts = Fonts::faceplate();
        let mut app = app();
        app.go(Section::Wifi);
        let mut lp = Lp::new(&app);
        // down 40 logical px in: past the strip (36), so a swipe there is not the edge's
        assert_eq!(lp.touch(&mut app, &fonts, TOUCH_DOWN, 80, 800, 0), Touched::App(true));
        assert_eq!(lp.touch(&mut app, &fonts, TOUCH_MOVE, 300, 800, 40), Touched::App(true));
        let mut app2 = super::swipe_back::app();
        let mut lp2 = Lp::new(&app2);
        assert!(!app2.can_go_back(), "the first page of Settings has nothing under it");
        assert_eq!(lp2.touch(&mut app2, &fonts, TOUCH_DOWN, 24, 800, 0), Touched::App(true));
    }
}

#[cfg(test)]
mod preview {
    use super::*;

    fn status() -> Status {
        Status {
            shield_mode: Some(1), uses: None,
            wifi: "LouieDog".into(), bt_on: true, bt_open: false, bt_bonds: 1, shield_known: true, shield_on: true, shield_linked: true, shield_rules: 3,
            usb_phase: None, frozen: vec![], relay: "off".into(), relay_failure: 0, relay_on: false, code: "3FA94C0B17DE".into(), battery: 82, charge: "charging".into(), volume: 8, brightness: 100, city: 1,
            clock_set: true, minute: 29_924_807, // 2026-11-24 02:47 UTC
            installed: pages::parse_installed("scorekeeper\t412345\tScorekeeper\ntips\t300000\tTip Calculator\n"),
            passcode: true,
            update_ready: false,
            agent_paired: false, screen_access: false, screen_pair_ready: false, screen_save_failed: false,
            relay_at: "relay.chariots.sh".into(),
            ..Status::default()
        }
    }

    /// A page drawn back by the edge follows from where it stood, the slop taken out; its
    /// speed is read from the touch's own times; caught on its way and let go still, it goes
    /// on to its place.
    #[test]
    fn the_edge_drag_takes_the_slop_out_and_reads_the_touch_times() {
        use violet::faceplate::SCALE;
        let mut e = EdgeDrag { from: Some((10.0, 400.0)), ..EdgeDrag::default() };
        e.trail.start(0, 10.0, 400.0);
        assert_eq!(e.follow(16.0, 401.0, 16_000), None, "under the slop");
        let at = e.follow(40.0, 402.0, 32_000).unwrap();
        assert!((at / SCALE - 20.0).abs() < 1e-3, "{}", at / SCALE);
        let at = e.follow(110.0, 402.0, 64_000).unwrap();
        assert!((at / SCALE - 90.0).abs() < 1e-3);
        // read from the stamps, not from when they were handled: the last 70 logical px in 32 ms,
        // and a flick (never under 1.5 widths a second), so it leaves 4.25 times as fast (iOS's
        // swipe back, violet::faceplate::back)
        e.trail.add(64_000, 110.0, 402.0);
        let (leave, speed) = e.release(at);
        assert!((speed - 70.0 / 0.032 * 4.25).abs() < 1.0 && leave, "{speed}");
        // a vertical start is not the edge's, even if it turns sideways later
        let mut e = EdgeDrag { from: Some((10.0, 400.0)), ..EdgeDrag::default() };
        assert_eq!(e.follow(12.0, 430.0, 16_000), None);
        assert_eq!(e.follow(60.0, 432.0, 32_000), None);
        // caught on its way in at 200 panel px and let go still: on to its place
        let mut s = Slide::arrive(violet::W as f32, 0.0, Instant::now());
        s.x.set(200.0);
        s.x.to(0.0, true, 0.0, Instant::now());
        assert_eq!(s.catch(50.0), None, "away from its edge");
        let x = s.catch(105.0).expect("on its edge");
        assert!(x == 200.0 && !s.x.moving());
        let mut e = EdgeDrag { from: Some((105.0, 400.0)), at: Some(x), start: x, ox: Some(0.0), caught: true, ..EdgeDrag::default() };
        e.trail.start(0, 105.0, 400.0);
        e.follow(106.0, 400.0, 16_000);
        assert_eq!(e.release(e.at.unwrap()), (false, 0.0));
        // a page leaving cannot be caught: the app already shows the one under it
        let mut s = Slide::leave(100.0, 0.0, Instant::now());
        assert_eq!(s.catch(55.0), None);
    }

    /// A page sent back while it still arrives turns where it is, with the speed it has.
    #[test]
    fn a_page_sent_back_on_its_way_turns_with_its_speed() {
        use std::time::Duration;
        let t0 = Instant::now();
        let mut s = Slide::arrive(violet::W as f32, 0.0, t0);
        let t1 = t0 + Duration::from_millis(80);
        let at = s.x.advance(t1);
        s.turn_back(t1);
        assert!(!s.on_top && s.x.target == violet::W as f32);
        // it carries on a moment the way it was going, then turns: no jump, no stop
        let next = s.x.advance(t1 + Duration::from_millis(8));
        assert!(next < at && at - next < 40.0, "{at} {next}");
    }

    #[test]
    fn installed_lines() {
        let a = pages::parse_installed("dice\t2048\tDice\nbad\nraw\t10\t\npython\t5000000\tPython\tpackage\n.free\t9000\t\n");
        assert_eq!(a.len(), 2);
        assert_eq!(a[0].title, "Dice");
        assert_eq!(a[1].title, "raw");
    }

    /// handset.js `linkValue`: the Shield's word only while it is on, "Internet on" while the
    /// phone shares or waits to.
    #[test]
    fn the_phone_link_row_says_what_is_shared() {
        let mut s = status();
        assert_eq!(pages::link_value(&s), "Shield linked");
        s.shield_linked = false;
        assert_eq!(pages::link_value(&s), "Shield waiting");
        s.shield_on = false;
        assert_eq!(pages::link_value(&s), "Not linked");
        s.relay = "waiting".into();
        assert_eq!(pages::link_value(&s), "Internet on");
        s.relay = "starting".into();
        s.shield_on = true;
        s.shield_linked = true;
        assert_eq!(pages::link_value(&s), "Shield linked · Starting");
        // froze: the design says waiting
        s.frozen = vec!["Maps".into()];
        assert_eq!(pages::link_value(&s), "Shield waiting · Starting");
    }

    #[test]
    fn time_page_lines() {
        let mut s = status();
        // Oakland, the evening before in Pacific standard time.
        assert_eq!(pages::clock(&s), Some(("18:47".into(), "mon 23 november · oakland".into())));
        s.city = 18; // Mumbai
        assert_eq!(pages::clock(&s).unwrap().0, "8:17");
        s.city = 13; // London, in July: summer time
        s.minute = 29_704_800; // 2026-06-24 08:00 UTC
        assert_eq!(pages::clock(&s), Some(("9:00".into(), "wed 24 june · london".into())));
        // Before the network has answered, the build-time clock is not shown as the time.
        s.clock_set = false;
        assert_eq!(pages::clock(&s), None);
    }
}
