//! Agent: talk to the paired Mac (Violet Agent, companion/mac), which listens,
//! answers and builds apps with Codex; the apps it builds are installed here
//! and stay after a restart. An unpaired phone shows a one-time QR code for
//! the Mac's camera, or reads the Mac's code with its own camera. The two
//! meet through the Chariot relay from any network, switch to a direct UDP
//! path when the networks allow one, and encrypt end to end:
//! docs/agent-protocol.md.
mod code;
mod builds;
mod chat;
mod models;
#[cfg(test)]
mod chat_adversarial;
mod control;
mod dust;
mod faceplate;
mod direct;
mod glass;
mod link;
mod llm;
mod locomo;
mod motion;
mod os_install;
mod scan;
mod publisher;
mod secure;
mod twin;
mod voice;

use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use secure::{Identity, Offer, Session};
use serde_json::{json, Value};
use violet::{colors::*, device::has_python, mix, rgb, Canvas, Fonts, Rect, Screen, W};

const SAVED: &str = "/data/agent";
const LEGACY_RELAY: &str = "https://agent-2af29451c05342fcbb9db79b4df48ce1.apps.chariots.sh";
/// The relay unless the shared setting "relay" names another.
const RELAY: &str = match option_env!("VIOLET_AGENT_RELAY") {
    Some(r) => r,
    None => "https://relay.chariots.sh",
};
const ORB: (f32, f32) = (360.0, 600.0);
const ORB_BOX: Rect = Rect::new(150, 390, 570, 810);
const OPEN_BOX: Rect = Rect::new(60, 1330, 660, 1440);
const UNPAIR_BOX: Rect = Rect::new(440, 1480, 680, 1560);
const SCAN_BOX: Rect = Rect::new(110, 1210, 610, 1300);
const LOCAL_BOX: Rect = Rect::new(110, 1350, 610, 1440);
const LOCAL_RELAY: &str = "http://agent-relay.violet";
const PREVIEW: Rect = Rect::new(110, 300, 610, 1180);
/// STUN servers for the direct path, unless the shared setting "stun" names
/// one (HOST:PORT, or "off" for the relay only).
const STUN: [&str; 2] = ["stun.l.google.com:19302", "stun.cloudflare.com:3478"];
/// A build's own STUN server instead (tests: the local relay's).
const STUN_BUILT: Option<&str> = option_env!("VIOLET_AGENT_STUN");
const TALK: Rect = Rect::new(0, 380, W as i32, 900);
const LINES: Rect = Rect::new(0, 900, W as i32, 1320);
/// Renew the CPU wake lock before the runtime's 10-minute lapse (`runtime/open/powerctl.rs`).
const WAKELOCK_RENEW: Duration = Duration::from_secs(240);
/// Throttle retries if the runtime declines a wake lock (e.g., busy or no Power service).
const WAKELOCK_RETRY: Duration = Duration::from_secs(5);
/// Bound how long a tap-to-talk attempt waits for the Mac session before giving up.
const PENDING_MIC_TIMEOUT: Duration = Duration::from_secs(15);
/// Shield telemetry cadence over direct UDP vs Chariot HTTP relay.
const SHIELD_POLL_DIRECT: Duration = Duration::from_millis(250);
const SHIELD_POLL_RELAY: Duration = Duration::from_secs(1);
/// Keep Shield paused on relay-only links while VioletGlass is active or just finished.
const SHIELD_GLASS_QUIET: Duration = Duration::from_secs(5);

enum Msg {
    Ui(violet::Event),
    Net(u32, link::Net),
    Mic(voice::Mic),
    Played(voice::Played),
    Direct(u32, direct::Event),
    Scan(scan::Scan),
    Local(Result<secure::Invitation, String>),
    /// The answer to one of the Mac's phone commands (control.rs), for its id.
    Phone(u32, u64, Value),
    /// An app's request for the Mac's model (llm.rs), and an app that gave up on one.
    Llm(llm::Request),
    LlmCancel(u32),
    /// Ladybird's VioletGlass HTTP/1.1 request over local loopback (glass.rs), and timeout cancel.
    Glass(glass::Request),
    GlassCancel(String),
}

/// What the phone remembers: its identity and the Mac it trusts.
#[derive(Clone)]
struct Saved {
    seed: [u8; 32],
    peer: Option<[u8; 32]>,
    /// A new identity for every pairing, including a new pairing with the same Mac.
    pairing: Option<[u8; 16]>,
    peer_name: String,
    /// What the user calls the agent (the Mac's setting; "Violet" until it says).
    name: String,
    /// The relay the paired Mac named in the code it showed (else our own).
    relay: Option<String>,
}

impl Saved {
    fn load() -> Saved {
        Self::load_from(SAVED)
    }

    fn load_from(path: &str) -> Saved {
        let text = std::fs::read_to_string(path).unwrap_or_default();
        let get = |k: &str| text.lines().find_map(|l| l.strip_prefix(k).map(|v| v.trim().to_string()));
        let key = |k: &str| get(k).and_then(|h| secure::unhex(&h)).and_then(|v| <[u8; 32]>::try_from(v).ok());
        let mut s = Saved {
            seed: key("seed ").unwrap_or([0; 32]),
            peer: key("peer "),
            pairing: get("pairing ").and_then(|h| secure::unhex(&h)).and_then(|v| v.try_into().ok()),
            peer_name: get("peer_name ").unwrap_or_default(),
            name: get("name ").filter(|n| !n.is_empty()).unwrap_or_else(|| "Violet".into()),
            relay: get("relay ").filter(|r| r.contains("://")),
        };
        let legacy_relay = s.relay.as_deref() == Some(LEGACY_RELAY);
        if legacy_relay {
            s.relay = None; // Follow the configured relay with the existing pairing keys.
        }
        let new_seed = s.seed == [0; 32];
        let old_pairing = s.peer.is_some() && s.pairing.is_none();
        if new_seed {
            s.seed = secure::random();
        }
        if old_pairing {
            s.pairing = Some(secure::random());
        }
        if new_seed || old_pairing || legacy_relay {
            let _ = s.save_to(path);
        }
        s
    }
    fn screenshot_pairing(&self) -> Option<String> {
        Some(format!("{}{}", secure::hex(&self.peer?), secure::hex(&self.pairing?)))
    }

    fn save(&self) {
        if let Err(e) = self.save_to(SAVED) {
            println!("agent: could not save: {e}");
        }
    }

    fn save_to(&self, path: &str) -> std::io::Result<()> {
        let mut t = format!("seed {}\nname {}\n", secure::hex(&self.seed), self.name.replace('\n', " "));
        if let Some(p) = self.peer {
            t += &format!("peer {}\npeer_name {}\n", secure::hex(&p), self.peer_name.replace('\n', " "));
            if let Some(id) = self.pairing {
                t += &format!("pairing {}\n", secure::hex(&id));
            }
            if let Some(r) = &self.relay {
                t += &format!("relay {}\n", r.replace('\n', ""));
            }
        }
        let next = format!("{path}.next");
        std::fs::write(&next, t)?;
        std::fs::rename(next, path)
    }

    /// Commit revocation before the running agent forgets its session. A failed
    /// write leaves the trusted peer intact and reports failure to the person.
    fn forget_peer_to(&mut self, path: &str) -> std::io::Result<()> {
        let mut cleared = self.clone();
        cleared.peer = None;
        cleared.pairing = None;
        cleared.peer_name.clear();
        cleared.relay = None;
        cleared.save_to(path)?;
        *self = cleared;
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Activity {
    Listening,
    Thinking,
    Speaking,
    Building,
}

struct Install {
    name: String,
    request: Option<String>,
    title: String,
    /// Bytes on the wire (compressed with raw DEFLATE when `deflate`).
    size: usize,
    /// The program's length and SHA-256 once inflated.
    bytes: usize,
    sha256: String,
    deflate: bool,
    data: Vec<u8>,
    started: Instant,
}

struct OverlayInstall {
    offer_id: String,
    name: String,
    title: String,
    arch: String,
    base: String,
    local_seq: u64,
    sha256: String,
    sig: String,
    size: usize,
    received: usize,
    last_pct: u8,
    stage_path: String,
    file: std::fs::File,
    started: Instant,
    write_error: Option<String>,
}

struct Agent {
    composer: faceplate::Composer,
    chat: chat::Chat,
    models: models::ModelPicker,
    typed_status_supported: bool,
    typed_retry_at: Option<Instant>,
    /// (9 Dec) The first run's card over Home (Home asked for it: `ui.agent sheet`), while it is up.
    sheet: Option<faceplate::Sheet>,
    emulator: bool,
    local_pending: bool,
    /// The Mac offers Violet Shield (its hello).
    shield_requested: bool,
    shield_polled: Option<Instant>,
    /// The phone's own choice (Settings › Phone Link, "shield-link"): off
    /// unless the user turned it on. Nothing Shield goes to the Mac while off.
    shield_on: bool,
    shield_checked: Option<Instant>,
    /// Settings › Agent › Speak replies to Mac messages (fp.agentSpeakMac): off by default.
    speak_mac_replies: bool,
    /// True while the Mac's current speaking turn originated as a typed Mac message.
    speech_origin_mac: bool,
    me: Identity,
    saved: Saved,
    /// Our relay: the shared setting "relay", else the built-in one.
    relay: String,
    /// The setting names the relay, overriding any a code named.
    relay_set: bool,
    /// The relay in use now.
    using: String,
    /// A Mac's code the camera read: pairing with it.
    invitation: Option<secure::Invitation>,
    /// Scanning: the camera thread's stop flag, and the last frame.
    scanning: Option<Arc<AtomicBool>>,
    preview: Option<(usize, usize, Vec<u8>)>,
    /// The camera did not start while scanning ("No camera here").
    camera_failed: bool,
    /// What the agent's screen has to say for a moment (a notice).
    notice: Option<faceplate::Notice>,
    /// The direct path: its thread, generation and key, where it is open,
    /// and when to try again.
    direct: Option<Sender<direct::Cmd>>,
    direct_gen: u32,
    direct_key: [u8; 32],
    direct_up: Option<String>,
    direct_next: Option<Instant>,
    direct_fails: u32,
    stun: Vec<String>,
    /// The link's generation: events from an older link are ignored.
    generation: u32,
    link: Option<link::Outbox>,
    room: [u8; 16],
    /// Unpaired: the secret in the QR code.
    secret: Option<[u8; 32]>,
    offer: Option<Offer>,
    session: Option<Session>,
    relay_up: bool,
    status: String,
    activity: Activity,
    level: f32,
    /// The agent's own voice now, 0 to 1 (what is being played).
    out_level: f32,
    lines: Vec<(bool, String)>,
    /// What the Mac is building for this phone (builds.rs): Home's tile and the chat's cards.
    builds: builds::Builds,
    /// Active personal "From your Mac" staged offer persisted at `/data/agent.offer.json`.
    staged_offer: Option<StagedOffer>,
    /// Compact `agent.offer` value (`KIND|STATE|PCT|TITLE` or `-`) to publish to Home.
    offer_pub: Option<String>,
    /// The offer Home showed before a card about a system of the Mac's took its place: back after it.
    next_offer: Option<StagedOffer>,
    /// A system of the Mac's on its way into the other boot slot, and what was last said of it.
    os_install: Option<os_install::OsInstall>,
    os_said: Option<os_install::Stand>,
    /// The Mac's systems in the boot slots, from before their restart on, and which system runs.
    os_records: Vec<os_install::Record>,
    os_now: Option<os_install::Now>,
    os_looked: Option<Instant>,
    os_files: os_install::Files,
    /// When this process started: the phone was just unlocked (runtime/open/device.rs `start_home`).
    started: Instant,
    /// The agent's words so far this turn, shown as they arrive.
    partial: Option<String>,
    install: Option<Install>,
    overlay_install: Option<OverlayInstall>,
    twin: twin::TwinEngine,
    /// Active Trusted UI enrollment poll: `(started_at, last_polled_at)`.
    overlay_enroll_poll: Option<(Instant, Instant)>,
    /// Staging path for incoming signed overlay ELF (matches `runtime/open/overlay.rs:staging_path("/apps/agent")`).
    overlay_stage_path: String,
    /// Injectable hook for the `overlay ...` and `update ...` runtime sys commands (defaults to `violet::sys`).
    sys_hook: Box<dyn FnMut(&str) -> String>,
    python_requested: Option<Instant>,
    locomo: locomo::Locomo,
    llm: llm::Broker,
    glass: glass::Broker,
    /// The newest installed app: (name, title).
    built: Option<(String, String)>,
    listening: Arc<AtomicBool>,
    muted: bool,
    /// User explicitly started a voice session (from Home, top ear, or Agent orb).
    home_session: bool,
    /// User tapped Talk before `session` finished connecting; send `mic` as soon as `on_hello` completes.
    pending_mic_wake: bool,
    /// When `pending_mic_wake` started waiting for `session` to connect.
    pending_mic_since: Option<Instant>,
    /// Whether this process currently holds a Power CPU wake lock (`wakelock 1`).
    wakelock_held: bool,
    /// When `wakelock 1` was last requested (for renewal before the 10-minute lapse).
    wakelock_at: Option<Instant>,
    /// Injectable hook for `wakelock 1` / `wakelock 0` (defaults to `violet::sys`).
    wakelock_hook: Box<dyn FnMut(bool) -> bool>,
    /// One-tap `/tmp/.faceplate-send` request queued while waiting for `session` to connect.
    pending_send: Option<String>,
    focused: bool,
    speech: Sender<voice::Speech>,
    speaking: bool,
    tx: Sender<Msg>,
    /// Screenshots taken for the Mac: each has its own frame id.
    shots: std::sync::Arc<std::sync::Mutex<u64>>,
    phone_epoch: Arc<std::sync::atomic::AtomicU32>,
    dirty: bool,
    mic_bytes: u64,
    gate: voice::Gate,
    offered: Instant,
    silence: u32,
    since: Instant,
}

/// An agent for the host tests: unpaired, in front, the relay not reached, no link and no
/// microphone (nothing is started; what it would send goes nowhere).
#[cfg(test)]
pub(crate) fn test_agent() -> Agent {
    let (tx, _) = mpsc::channel();
    let (speech, _) = mpsc::channel();
    let seed = [7; 32];
    Agent {
        composer: faceplate::Composer::new(),
        chat: chat::Chat::new(),
        models: models::ModelPicker::new(),
        typed_status_supported: false,
        typed_retry_at: None,
        sheet: None,
        emulator: false,
        local_pending: false,
        shield_requested: false,
        shield_polled: None,
        shield_on: false,
        shield_checked: None,
        speak_mac_replies: false,
        speech_origin_mac: false,
        me: Identity::from_seed(seed),
        saved: Saved { seed, peer: None, pairing: None, peer_name: String::new(), name: "Violet".into(), relay: None },
        relay: RELAY.into(),
        relay_set: false,
        using: RELAY.into(),
        invitation: None,
        scanning: None,
        preview: None,
        camera_failed: false,
        notice: None,
        direct: None,
        direct_gen: 0,
        direct_key: [0; 32],
        direct_up: None,
        direct_next: None,
        direct_fails: 0,
        stun: Vec::new(),
        generation: 0,
        link: None,
        room: [0; 16],
        secret: Some([3; 32]),
        offer: None,
        session: None,
        relay_up: false,
        status: String::new(),
        activity: Activity::Listening,
        level: 0.0,
        out_level: 0.0,
        lines: Vec::new(),
        builds: Default::default(),
        staged_offer: None,
        offer_pub: None,
        next_offer: None,
        os_install: None,
        os_said: None,
        os_records: vec![],
        os_now: None,
        os_looked: None,
        os_files: os_install::Files::test(),
        started: Instant::now(),
        partial: None,
        install: None,
        overlay_install: None,
        twin: twin::TwinEngine::new(),
        overlay_enroll_poll: None,
        overlay_stage_path: std::env::temp_dir()
            .join(format!("agent-overlay-test-{}.stage", std::process::id()))
            .display()
            .to_string(),
        sys_hook: Box::new(|_| String::from("enrolled=0 mac=none arch=aarch64 base=0000000000000000000000000000000000000000000000000000000000000000 probation=0 active=none rollbacks=0\n")),
        python_requested: None,
        locomo: locomo::Locomo::default(),
        llm: llm::Broker::default(),
        glass: glass::Broker::default(),
        built: None,
        listening: Arc::new(AtomicBool::new(false)),
        muted: true,
        home_session: false,
        pending_mic_wake: false,
        pending_mic_since: None,
        wakelock_held: false,
        wakelock_at: None,
        wakelock_hook: Box::new(|_| true),
        pending_send: None,
        focused: true,
        speech,
        speaking: false,
        tx,
        shots: Default::default(),
        phone_epoch: Default::default(),
        dirty: true,
        mic_bytes: 0,
        gate: voice::Gate::default(),
        offered: Instant::now(),
        silence: 0,
        since: Instant::now(),
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

impl Agent {
    fn paired(&self) -> bool {
        self.saved.peer.is_some()
    }

    /// (Re)connect to the room this phone belongs in.
    fn connect(&mut self) {
        self.composer.dictation=None;
        self.locomo.set_available(false);
        self.generation += 1;
        self.phone_epoch.fetch_add(1, Ordering::Relaxed);
        self.session = None;
        self.invalidate_chat_models();
        self.builds.lost(Instant::now());
        self.typed_status_supported = false;
        self.typed_retry_at = None;
        self.twin.on_disconnected();
        self.shield_requested = false;
        self.shield_polled = None;
        self.offer = None;
        self.relay_up = false;
        self.stop_direct();
        self.using = self.relay.clone();
        match (self.saved.peer, &self.invitation) {
            (Some(mac), _) => {
                self.invitation = None;
                self.secret = None;
                self.room = secure::session_room(&self.me.public(), &mac);
                self.status = format!("Looking for {}…", self.mac_name());
                if let Some(r) = self.saved.relay.clone().filter(|r| !self.relay_set || r == LOCAL_RELAY) {
                    self.using = r;
                }
            }
            (None, Some(inv)) => {
                // The Mac showed the code: its secret opens the room, on its relay.
                self.secret = Some(inv.secret);
                self.room = secure::pairing_room(&inv.secret);
                self.status = format!("Pairing with {}…", inv.name);
                if !self.relay_set || inv.relay == LOCAL_RELAY {
                    self.using = inv.relay.clone();
                }
            }
            (None, None) => {
                let s = secure::random::<32>();
                self.secret = Some(s);
                self.room = secure::pairing_room(&s);
                self.status = "Scan this code with Violet Agent on your Mac".into();
                // For tests and USB setups that pair without a camera.
                println!("agent: pairing code {}", self.pairing_url());
            }
        }
        let (tx, rx) = mpsc::channel();
        let gen = self.generation;
        let app = self.tx.clone();
        std::thread::spawn(move || {
            for e in rx {
                if app.send(Msg::Net(gen, e)).is_err() {
                    return;
                }
            }
        });
        self.link = Some(link::spawn(self.using.clone(), self.room, "phone", tx));
        self.update_mic();
        self.sync_wakelock();
        self.dirty = true;
    }

    /// The conversation's status word once a session is up, with its path (HANDOFF @fcf999b:
    /// "Connected to {mac} · direct" or "· relay").
    fn connected(&self) -> String {
        format!("Connected to {} · {}", self.mac_name(), if self.direct_up.is_some() { "direct" } else { "relay" })
    }

    /// The relay is reached, as the pairing screen says it (on the Mac, for a picture,
    /// `VIOLET_AGENT_RELAY=up` says so: the relay of the pictures is never there).
    fn relay_shown(&self) -> bool {
        self.relay_up || host_relay_up()
    }

    fn mac_name(&self) -> String {
        if self.saved.peer_name.is_empty() { "your Mac".into() } else { self.saved.peer_name.clone() }
    }

    fn pairing_url(&self) -> String {
        let s = self.secret.unwrap_or_default();
        format!("violet-agent:1?r={}&k={}&s={}&n=Violet", self.relay, secure::b64url(&self.me.public()), secure::b64url(&s))
    }

    /// A message to the Mac: over the direct path when it is open, else the relay.
    fn send_raw(&self, m: Vec<u8>) {
        if let (Some(d), Some(_)) = (&self.direct, &self.direct_up) {
            let _ = d.send(direct::Cmd::Send(m));
        } else if let Some(l) = &self.link {
            let _ = l.send(m);
        }
    }

    fn relay_send(&self, m: Vec<u8>) {
        if let Some(l) = &self.link {
            let _ = l.send(m);
        }
    }

    /// Look for a direct path: a new key, our candidates to the Mac, then probes.
    fn start_direct(&mut self) {
        if self.using == LOCAL_RELAY {
            return;
        }
        self.stop_direct();
        if self.stun.is_empty() || self.session.is_none() {
            return;
        }
        self.direct_gen += 1;
        self.direct_key = secure::random();
        let (tx, rx) = mpsc::channel();
        let (gen, app) = (self.direct_gen, self.tx.clone());
        std::thread::spawn(move || {
            for e in rx {
                if app.send(Msg::Direct(gen, e)).is_err() {
                    return;
                }
            }
        });
        self.direct = Some(direct::spawn(self.direct_key, self.stun.clone(), tx));
    }

    fn stop_direct(&mut self) {
        self.direct = None;
        self.direct_up = None;
        self.direct_gen += 1;
    }

    fn on_direct(&mut self, e: direct::Event) {
        match e {
            direct::Event::Gathered(cands) => {
                let key = secure::hex(&self.direct_key);
                self.send_json(json!({"t": "direct", "key": key, "cands": cands}));
            }
            direct::Event::Open(addr) => {
                println!("agent: direct path open to {addr}; the relay stands by");
                self.direct_up = Some(addr);
                self.direct_fails = 0;
                self.status = format!("Connected to {} · direct", self.mac_name());
            }
            direct::Event::Message(m) => self.on_net(link::Net::Message(m)),
            direct::Event::Down(why, unsent) => {
                let was_up = self.direct_up.take().is_some();
                self.direct = None;
                if !why.is_empty() {
                    println!("agent: direct path {}: {why}; using the relay", if was_up { "lost" } else { "not found" });
                    if self.session.is_some() {
                        self.send_json(json!({"t": "direct", "down": why}));
                        self.status = format!("Connected to {} · relay", self.mac_name());
                    }
                    // Try again later: 30 s, doubling to 10 minutes.
                    self.direct_fails += 1;
                    let wait = 30u64 << self.direct_fails.min(5).saturating_sub(1);
                    self.direct_next = Some(Instant::now() + Duration::from_secs(wait.min(600)));
                }
                for m in unsent {
                    self.relay_send(m);
                }
            }
        }
        self.dirty = true;
    }

    fn send(&mut self, kind: u8, body: &[u8]) {
        let Some(s) = self.session.as_mut() else { return };
        let mut plain = Vec::with_capacity(body.len() + 1);
        plain.push(kind);
        plain.extend_from_slice(body);
        let m = s.seal(&plain);
        self.send_raw(m);
    }

    /// Low-priority send for background telemetry (Shield) so interactive
    /// requests (VioletGlass, voice, control) always go ahead over the relay.
    fn send_low(&mut self, kind: u8, body: &[u8]) {
        let Some(s) = self.session.as_mut() else { return };
        let mut plain = Vec::with_capacity(body.len() + 1);
        plain.push(kind);
        plain.extend_from_slice(body);
        let m = s.seal(&plain);
        if let (Some(d), Some(_)) = (&self.direct, &self.direct_up) {
            let _ = d.send(direct::Cmd::Send(m));
        } else if let Some(l) = &self.link {
            let _ = l.send_low(m);
        }
    }

    fn send_json(&mut self, v: Value) {
        self.send(0x10, v.to_string().as_bytes());
    }

    /// (9 Dec, night, the owner: "messages sometimes don't reach the agent") words for the agent go over
    /// both paths: the direct one can die without a word (a NAT forgets it) while it still counts as up,
    /// and what went into it was lost. Sealed once, the Mac opens each counter once (Secure.swift
    /// `replay`), so the copy that arrives second is dropped there.
    fn send_json_sure(&mut self, v: Value) {
        let Some(s) = self.session.as_mut() else { return };
        let body = v.to_string();
        let mut plain = Vec::with_capacity(body.len() + 1);
        plain.push(0x10);
        plain.extend_from_slice(body.as_bytes());
        let m = s.seal(&plain);
        if let (Some(d), Some(_)) = (&self.direct, &self.direct_up) {
            let _ = d.send(direct::Cmd::Send(m.clone()));
        }
        self.relay_send(m);
    }

    /// No session while the relay is up: offer again every 4 s (a message lost on the way). With one, and a newer
    /// offer not answered, the Mac may have gone over to that one and no longer hear this: also again, but later, so
    /// that a slow answer still finds the offer it is for.
    fn should_offer_again(&self, now: Instant) -> bool {
        let wait = if self.session.is_some() { 15 } else { 4 };
        (self.session.is_none() || self.offer.is_some()) && self.relay_up
            && now.saturating_duration_since(self.offered) > Duration::from_secs(wait)
    }

    fn offer_hello(&mut self) {
        let mode = if self.paired() { secure::SESSION } else { secure::PAIRING };
        // Pairing with a code the Mac showed: prove we read its secret.
        let proof = self.invitation.as_ref().filter(|_| !self.paired()).map(|i| i.secret);
        let o = secure::offer(&self.me, secure::PHONE, mode, &self.room, proof.as_ref());
        self.relay_send(o.message.clone());
        self.offer = Some(o);
        self.offered = Instant::now();
    }

    fn on_net(&mut self, e: link::Net) {
        match e {
            link::Net::Connected => {
                self.relay_up = true;
                if self.paired() {
                    self.status = format!("Waiting for {}…", self.mac_name());
                }
            }
            link::Net::PeerUp => self.offer_hello(),
            link::Net::PeerDown => {
                let had_session = self.session.is_some();
                self.phone_epoch.fetch_add(1, Ordering::Relaxed);
                self.session = None;
                self.invalidate_chat_models();
        self.builds.lost(Instant::now());
        self.twin.on_disconnected();
                self.offer = None;
                self.stop_direct();
                self.abort_overlay_install();
                self.overlay_enroll_poll = None;
                if had_session && (self.home_session || !self.muted || self.speaking) {
                    self.end_voice_session(false);
                } else {
                    self.update_mic();
                    self.sync_wakelock();
                }
                if self.paired() {
                    self.status = format!("Waiting for {}…", self.mac_name());
                }
            }
            link::Net::Lost(why) => {
                println!("agent: relay: {why}");
                let had_session = self.session.is_some();
                self.relay_up = false;
                self.phone_epoch.fetch_add(1, Ordering::Relaxed);
                self.session = None;
                self.invalidate_chat_models();
        self.builds.lost(Instant::now());
        self.twin.on_disconnected();
                self.offer = None;
                self.stop_direct();
                self.abort_overlay_install();
                self.overlay_enroll_poll = None;
                if had_session && (self.home_session || !self.muted || self.speaking) {
                    self.end_voice_session(false);
                } else {
                    self.update_mic();
                    self.sync_wakelock();
                }
                self.status = "Reconnecting…".into();
            }
            link::Net::Message(m) if m.first() == Some(&secure::HELLO) => self.on_hello(&m),
            link::Net::Message(m) => {
                let plain = self.session.as_mut().and_then(|s| s.open(&m));
                if let Some(p) = plain {
                    self.on_record(&p);
                }
            }
        }
        self.dirty = true;
    }

    fn on_hello(&mut self, m: &[u8]) {
        let Some(h) = secure::parse_hello(m, &self.room) else {
            println!("agent: a HELLO that does not verify");
            return;
        };
        if h.role != secure::MAC {
            return;
        }
        let pairing = !self.paired();
        let trusted = match (pairing, self.saved.peer, self.secret, &self.invitation) {
            // The Mac's own code named its key.
            (true, _, Some(_), Some(inv)) => h.mode == secure::PAIRING && h.ed == inv.key,
            (true, _, Some(s), None) => h.mode == secure::PAIRING && secure::proof_ok(&s, &h),
            (false, Some(mac), _, _) => h.mode == secure::SESSION && h.ed == mac,
            _ => false,
        };
        if !trusted {
            println!("agent: refused a Mac that is not ours");
            return;
        }
        // The phone leads: only a Mac's answer to the offer it has out completes
        // a handshake; answers to older offers (crossed reconnects) are ignored.
        let ours = match self.offer.take() {
            Some(o) if o.x == h.answer => o,
            other => {
                self.offer = other;
                return;
            }
        };
        let phone = self.me.public();
        let Some(session) = secure::complete(ours, &h, secure::PHONE, &self.room, &phone, &h.ed) else { return };
        if pairing {
            let scanned = self.invitation.take();
            let local = scanned.as_ref().is_some_and(|i| i.relay == LOCAL_RELAY);
            println!("agent: paired with a new Mac{}", if local { " (local companion)" } else if scanned.is_some() { " (its code, read by the camera)" } else { "" });
            self.saved.peer = Some(h.ed);
            self.saved.pairing = Some(secure::random());
            self.saved.peer_name = scanned.as_ref().map(|i| i.name.clone()).unwrap_or_default();
            self.saved.relay = scanned.map(|i| i.relay).filter(|r| *r != self.relay);
            self.saved.save();
            self.chat.path = Some(chat::PATH.into());
            self.persist_chat();
            self.builds = Default::default();
            // the screen closes into the conversation; a notice says so (handset.js: 2.4 s)
            self.notice = Some(faceplate::Notice::new(format!("Paired with {}", self.mac_name()), "Say hello", 2400));
            // Both sides move to the session room now.
            self.connect();
            return;
        }
        self.phone_epoch.fetch_add(1, Ordering::Relaxed);
        self.session = Some(session);
        self.invalidate_chat_models();
        self.builds.lost(Instant::now());
        self.typed_status_supported = false;
        self.typed_retry_at = None;
        self.shield_requested = false;
        self.shield_polled = None;
        self.shield_on = shield_link_on();
        self.speak_mac_replies = speak_mac_replies_on();
        self.speech_origin_mac = false;
        self.shield_checked = Some(Instant::now());
        self.status = self.connected();
        self.say_hello();
        self.os_session();
        if !self.muted && (self.pending_mic_wake || self.home_session) {
            println!("agent: waking Mac voice session after handshake");
            self.send_json(json!({"t": "mic", "listening": true}));
        }
        self.pending_mic_wake = false;
        self.pending_mic_since = None;
        self.flush_pending_send();
        self.python_requested = None;
        self.ensure_python();
        self.update_mic();
        self.sync_wakelock();
        self.direct_fails = 0;
        self.start_direct();
    }

    /// What this phone is and can do. The Mac asks for it again (`hello_again`) when it was lost on the way.
    fn say_hello(&mut self) {
        let listening = !self.muted;
        let device = handshake_device_name(self.emulator);
        let (overlay_enrolled, overlay_base) = self.overlay_status();
        let (twin_gen, twin_commit) = self.twin.on_connected(&twin::SysTwinBackend);
        let update = (self.sys_hook)("update info");
        let slot_sectors = violet::fields(&update).get("slot").and_then(|v| v.parse::<u32>().ok()).unwrap_or(0);
        let mut hello = json!({
            "t": "hello",
            "typed_status": true,
            "conversation_id": self.chat.conversation,
            "message_ids": self.chat.known_ids(),
            "reset_pending": self.chat.reset_pending,
            "publisher_workspace": publisher::workspace(),
            "name": device,
            "version": 1,
            "listening": listening,
            "python": has_python(),
            "python_https": std::path::Path::new("/lib/python3.12/violet-https-v1").is_file(),
            "python_arch": true,
            "arch": if cfg!(target_pointer_width = "64") { "aarch64" } else { "aarch32" },
            "board": board_name(self.emulator),
            "staged_offers": true,
            "build_snapshot": 1,
            "custom_os_ota": slot_sectors >= 2,
            "overlay_enrolled": overlay_enrolled,
            "overlay_base": overlay_base,
            "twin": true,
            "base_commit": twin_commit,
            "state_generation": twin_gen,
            "speech_mulaw": true,
            "shield": self.shield_on,
            "speak_mac_replies": self.speak_mac_replies
        });
        self.owner_os_hello(&mut hello, slot_sectors);
        self.send_json(hello);
    }

    fn ensure_python(&mut self) {
        if self.session.is_none() || self.python_requested.is_some_and(|at| at.elapsed() < Duration::from_secs(660)) || has_python() {
            return;
        }
        // Read only each program's shebang. Nothing about a download or the
        // pairing needs to be recorded by the installer.
        let python = installed_python_app(&violet::sys("installed"), |name| {
            let mut head = [0; b"#!/bin/python3\n".len()];
            std::fs::File::open(format!("/apps/{name}")).and_then(|mut f| f.read_exact(&mut head)).is_ok() && &head == b"#!/bin/python3\n"
        });
        if python {
            self.python_requested = Some(Instant::now());
            self.send_json(json!({"t": "ensure_python"}));
        }
    }

    fn on_record(&mut self, p: &[u8]) {
        let (kind, body) = (p[0], &p[1..]);
        match kind {
            0x10 => {
                if let Ok(v) = serde_json::from_slice::<Value>(body) {
                    self.on_json(v);
                }
            }
            0x21 if body.len() >= 4 => {
                if self.allow_incoming_speech() {
                    let seg = u32::from_le_bytes(body[..4].try_into().unwrap());
                    let _ = self.speech.send(voice::Speech::Pcm(seg, body[4..].to_vec()));
                }
            }
            // The same speech in µ-law, half the bytes (the Mac sends it once our hello says "speech_mulaw").
            0x24 if body.len() >= 4 => {
                if self.allow_incoming_speech() {
                    let seg = u32::from_le_bytes(body[..4].try_into().unwrap());
                    let _ = self.speech.send(voice::Speech::Pcm(seg, voice::unmulaw(&body[4..])));
                }
            }
            0x33 => self.locomo.part(body),
            0x32 if self.shield_requested && self.shield_on && body.len() <= 512 => {
                violet::sys(&format!("shield-agent push {}", secure::hex(body)));
            }
            // a piece of a whole system (os_install.rs), only what the phone asked for
            0x34 => {
                if let Some(i) = self.os_install.as_mut() {
                    i.data(body, Instant::now());
                }
            }
            0x30 if body.len() >= 4 => {
                let offset = u32::from_le_bytes(body[..4].try_into().unwrap()) as u64;
                if self.overlay_install.is_some() {
                    self.write_overlay_chunk(offset, &body[4..]);
                } else if let Some(i) = self.install.as_mut() {
                    let (at, part) = (offset as usize, &body[4..]);
                    if at + part.len() <= i.size {
                        i.data[at..at + part.len()].copy_from_slice(part);
                    }
                }
            }
            _ => {}
        }
    }

    fn allow_incoming_speech(&self) -> bool {
        !self.speech_origin_mac || self.speak_mac_replies
    }

    fn apply_speak_mac_replies(&mut self, on: bool) {
        if on == self.speak_mac_replies {
            return;
        }
        self.speak_mac_replies = on;
        println!("agent: speak replies to Mac messages {}", if on { "on" } else { "off" });
        self.send_json(json!({"t": "speak_mac_replies", "on": on}));
        if !on && self.speech_origin_mac && (self.speaking || self.activity == Activity::Speaking) {
            self.stop_speaking(true);
        }
    }

    fn should_poll_shield(&mut self) -> bool {
        if self.session.is_none() || !self.shield_requested || !self.shield_on {
            return false;
        }
        self.glass.evict_expired();
        let relay_only = self.direct_up.is_none();
        if relay_only {
            // Completely pause background Shield polling over Chariot HTTP relay
            // while VioletGlass has in-flight requests or was recently active, and
            // never enqueue Shield while any relay uplink packet is already queued/in-flight.
            if self.glass.in_flight() > 0 || self.glass.recently_active(SHIELD_GLASS_QUIET) {
                return false;
            }
            if self.link.as_ref().is_some_and(|l| l.queued() >= 1) {
                return false;
            }
        }
        let cadence = if relay_only { SHIELD_POLL_RELAY } else { SHIELD_POLL_DIRECT };
        if self.shield_polled.is_some_and(|last| last.elapsed() < cadence) {
            return false;
        }
        true
    }

    fn poll_shield(&mut self) {
        if self.session.is_none() {
            return;
        }
        // Follow Settings: tell the Mac when the choice changes, so it starts
        // or stops its side (scoring, shield-verdicts.jsonl) and speech routing.
        if self.shield_checked.map_or(true, |at| at.elapsed() >= Duration::from_secs(2)) {
            self.shield_checked = Some(Instant::now());
            let on = shield_link_on();
            if on != self.shield_on {
                self.shield_on = on;
                self.shield_polled = None;
                println!("agent: Violet Shield {}", if on { "on" } else { "off" });
                self.send_json(json!({"t": "shield", "on": on}));
            }
            self.apply_speak_mac_replies(speak_mac_replies_on());
        }
        if !self.should_poll_shield() {
            return;
        }
        let command = if self.shield_polled.is_some() { "shield-agent pull" } else { "shield-agent start" };
        self.shield_polled = Some(Instant::now());
        if let Some(bytes) = secure::unhex(&violet::sys(command)).filter(|bytes| !bytes.is_empty()) {
            self.send_low(0x31, &bytes);
        }
    }

    fn on_json(&mut self, v: Value) {
        let t = v["t"].as_str().unwrap_or("");
        let text = |k: &str| v[k].as_str().unwrap_or("").to_string();
        match t {
            "publisher_proof_request" if self.session.is_some() => {
                if let Some(id) = v["id"].as_str().filter(|id| id.len() == 36) {
                    self.send_json(json!({"t":"publisher_proof","id":id,"proof":publisher::proof(&v)}));
                }
            }
            "locomo_available" => {
                self.locomo.set_available(v["enabled"].as_bool().unwrap_or(true));
                self.locomo.set_endpoint(&v);
            }
            "locomo_library" => self.locomo.library(&v),
            "locomo_control_status" => {
                if let Some(message) = v["message"].as_str() { self.locomo.status(message); }
            }
            "locomo_status" | "locomo_track" | "locomo_end" => self.locomo.record(&v),
            "llm_delta" | "llm_status" | "llm_result" => self.llm.answer(&v),
            "glass_resp" | "glass_chunk" | "glass_end" => self.glass.answer(&v),
            "llm_available" => self.llm.available = v["enabled"] == true,
            "hello" => {
                if let Some(supported) = v["typed_status"].as_bool() { self.typed_status_supported = supported; }
                self.typed_retry_at = None;
                self.flush_pending_send();
                self.llm.available = v["llm"] == true;
                self.locomo.set_available(v["locomo"] == true);
                self.locomo.set_endpoint(&v);
                if let Some(request) = self.locomo.resume() {
                    self.send_json(request);
                }
                self.shield_requested = v["shield"].as_bool() == Some(true);
                if !self.shield_requested { self.shield_polled = None; }
                let name = text("name");
                if !name.is_empty() && name != self.saved.peer_name {
                    self.saved.peer_name = name;
                    self.saved.save();
                }
                let agent = text("agent_name");
                if !agent.is_empty() && agent != self.saved.name {
                    self.saved.name = agent.chars().take(24).collect();
                    self.saved.save();
                }
                self.status = self.connected();
            }
            // The Mac's candidates for the direct path, or word that it failed there.
            "direct" => {
                if v["down"].is_string() {
                    if self.direct_up.is_some() || self.direct.is_some() {
                        println!("agent: the Mac lost the direct path: {}", v["down"]);
                        self.direct = None; // its thread hands back what it holds
                        self.direct_up = None;
                        self.direct_next = Some(Instant::now() + Duration::from_secs(30));
                    }
                    return;
                }
                let peers: Vec<std::net::SocketAddrV4> = v["cands"].as_array().map_or(Vec::new(), |a| a.iter().filter_map(|c| c.as_str()?.parse().ok()).collect());
                println!("agent: the Mac's candidates: {}", peers.iter().map(|p| p.to_string()).collect::<Vec<_>>().join(" "));
                if let Some(d) = &self.direct {
                    let _ = d.send(direct::Cmd::Punch(peers));
                }
            }
            "chat_models" => self.receive_chat_models(&v),
            "typed_status" => self.receive_typed_status(&v),
            "conversation_status" => self.receive_conversation_status(&v),
            "new_conversation" => self.receive_new_conversation(&v),
            "state" => {
                if !self.chat_packet_current(&v) { return }
                let was = self.activity;
                match v["origin"].as_str() {
                    Some("mac_text") => self.speech_origin_mac = true,
                    Some("phone") => self.speech_origin_mac = false,
                    _ if v["state"].as_str() != Some("speaking") => self.speech_origin_mac = false,
                    _ => {}
                }
                self.activity = match v["state"].as_str() {
                    Some("thinking") => Activity::Thinking,
                    Some("speaking") if self.allow_incoming_speech() => Activity::Speaking,
                    Some("building") => Activity::Building,
                    _ => Activity::Listening,
                };
                // it has heard that you stopped speaking (agent.js: a tick as it begins to think)
                if was == Activity::Listening && self.activity == Activity::Thinking && !self.muted {
                    violet::faceplate::feel::haptic("tick");
                }
                if let Some(s) = v["detail"].as_str() {
                    self.status = s.to_string();
                }
            }
            "dictation" => self.dictation_reply(&v),
            // (what goes with each hello was lost with it)
            "hello_again" => {
                self.say_hello();
                self.os_session();
            }
            "builds" => {
                if let Some(sequence) = self.builds.take(&v) {
                    self.tell_failed_builds();
                    self.send_json(json!({"t": "builds_applied", "sequence": sequence}));
                    self.dirty = true;
                }
            }
            // a Violet Agent from before `builds`
            "mission_build" => {
                self.dirty |= self.builds.take_one(&v);
                self.tell_failed_builds();
            }
            "staged_offer" => self.receive_staged_offer(&v),
            "offer_status" => self.receive_offer_status(&v),
            "clear_offer" | "staged_offer_clear" => {
                if !self.os_restart_waits() {
                    self.cancel_os_install(false);
                    self.clear_staged_offer();
                }
            }
            "os_install" => self.receive_os_install(&v),
            "os_cancel" => self.receive_os_cancel(&v),
            "os_ack" => self.receive_os_ack(&v),
            "transcript" => {
                if !self.chat_packet_current(&v) { return }
                let user = v["who"] == "user";
                let mut words = text("text");
                if words.len() > 16384 {
                    let mut end = 16384;
                    while !words.is_char_boundary(end) { end -= 1; }
                    words.truncate(end);
                }
                let id = v["message_id"].as_str().unwrap_or("");
                if !id.is_empty() && self.chat.seen(id, user) { return }
                if v["final"].as_bool().unwrap_or(true) {
                    if !user {
                        self.partial = None;
                    }
                    if !words.is_empty() {
                        self.lines.push((user, words));
                    }
                    let n = self.lines.len();
                    if n > 12 {
                        self.lines.drain(..n - 12);
                    }
                    if !id.is_empty() { self.chat.remember_transcript(id, user); }
                    self.persist_chat();
                } else if !user {
                    self.partial = Some(words);
                }
            }
            "say_stop" => self.stop_speaking(false),
            // The Mac's speaker (RoseOS's): duck, unduck, pause, resume, stop.
            "audio" => {
                let kind = v["ctl"]["type"].as_str().unwrap_or("").to_string();
                let gain = v["ctl"]["gain"].as_f64().unwrap_or(0.25) as f32;
                if kind == "stop" {
                    self.activity = Activity::Listening;
                    self.speech_origin_mac = false;
                } else if !self.allow_incoming_speech() {
                    return;
                }
                let _ = self.speech.send(voice::Speech::Control(kind, gain));
            }
            "store_python_result" => {
                self.python_requested = None;
                let text = if v["ok"] == true && (v["restart"] == true || has_python()) {
                    if v["restart"] == true { "Restart to use Python apps" } else { "Python apps are ready" }
                } else { "Python setup failed. Tap Retry setup in the Store." };
                violet::sys(&format!("notify {text}"));
            }
            "install" => self.begin_install(&v),
            "overlay_enroll" => self.handle_overlay_enroll(&v),
            "overlay_status" => self.send_overlay_status("ok"),
            "overlay_install" => self.begin_overlay_install(&v),
            "overlay_install_end" => self.finish_overlay_install(),
            "twin_manifest" if self.session.is_some() => {
                let id = v.get("id");
                let msg = self.twin.build_manifest(&twin::SysTwinBackend, id);
                self.send_json(msg);
            }
            "twin_fetch" if self.session.is_some() => {
                let mut twin = std::mem::take(&mut self.twin);
                twin.handle_fetch(&twin::SysTwinBackend, &v, |k, d| self.send(k, d));
                self.twin = twin;
            }
            // The installed apps and the room left, for the Mac to list or free space.
            "apps" => {
                let mut apps = Vec::new();
                let mut free = 0u64;
                for line in violet::sys("installed").lines() {
                    let f: Vec<&str> = line.split('\t').collect();
                    match f.as_slice() {
                        [".free", n, ..] => free = n.parse().unwrap_or(0),
                        [name, n, title, ..] => apps.push(json!({"name": name, "bytes": n.parse::<u64>().unwrap_or(0), "title": title})),
                        _ => {}
                    }
                }
                self.send_json(json!({"t": "apps", "apps": apps, "free": free, "python": has_python(), "python_https": std::path::Path::new("/lib/python3.12/violet-https-v1").is_file(), "python_arch": true}));
            }
            "uninstall" => {
                let name = text("name");
                let r = if secure_name(&name) { violet::sys(&format!("uninstall {name}")) } else { "error bad name".into() };
                let ok = r.starts_with("ok");
                println!("agent: uninstall {name} -> {r}");
                if ok && self.built.as_ref().is_some_and(|(n, _)| *n == name) {
                    self.built = None;
                }
                let error = r.strip_prefix("error ").unwrap_or("").to_string();
                self.send_json(json!({"t": "uninstalled", "name": name, "ok": ok, "error": error}));
                if ok {
                    self.poll_twin(true);
                }
            }
            "install_end" => self.finish_install(),
            "open" => {
                let name = text("name");
                if secure_name(&name) {
                    self.open_app(&name);
                }
            }
            "unpair" => self.unpair(false),
            // Rose's eyes and hands (control.rs): run off the main loop, answered when done.
            "phone" => {
                let id = v["id"].as_u64().unwrap_or(0);
                let action = text("action");
                let args = v["args"].clone();
                let tx = self.tx.clone();
                let shots = self.shots.clone();
                let epoch = self.phone_epoch.clone();
                let requested = epoch.load(Ordering::Relaxed);
                let pairing = self.saved.screenshot_pairing();
                std::thread::spawn(move || {
                    let mut n = shots.lock().map(|g| *g).unwrap_or(0);
                    let result = control::run(&action, &args, &mut n, pairing.as_deref(), || epoch.load(Ordering::Relaxed) == requested);
                    if let Ok(mut g) = shots.lock() {
                        *g = n;
                    }
                    let _ = tx.send(Msg::Phone(requested, id, result));
                });
            }
            _ => {}
        }
    }

    /// An app's request for the Mac's model (llm.rs): to the Mac, or an error back.
    fn llm_request(&mut self, r: llm::Request) {
        match self.llm.start(&r, self.session.is_some()) {
            Ok((id, msg, parts)) => {
                println!("agent: model request {id} from {} ({} image bytes)", r.app, r.images.iter().map(|i| i.data.len()).sum::<usize>());
                self.send_json(msg);
                for part in parts {
                    self.send(0x40, &part);
                }
            }
            Err(e) => {
                let _ = r.reply.send(e);
            }
        }
    }

    fn open_app(&mut self, name: &str) {
        let result = violet::sys(&format!("open /apps/{name}"));
        let ok = result == "ok";
        let reason = result.strip_prefix("error ").unwrap_or(&result);
        if !ok {
            self.status = format!("Couldn’t open {name} · {reason}");
            self.dirty = true;
        }
        self.send_json(json!({"t": "opened", "name": name, "ok": ok, "error": if ok { "" } else { reason }}));
    }

    fn begin_install(&mut self, v: &Value) {
        let name = v["name"].as_str().unwrap_or("").to_string();
        let size = v["size"].as_u64().unwrap_or(0) as usize;
        let request = v["request"].as_str().map(String::from);
        if !secure_name(&name) || size == 0 || size > 8 << 20 {
            self.send_json(json!({"t": "installed", "name": name, "request": request, "ok": false, "error": "bad name or size"}));
            return;
        }
        let title = v["title"].as_str().unwrap_or(&name).to_string();
        self.status = format!("Installing {title}…");
        self.activity = Activity::Building;
        let deflate = v["encoding"] == "deflate";
        let bytes = v["bytes"].as_u64().map_or(size, |b| b as usize);
        let sha256 = v["sha256"].as_str().unwrap_or("").to_string();
        self.abort_overlay_install();
        if let Some(offer) = self.staged_offer.as_mut() {
            if offer.matches_app_install(&name, &title, request.as_deref()) {
                offer.state = "installing".into();
                offer.pct = 20;
                offer.persist();
                let compact = offer.compact_setting();
                let offer_id = offer.offer_id.clone();
                self.offer_pub = Some(compact);
                self.send_json(json!({"t": "offer_status", "offer_id": offer_id, "state": "installing", "pct": 20}));
            }
        }
        self.install = Some(Install { name, request, title, size, bytes, sha256, deflate, data: vec![0; size], started: Instant::now() });
    }

    fn finish_install(&mut self) {
        let Some(i) = self.install.take() else { return };
        let staged = "/apps/.agent-install";
        println!("agent: install {}: {} bytes arrived in {} ms over the {}", i.name, i.size, i.started.elapsed().as_millis(), if self.direct_up.is_some() { "direct path" } else { "relay" });
        let data = if i.deflate {
            miniz_oxide::inflate::decompress_to_vec_with_limit(&i.data, 8 << 20).unwrap_or_default()
        } else {
            i.data.clone()
        };
        let digest = secure::hex(&secure::sha256(&[&data]));
        // Compressed programs are kept compressed ("VZ1", the length, the DEFLATE):
        // the Open Runtime runs the program and stores half the bytes.
        let package = data.starts_with(b"VGZ1");
        let stored = if i.deflate && !package {
            let mut v = b"VZ1\0".to_vec();
            v.extend_from_slice(&(data.len() as u32).to_le_bytes());
            v.extend_from_slice(&i.data);
            v
        } else {
            data.clone()
        };
        let r = if data.len() != i.bytes || digest != i.sha256 {
            format!("error the program arrived damaged ({} of {} bytes)", data.len(), i.bytes)
        } else if let Err(e) = std::fs::write(staged, &stored) {
            let _ = std::fs::remove_file(staged);
            format!("error {e}")
        } else {
            let result = violet::sys(&format!("install {} {}", i.name, i.title));
            let _ = std::fs::remove_file(staged);
            result
        };
        let ok = r.starts_with("ok");
        // an application installed
        if ok {
            violet::faceplate::feel::haptic("success");
        }
        let ms = i.started.elapsed().as_millis() as u64;
        println!("agent: install {} -> {r} in {ms} ms", i.name);
        // The runtime stored a package that replaces one but unpacks it at the next start.
        let restart = ok && r.contains("after-restart");
        if restart {
            self.status = format!("{} is installed: restart the phone to use it", i.title);
        } else if ok && package {
            self.status = format!("{} is installed", i.title);
        } else if ok {
            self.built = Some((i.name.clone(), i.title.clone()));
            self.status = format!("{} is installed", i.title);
        } else {
            self.status = format!("Could not install {}", i.title);
        }
        self.activity = Activity::Listening;
        let error = r.strip_prefix("error ").unwrap_or("").to_string();
        self.send_json_sure(json!({"t": "installed", "name": i.name, "request": i.request, "ok": ok, "error": error, "ms": ms, "restart": restart}));
        if ok {
            self.poll_twin(true);
        }
        if let Some(offer) = self.staged_offer.clone() {
            if offer.matches_app_install(&i.name, &i.title, i.request.as_deref()) {
                if ok {
                    self.send_json(json!({"t": "offer_status", "offer_id": offer.offer_id, "state": "installed", "pct": 100}));
                    self.clear_staged_offer();
                } else {
                    if let Some(cur) = self.staged_offer.as_mut() {
                        cur.state = "failed".into();
                        cur.pct = 0;
                        if !error.is_empty() {
                            cur.summary = error.clone();
                        }
                        cur.persist();
                        self.offer_pub = Some(cur.compact_setting());
                    }
                    self.send_json(json!({"t": "offer_status", "offer_id": offer.offer_id, "state": "failed", "pct": 0, "message": error}));
                }
            }
        }
    }

    fn stop_speaking(&mut self, tell: bool) {
        let _ = self.speech.send(voice::Speech::Control("stop".into(), 1.0));
        if tell {
            self.send_json(json!({"t": "stop", "at": now_ms()}));
        }
        self.speaking = false;
        self.out_level = 0.0;
        self.activity = Activity::Listening;
        self.sync_wakelock();
    }

    fn unpair(&mut self, tell: bool) {
        if let Err(e) = self.saved.forget_peer_to(SAVED) {
            println!("agent: could not unpair: {e}");
            self.composer.message = "Could not unpair. Try again.".into();
            self.dirty = true;
            return;
        }
        self.locomo = locomo::Locomo::default();
        self.locomo.status("Pair Violet Agent with the Mac to make songs.");
        if tell {
            self.send_json_sure(json!({"t": "unpair"}));
        }
        self.end_voice_session(false);
        println!("agent: unpaired");
        self.phone_epoch.fetch_add(1, Ordering::Relaxed);
        violet::sys("screen-access forget");
        self.invitation = None;
        self.composer = faceplate::Composer::new();
        self.forget_mac_offers();
        self.builds = Default::default();
        self.lines.clear();
        let path = self.chat.path.clone();
        self.chat = chat::Chat::new();
        self.chat.path = path;
        let _ = std::fs::remove_file(chat::PATH);
        let _ = std::fs::remove_file(format!("{}.next", chat::PATH));
        self.built = None;
        self.pending_send = None;
        self.connect();
    }

    /// Listening whenever paired and not muted, in front or not: the runtime
    /// keeps the agent's microphone on in the background (Home shows a mic).
    fn update_mic(&mut self) {
        let on = self.session.is_some() && (!self.muted || (self.focused && self.composer.dictation.as_ref().is_some_and(|d|d.ready)));
        self.listening.store(on, Ordering::Relaxed);
    }

    /// True while a live voice session needs CPU/network continuity (including while muted
    /// inside an active session or while awaiting initial handshake after tapping Talk).
    pub(crate) fn voice_session_active(&self) -> bool {
        (self.home_session || !self.muted || self.speaking)
            && (self.session.is_some() || self.pending_mic_since.is_some())
    }

    /// Header corners describe a live conversation. Playback from a typed message or
    /// a delayed Audible event after End does not start that conversation.
    pub(crate) fn header_voice_active(&self) -> bool {
        (self.home_session || !self.muted)
            && (self.session.is_some() || self.pending_mic_since.is_some())
    }

    /// Hold a CPU wake lock only while a live voice session is active, renewing before the
    /// runtime's 10-minute lapse and releasing immediately on hangup/revocation/disconnect.
    pub(crate) fn sync_wakelock(&mut self) {
        self.sync_wakelock_at(Instant::now());
    }

    pub(crate) fn sync_wakelock_at(&mut self, now: Instant) {
        // (a system on its way needs the network and the slot with the screen off too)
        if self.voice_session_active() || self.os_install.is_some() {
            let need = if self.wakelock_held {
                self.wakelock_at.is_none_or(|t| now.saturating_duration_since(t) >= WAKELOCK_RENEW)
            } else {
                self.wakelock_at.is_none_or(|t| now.saturating_duration_since(t) >= WAKELOCK_RETRY)
            };
            if need {
                self.wakelock_held = (self.wakelock_hook)(true);
                self.wakelock_at = Some(now);
            }
        } else {
            if self.wakelock_held {
                let _ = (self.wakelock_hook)(false);
                self.wakelock_held = false;
            }
            self.wakelock_at = None;
        }
    }

    /// End the active live voice session completely: clear state, stop speaker and mic capture,
    /// optionally notify the paired Mac, and release any wake lock immediately.
    pub(crate) fn end_voice_session(&mut self, tell_mac: bool) {
        self.home_session = false;
        self.pending_mic_wake = false;
        self.pending_mic_since = None;
        self.muted = true;
        self.level = 0.0;
        self.stop_speaking(tell_mac);
        self.update_mic();
        self.gate.reset_buffers();
        self.silence = 0;
        if tell_mac {
            self.send_json(json!({"t": "mic", "listening": false, "end": true}));
        }
        self.sync_wakelock();
        self.dirty = true;
    }

    /// Abort a pending tap-to-talk attempt if the Mac session does not come up in time,
    /// so a failed start neither leaks a wake lock nor wakes capture unexpectedly later.
    pub(crate) fn check_pending_mic_timeout(&mut self, now: Instant) {
        if self.session.is_none()
            && (self.pending_mic_wake || self.home_session)
            && self.pending_mic_since.is_some_and(|at| now.saturating_duration_since(at) >= PENDING_MIC_TIMEOUT)
        {
            println!("agent: voice connect timed out");
            self.end_voice_session(false);
            self.status = format!("Could not reach {}", self.mac_name());
        }
    }

    /// Microphone permission was revoked while active: immediately tear down capture and
    /// release power holds.
    pub(crate) fn on_mic_permission_denied(&mut self, why: String) {
        println!("agent: {why}");
        if self.composer.dictation.is_some() {
            self.cancel_dictation();
            self.composer.message = "Microphone access denied".into();
        }
        self.end_voice_session(true);
        self.status = why;
        self.dirty = true;
    }

    /// Handle a Home / top-band / power-key voice IPC verb (`talk`, `mute`, `barge`, `end`).
    /// Returns true when queued mic chunks should be drained.
    pub(crate) fn handle_agent_cmd(&mut self, verb: &str) -> bool {
        match verb {
            "talk" => {
                self.home_session = true;
                self.muted = false;
                self.speech_origin_mac = false;
                self.update_mic();
                if self.session.is_some() {
                    self.pending_mic_wake = false;
                    self.pending_mic_since = None;
                    self.send_json(json!({"t": "mic", "listening": true}));
                } else {
                    self.pending_mic_wake = true;
                    self.pending_mic_since = Some(Instant::now());
                    if !self.relay_up {
                        self.relay_send(Vec::new());
                    }
                }
                self.sync_wakelock();
                self.dirty = true;
                false
            }
            "mute" => {
                self.home_session = true;
                self.muted = true;
                self.pending_mic_wake = false;
                // Muting a pending call keeps its connection deadline. The handshake
                // will stay muted, and failure to connect still ends the session.
                if self.session.is_some() {
                    self.pending_mic_since = None;
                } else if self.pending_mic_since.is_none() {
                    self.pending_mic_since = Some(Instant::now());
                }
                self.update_mic();
                self.gate.reset_buffers();
                self.silence = 0;
                self.send_json(json!({"t": "mic", "listening": false, "end": false}));
                self.sync_wakelock();
                self.dirty = true;
                true
            }
            "barge" => {
                self.home_session = true;
                self.stop_speaking(true);
                self.muted = false;
                self.speech_origin_mac = false;
                self.update_mic();
                if self.session.is_some() {
                    self.pending_mic_wake = false;
                    self.pending_mic_since = None;
                    self.send_json(json!({"t": "mic", "listening": true, "barge": true}));
                } else {
                    self.pending_mic_wake = true;
                    self.pending_mic_since = Some(Instant::now());
                    if !self.relay_up {
                        self.relay_send(Vec::new());
                    }
                }
                self.sync_wakelock();
                self.dirty = true;
                false
            }
            "end" => {
                self.end_voice_session(true);
                true
            }
            "unpair" => {
                self.unpair(true);
                true
            }
            "offer_accept" => {
                self.accept_staged_offer(false);
                false
            }
            "offer_try" => {
                self.accept_staged_offer(true);
                false
            }
            "offer_dismiss" => {
                self.dismiss_staged_offer();
                false
            }
            "revert_custom_os" => {
                self.revert_custom_os();
                false
            }
            _ => false,
        }
    }

    /// Receive a Mac → Phone `staged_offer` (single-slot latest-draft-wins; supports `supersedes`).
    pub(crate) fn receive_staged_offer(&mut self, v: &Value) {
        let Some(mut offer) = StagedOffer::from_json(v, &self.mac_name()) else {
            return;
        };
        offer.accepted = false;
        offer.as_try = false;
        if offer.raw_kind == "os_full" && offer.state != "building" {
            offer.state = "ready".into();
        }
        offer.can_try = offer.can_try && self.can_try();
        if self.os_install.is_some() || self.os_restart_waits() {
            // the card stays with the system on its way; the same offer again is told where it is
            // (another one would be lost with the restart, so the Mac keeps it to send again)
            if self.staged_offer.as_ref().is_some_and(|o| o.offer_id == offer.offer_id) {
                self.say_os_install();
            } else {
                self.refuse_offer(&offer.offer_id);
            }
            return;
        }
        if let Some(prev) = &self.staged_offer {
            let supersedes = v["supersedes"].as_str().unwrap_or("");
            if !supersedes.is_empty() && supersedes == prev.offer_id {
                println!("agent: staged_offer {} supersedes {}", offer.offer_id, prev.offer_id);
            } else {
                println!("agent: staged_offer {} replaces {}", offer.offer_id, prev.offer_id);
            }
        } else {
            println!("agent: staged_offer {} ({}) \"{}\"", offer.offer_id, offer.kind, offer.title);
        }
        offer.persist();
        let compact = offer.compact_setting();
        let offer_id = offer.offer_id.clone();
        let state = offer.state.clone();
        let pct = offer.pct;
        self.staged_offer = Some(offer);
        self.offer_pub = Some(compact);
        self.send_json(json!({
            "t": "offer_status",
            "offer_id": offer_id,
            "state": state,
            "pct": pct
        }));
    }

    /// Receive a Mac → Phone `offer_status` update (progress, installed, failed, cleared).
    pub(crate) fn receive_offer_status(&mut self, v: &Value) {
        let state = v["state"].as_str().unwrap_or("").trim();
        let incoming_id = v["offer_id"].as_str().unwrap_or("");
        let said = said(v);
        let Some(cur) = self.staged_offer.as_mut() else {
            return;
        };
        if !incoming_id.is_empty() && incoming_id != cur.offer_id {
            return;
        }
        // Of a whole system the phone itself says where it is once it has the manifest, and
        // whether it was installed: the Mac can only call it off.
        if cur.raw_kind == "os_full" {
            let off = matches!(state, "failed" | "cleared" | "superseded" | "reverted");
            if matches!(state, "installed" | "applied") || self.os_restart_waits() || (self.os_install.is_some() && !off) {
                return;
            }
            self.cancel_os_install(false);
        }
        let Some(cur) = self.staged_offer.as_mut() else { return };
        match state {
            "building" | "compiling" => {
                cur.state = "building".into();
                if let Some(p) = v["pct"].as_u64() {
                    cur.pct = (p.min(100)) as u8;
                }
                if let Some(msg) = said {
                    cur.summary = msg;
                }
                cur.persist();
                self.offer_pub = Some(cur.compact_setting());
            }
            "installing" | "downloading" | "verifying" => {
                cur.state = "installing".into();
                if let Some(p) = v["pct"].as_u64() {
                    cur.pct = (p.min(100)) as u8;
                }
                if let Some(msg) = said {
                    cur.summary = msg;
                }
                cur.persist();
                self.offer_pub = Some(cur.compact_setting());
            }
            "installed" | "applied" => {
                let was_os = cur.kind == "os";
                let mac_name = cur.mac_name.clone();
                let title = cur.title.clone();
                let summary = cur.summary.clone();
                let raw_kind = cur.raw_kind.clone();
                let target_name = cur.target_name.clone();
                let base_version = cur.base_version;
                let local_seq = cur.local_seq;
                if was_os {
                    persist_custom_os(&mac_name, &title, &summary, &raw_kind, &target_name, base_version, local_seq);
                    self.tell_custom_os();
                }
                violet::faceplate::feel::haptic("success");
                self.clear_staged_offer();
            }
            "cleared" | "superseded" | "reverted" => {
                self.clear_staged_offer();
            }
            "failed" => {
                cur.state = "failed".into();
                cur.pct = 0;
                if let Some(msg) = said {
                    cur.summary = msg;
                }
                cur.persist();
                self.offer_pub = Some(cur.compact_setting());
                violet::faceplate::feel::haptic("error");
            }
            "ready" => {
                cur.state = "ready".into();
                cur.pct = 0;
                cur.persist();
                self.offer_pub = Some(cur.compact_setting());
            }
            _ => {}
        }
    }

    pub(crate) fn clear_staged_offer(&mut self) {
        self.staged_offer = None;
        StagedOffer::clear_files();
        self.offer_pub = Some("-".into());
        if let Some(next) = self.next_offer.take() {
            next.persist();
            self.offer_pub = Some(next.compact_setting());
            self.staged_offer = Some(next);
        }
    }

    /// Home → Agent `offer_accept`: transition in-place to installing (or stay building with queued install) and notify Mac.
    /// `as_try` (`offer_try`): only for one start of it.
    pub(crate) fn accept_staged_offer(&mut self, as_try: bool) {
        if self.os_install.is_some() || self.os_restart_waits() {
            return;
        }
        let Some(offer) = self.staged_offer.as_mut().filter(|o| !matches!(o.state.as_str(), "restart_ready" | "rolled_back" | "unreachable" | "trying" | "went_back")) else {
            return;
        };
        // The owner chose already, and the Mac builds it: that choice stands. (Any app in front can
        // write `agent.cmd`, and would turn a try into an install.)
        if offer.raw_kind == "os_full" && offer.accepted && offer.state == "building" {
            return;
        }
        if as_try && !offer.can_try {
            // (not installed for good instead)
            let offer_id = offer.offer_id.clone();
            return self.os_failed(&offer_id, os_install::NO_TRY.into());
        }
        offer.accepted = true;
        offer.as_try = as_try;
        let still_building = offer.state == "building";
        if offer.raw_kind == "os_full" {
            // the Mac builds it now, and sends it once it is whole
            offer.state = "building".into();
            offer.pct = 0;
            offer.summary = "Your Mac is building it".into();
        } else if still_building {
            offer.summary = "Installing when ready…".into();
        } else {
            offer.state = "installing".into();
            offer.pct = 0;
        }
        offer.persist();
        let compact = offer.compact_setting();
        let offer_id = offer.offer_id.clone();
        let kind = offer.raw_kind.clone();
        let target_name = offer.target_name.clone();
        let status_state = offer.state.clone();
        let status_pct = offer.pct;
        self.offer_pub = Some(compact);
        println!("agent: accept_offer {offer_id} ({kind}{})", if as_try { ", to try it" } else { "" });
        let accept = offer.saying_try(json!({
            "t": "accept_offer",
            "offer_id": offer_id,
            "kind": kind,
            "target_name": target_name
        }));
        self.send_json(accept);
        self.send_json(json!({
            "t": "offer_status",
            "offer_id": offer_id,
            "state": status_state,
            "pct": status_pct
        }));
    }

    /// Home → Agent `offer_dismiss`: clear offer locally (even while installing/failed) and notify Mac.
    pub(crate) fn dismiss_staged_offer(&mut self) {
        // (a system that waits for the restart is the next start already)
        if self.dismiss_os_card() || self.os_restart_waits() {
            return;
        }
        let Some(offer) = self.staged_offer.take() else {
            self.clear_staged_offer();
            return;
        };
        if offer.kind == "os" {
            self.abort_overlay_install();
            self.cancel_os_install(true);
        }
        self.clear_staged_offer();
        println!("agent: dismiss_offer {}", offer.offer_id);
        self.send_json(json!({
            "t": "dismiss_offer",
            "offer_id": offer.offer_id,
            "kind": offer.raw_kind,
            "target_name": offer.target_name
        }));
    }

    /// Settings → Agent `revert_custom_os`: unshadow any active overlay, clear custom OS metadata, and notify Mac.
    pub(crate) fn revert_custom_os(&mut self) {
        let r = (self.sys_hook)("overlay revert-all");
        println!("agent: revert_custom_os overlay revert-all -> {}", r.trim());
        let _ = std::fs::remove_file(CUSTOM_OS_DATA_PATH);
        self.tell_custom_os();
        // (one that waits for the restart is the next start already: its card stays)
        if self.staged_offer.as_ref().is_some_and(|o| o.kind == "os") && !self.os_restart_waits() {
            self.cancel_os_install(true);
            self.clear_staged_offer();
        }
        self.send_json(json!({
            "t": "revert_custom_os",
            "board": board_name(self.emulator)
        }));
    }

    /// Tell Settings whose build runs (the setting lives in RAM): the whole system the Mac built,
    /// else its apps over the image's, unless they are gone. The runtime drops those when the
    /// system under them changes.
    fn tell_custom_os(&mut self) {
        let value = self.os_label().or_else(|| {
            let kept = std::fs::read_to_string(CUSTOM_OS_DATA_PATH).ok()?;
            let value = custom_os_value(&kept, "").filter(|_| overlay_active(&(self.sys_hook)("overlay status")));
            // (while a system is tried the apps over the one before are only left out: they come back with it)
            // (nor when the slots could not be read: then nobody knows)
            let info = (self.sys_hook)("update info");
            if value.is_none() && !info.starts_with("error the slots") && violet::previous::trying(&info).is_none() {
                let _ = std::fs::remove_file(CUSTOM_OS_DATA_PATH);
            }
            value
        });
        let _ = (self.sys_hook)(&format!("set {CUSTOM_OS_KEY} {}", value.as_deref().unwrap_or("-")));
    }

    /// Query runtime `overlay status` and parse `(enrolled, base_os_digest_hex)`.
    pub(crate) fn overlay_status(&mut self) -> (bool, String) {
        let raw = (self.sys_hook)("overlay status");
        parse_overlay_status(&raw)
    }

    fn send_overlay_status(&mut self, result: &str) {
        let (enrolled, base) = self.overlay_status();
        self.send_json(json!({
            "t": "overlay_status",
            "enrolled": enrolled,
            "base": base,
            "result": result,
        }));
    }

    /// Handle Mac → Phone `overlay_enroll`: trigger unlocked Trusted UI consent and report status.
    pub(crate) fn handle_overlay_enroll(&mut self, v: &Value) {
        let pubkey = v["pubkey"].as_str().unwrap_or("").trim();
        let raw_mac = v["mac_name"].as_str().map(str::trim).filter(|s| !s.is_empty());
        let fallback = self.mac_name();
        let mac_name = raw_mac.unwrap_or(&fallback).replace(['\n', '\r'], " ");
        let resp = if pubkey.len() != 130 || !pubkey.bytes().all(|b| b.is_ascii_hexdigit()) {
            String::from("error invalid public key")
        } else {
            in_words((self.sys_hook)(&format!("overlay enroll {} {}", pubkey, mac_name)).trim())
        };
        let (enrolled, base) = self.overlay_status();
        println!("agent: overlay_enroll ({mac_name}) -> {resp} (enrolled={enrolled})");
        self.send_json(json!({
            "t": "overlay_status",
            "enrolled": enrolled,
            "base": base,
            "result": resp,
        }));
        if !enrolled && resp.starts_with("ok") {
            let now = Instant::now();
            self.overlay_enroll_poll = Some((now, now));
        } else {
            self.overlay_enroll_poll = None;
        }
    }

    /// Non-blocking poll for Trusted UI LocalMac enrollment approval.
    pub(crate) fn poll_overlay_enroll(&mut self) {
        self.poll_overlay_enroll_at(Instant::now());
    }

    pub(crate) fn poll_overlay_enroll_at(&mut self, now: Instant) {
        let Some((started, last)) = self.overlay_enroll_poll else {
            return;
        };
        if self.session.is_none() {
            self.overlay_enroll_poll = None;
            return;
        }
        if now.saturating_duration_since(started) >= OVERLAY_ENROLL_POLL_TIMEOUT {
            self.overlay_enroll_poll = None;
            self.send_overlay_status("timeout");
            return;
        }
        if now.saturating_duration_since(last) < OVERLAY_ENROLL_POLL_EVERY {
            return;
        }
        self.overlay_enroll_poll = Some((started, now));
        let (enrolled, base) = self.overlay_status();
        if enrolled {
            self.overlay_enroll_poll = None;
            println!("agent: overlay enrollment approved via Trusted UI");
            self.send_json(json!({
                "t": "overlay_status",
                "enrolled": true,
                "base": base,
                "result": "ok enrolled",
            }));
        }
    }

    fn abort_overlay_install(&mut self) {
        if let Some(ov) = self.overlay_install.take() {
            drop(ov.file);
            let _ = std::fs::remove_file(&ov.stage_path);
        }
    }

    /// Handle Mac → Phone `overlay_install`: open staging file and prepare to receive `0x30` chunks.
    pub(crate) fn begin_overlay_install(&mut self, v: &Value) {
        let offer_id = v["offer_id"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .or_else(|| self.staged_offer.as_ref().map(|o| o.offer_id.clone()))
            .unwrap_or_default();
        let name = v["name"].as_str().unwrap_or("").trim().to_string();
        let arch = v["arch"].as_str().unwrap_or("").trim().to_string();
        let base = v["base"].as_str().unwrap_or("").trim().to_string();
        let local_seq = v["local_seq"].as_u64().unwrap_or(0);
        let sha256 = v["sha256"].as_str().unwrap_or("").trim().to_string();
        let sig = v["sig"].as_str().unwrap_or("").trim().to_string();
        let size = v["size"].as_u64().unwrap_or(0) as usize;
        let title = v["title"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .or_else(|| self.staged_offer.as_ref().map(|o| o.title.clone()))
            .unwrap_or_else(|| name.clone());

        let fail = |this: &mut Self, err: String| {
            println!("agent: overlay_install {name} rejected: {err}");
            if let Some(cur) = this.staged_offer.as_mut() {
                if offer_id.is_empty() || cur.offer_id == offer_id || cur.kind == "os" {
                    cur.state = "failed".into();
                    cur.pct = 0;
                    cur.summary = err.clone();
                    cur.persist();
                    this.offer_pub = Some(cur.compact_setting());
                }
            }
            this.send_json(json!({
                "t": "offer_status",
                "offer_id": offer_id,
                "state": "failed",
                "pct": 0,
                "error": err,
                "message": err,
            }));
        };

        let valid_name = !name.is_empty()
            && name.len() < 64
            && name != "agent"
            && !name.starts_with('.')
            && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-' | b'.'));
        if !valid_name
            || arch.is_empty()
            || base.len() != 64
            || !base.bytes().all(|b| b.is_ascii_hexdigit())
            || sha256.len() != 64
            || !sha256.bytes().all(|b| b.is_ascii_hexdigit())
            || sig.is_empty()
            || !sig.bytes().all(|b| b.is_ascii_hexdigit())
            || size == 0
            || size > MAX_OVERLAY_BYTES
        {
            fail(self, "error invalid overlay_install metadata".into());
            return;
        }

        self.install = None;
        self.abort_overlay_install();
        let stage_path = self.overlay_stage_path.clone();
        let file = match std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&stage_path)
        {
            Ok(f) => f,
            Err(e) => {
                fail(self, format!("error open staging file: {e}"));
                return;
            }
        };

        self.status = format!("Installing {title}…");
        self.activity = Activity::Building;
        self.dirty = true;
        if let Some(offer) = self.staged_offer.as_mut() {
            if offer_id.is_empty() || offer.offer_id == offer_id || offer.kind == "os" {
                offer.state = "installing".into();
                offer.pct = 0;
                offer.persist();
                self.offer_pub = Some(offer.compact_setting());
            }
        }
        self.send_json(json!({
            "t": "offer_status",
            "offer_id": offer_id,
            "state": "installing",
            "pct": 0,
        }));
        println!("agent: overlay_install {name} ({arch}, {size} bytes, seq {local_seq}) -> {stage_path}");
        self.overlay_install = Some(OverlayInstall {
            offer_id,
            name,
            title,
            arch,
            base,
            local_seq,
            sha256,
            sig,
            size,
            received: 0,
            last_pct: 0,
            stage_path,
            file,
            started: Instant::now(),
            write_error: None,
        });
    }

    fn write_overlay_chunk(&mut self, offset: u64, part: &[u8]) {
        let mut progress_update: Option<(String, u8)> = None;
        if let Some(ov) = self.overlay_install.as_mut() {
            if ov.write_error.is_some() || part.is_empty() {
                return;
            }
            let end = offset.saturating_add(part.len() as u64);
            if end > ov.size as u64 {
                ov.write_error = Some(format!("overlay chunk out of bounds ({end} > {})", ov.size));
                return;
            }
            if let Err(e) = ov.file.seek(SeekFrom::Start(offset)).and_then(|_| ov.file.write_all(part)) {
                ov.write_error = Some(format!("overlay write failed: {e}"));
                return;
            }
            ov.received = ov.received.saturating_add(part.len()).min(ov.size);
            let pct = ((ov.received as u64 * 95) / ov.size.max(1) as u64).min(95) as u8;
            if pct >= ov.last_pct.saturating_add(10) || (ov.received >= ov.size && pct > ov.last_pct) {
                ov.last_pct = pct;
                let _ = ov.file.flush();
                progress_update = Some((ov.offer_id.clone(), pct));
            }
        }
        if let Some((offer_id, pct)) = progress_update {
            if let Some(offer) = self.staged_offer.as_mut() {
                if offer_id.is_empty() || offer.offer_id == offer_id || offer.kind == "os" {
                    offer.state = "installing".into();
                    offer.pct = pct;
                    offer.persist();
                    self.offer_pub = Some(offer.compact_setting());
                }
            }
            self.send_json(json!({
                "t": "offer_status",
                "offer_id": offer_id,
                "state": "installing",
                "pct": pct,
            }));
        }
    }

    /// Handle Mac → Phone `overlay_install_end`: flush staging file and run `overlay apply`.
    pub(crate) fn finish_overlay_install(&mut self) {
        let Some(mut ov) = self.overlay_install.take() else {
            return;
        };
        let flush_err = ov.file.flush().err().map(|e| format!("flush failed: {e}"));
        drop(ov.file);

        let resp = if let Some(err) = ov.write_error.or(flush_err) {
            let _ = std::fs::remove_file(&ov.stage_path);
            format!("error {err}")
        } else if ov.received < ov.size {
            let _ = std::fs::remove_file(&ov.stage_path);
            format!("error incomplete overlay transfer ({} of {} bytes)", ov.received, ov.size)
        } else {
            let cmd = format!(
                "overlay apply {} {} {} {} {} {}",
                ov.name, ov.arch, ov.base, ov.local_seq, ov.sha256, ov.sig
            );
            in_words((self.sys_hook)(&cmd).trim())
        };

        let ms = ov.started.elapsed().as_millis() as u64;
        println!("agent: overlay_install {} -> {resp} in {ms} ms", ov.name);
        self.activity = Activity::Listening;
        self.dirty = true;

        if resp.starts_with("ok") {
            violet::faceplate::feel::haptic("success");
            let (mac_name, title, summary, raw_kind, target_name, base_version, local_seq) =
                if let Some(cur) = self.staged_offer.as_ref() {
                    (
                        cur.mac_name.clone(),
                        cur.title.clone(),
                        cur.summary.clone(),
                        cur.raw_kind.clone(),
                        if cur.target_name.is_empty() { ov.name.clone() } else { cur.target_name.clone() },
                        cur.base_version,
                        cur.local_seq.or(Some(ov.local_seq)),
                    )
                } else {
                    (
                        self.mac_name(),
                        ov.title.clone(),
                        String::new(),
                        String::from("os_overlay"),
                        ov.name.clone(),
                        None,
                        Some(ov.local_seq),
                    )
                };
            persist_custom_os(&mac_name, &title, &summary, &raw_kind, &target_name, base_version, local_seq);
            self.tell_custom_os();
            self.clear_staged_offer();
            self.status = format!("{} is installed", ov.title);
            self.send_json(json!({
                "t": "offer_status",
                "offer_id": ov.offer_id,
                "state": "installed",
                "pct": 100,
            }));
        } else {
            let _ = std::fs::remove_file(&ov.stage_path);
            violet::faceplate::feel::haptic("error");
            let err = resp.strip_prefix("error ").unwrap_or(&resp).trim().to_string();
            if let Some(cur) = self.staged_offer.as_mut() {
                if ov.offer_id.is_empty() || cur.offer_id == ov.offer_id || cur.kind == "os" {
                    cur.state = "failed".into();
                    cur.pct = 0;
                    if !err.is_empty() {
                        cur.summary = err.clone();
                    }
                    cur.persist();
                    self.offer_pub = Some(cur.compact_setting());
                }
            }
            self.status = format!("Could not install {}", ov.title);
            self.send_json(json!({
                "t": "offer_status",
                "offer_id": ov.offer_id,
                "state": "failed",
                "pct": 0,
                "error": resp,
                "message": err,
            }));
        }
        self.poll_twin(true);
    }

    pub(crate) fn poll_twin(&mut self, force: bool) {
        if self.session.is_none() {
            return;
        }
        if let Some(ev) = self.twin.poll_change(&twin::SysTwinBackend, force, Instant::now()) {
            self.send_json(ev);
        }
    }

    /// Read the Mac's code with the camera instead of showing ours.
    fn start_scan(&mut self) {
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        scan::spawn(stop.clone(), tx);
        let app = self.tx.clone();
        std::thread::spawn(move || {
            for s in rx {
                if app.send(Msg::Scan(s)).is_err() {
                    return;
                }
            }
        });
        self.scanning = Some(stop);
        self.camera_failed = false;
        self.preview = None;
        self.status = "Point the camera at the code on your Mac".into();
    }

    fn stop_scan(&mut self) {
        if let Some(s) = self.scanning.take() {
            s.store(true, Ordering::Relaxed);
        }
        self.preview = None;
    }

    fn on_scan(&mut self, s: scan::Scan) {
        if self.scanning.is_none() {
            return;
        }
        match s {
            scan::Scan::Preview(w, h, g) => self.preview = Some((w, h, g)),
            scan::Scan::Failed(why) => {
                // the plate says "No camera here"; the sentence says what to do instead
                println!("agent: camera: {why}");
                self.camera_failed = true;
                self.status = why;
            }
            scan::Scan::Code(text) => {
                self.stop_scan();
                if let Some(inv) = secure::parse_invitation(&text) {
                    println!("agent: read {}'s code; pairing through {}", inv.name, inv.relay);
                    self.invitation = Some(inv);
                    self.connect();
                }
            }
        }
        self.dirty = true;
    }

    fn pair_local(&mut self) {
        self.local_pending = true;
        self.status = "Looking for Violet Agent on this Mac…".into();
        self.dirty = true;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let result = (|| {
                let stream = TcpStream::connect(("agent-pair.violet", 80))
                    .map_err(|_| "Open Violet Agent on this Mac and try again".to_string())?;
                let _ = stream.set_read_timeout(Some(Duration::from_secs(4)));
                let mut line = String::new();
                BufReader::new(stream).take(1024).read_line(&mut line)
                    .map_err(|_| "The Mac did not answer. Try again".to_string())?;
                secure::parse_invitation(&line)
                    .filter(|i| i.from_mac && i.relay == LOCAL_RELAY)
                    .ok_or_else(|| "The Mac is busy or already paired".to_string())
            })();
            let _ = tx.send(Msg::Local(result));
        });
    }

    fn tap(&mut self, x: i32, y: i32, f:&violet::faceplate::Typography) {
        if self.sheet.is_some() { self.sheet_tap(f, x, y); return; }
        if self.paired() { self.compose_tap(x,y,f); return; }
        let (lx, ly) = (x as f32 / violet::faceplate::SCALE, y as f32 / violet::faceplate::SCALE);
        match faceplate::pair_hit(self, f, lx, ly) {
            Some(faceplate::Press::Close) => violet::home(),
            Some(faceplate::Press::Local) if !self.local_pending => self.pair_local(),
            Some(faceplate::Press::Foot) if !self.local_pending => {
                if self.scanning.is_some() || self.invitation.is_some() {
                    // Back to showing our own code.
                    self.stop_scan();
                    self.invitation = None;
                    self.connect();
                } else {
                    self.start_scan();
                }
            }
            _ => {}
        }
        self.dirty = true;
    }
    fn toggle_voice(&mut self) {
        if self.speaking || self.activity == Activity::Speaking {
            self.stop_speaking(true);
        } else if !self.muted {
            self.end_voice_session(true);
        } else {
            self.muted = false;
            self.home_session = true;
            self.speech_origin_mac = false;
            if self.session.is_some() {
                self.pending_mic_wake = false;
                self.pending_mic_since = None;
                self.send_json(json!({"t": "mic", "listening": true}));
            } else {
                self.pending_mic_wake = true;
                self.pending_mic_since = Some(Instant::now());
                if !self.relay_up {
                    self.relay_send(Vec::new());
                }
            }
            self.update_mic();
            // speaking here begins (agent.js `talkHere`: a commit as it comes up)
            violet::faceplate::feel::haptic("commit");
            self.sync_wakelock();
        }
        self.dirty = true;
    }
}

/// On the Mac only: the agent's phase for a picture (`VIOLET_AGENT_PHASE`), set again when the
/// screen comes to the front. `thinking` is the agent
/// thinking about a written request (no voice session: the orange key still speaks); with
/// `VIOLET_AGENT_DICTATING=1` the text box is dictating, as if the Mac had said it is ready.
#[cfg(target_os = "macos")]
fn host_phase(a: &mut Agent) {
    match std::env::var("VIOLET_AGENT_PHASE").as_deref() {
        Ok("listening") => { a.home_session = true; a.muted = false; }
        Ok("thinking") => { a.activity = Activity::Thinking; }
        Ok("speaking") => { a.home_session = true; a.muted = false; a.speaking = true; a.activity = Activity::Speaking; }
        _ => {}
    }
    if std::env::var("VIOLET_AGENT_DICTATING").as_deref() == Ok("1") && a.composer.dictation.is_none() {
        a.composer.dictation = Some(faceplate::Dictation { token: 0, ready: true, finishing: false, heard: String::new(), began: Instant::now() });
    }
    // a notice, as one comes (`VIOLET_AGENT_NOTICE=heading|message`), to watch it come and go
    if let Ok(n) = std::env::var("VIOLET_AGENT_NOTICE") {
        if a.notice.is_none() {
            let (heading, message) = n.split_once('|').unwrap_or((n.as_str(), ""));
            a.notice = Some(faceplate::Notice::new(heading, message, 2400));
        }
    }
    // the pairing screen in a state the Mac cannot reach by itself: the camera's view (with no
    // picture in it), and pairing with a Mac by the name given (`VIOLET_AGENT_PAIR=scan`,
    // `pairing:Studio Mac`); "No camera here" is reached by touching the key at the foot
    if !a.paired() {
        match std::env::var("VIOLET_AGENT_PAIR").as_deref() {
            Ok("scan") if a.scanning.is_none() => a.scanning = Some(Arc::new(AtomicBool::new(true))),
            Ok(p) if p.starts_with("pairing:") && a.invitation.is_none() => {
                let name = p["pairing:".len()..].to_string();
                a.invitation = Some(secure::Invitation { relay: a.relay.clone(), key: [0; 32], secret: [0; 32], name, from_mac: true });
            }
            _ => {}
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn host_phase(_: &mut Agent) {}

#[cfg(target_os = "macos")]
fn host_relay_up() -> bool {
    std::env::var("VIOLET_AGENT_RELAY").as_deref() == Ok("up")
}

#[cfg(not(target_os = "macos"))]
fn host_relay_up() -> bool {
    false
}

/// Settings' choice for Violet Shield's link to the Mac (runtime "shield-link").
fn shield_link_on() -> bool {
    violet::sys("shield-link").trim() == "on"
}

/// Settings › Agent › Speak replies to Mac messages (runtime "fp.agentSpeakMac").
/// Defaults to off for new and existing installs when unset or any value other than "on".
fn speak_mac_replies_on() -> bool {
    violet::sys("get fp.agentSpeakMac").trim() == "on"
}

/// The catalog survives reboot and includes packages and a final free-space row.
fn installed_python_app(catalog: &str, mut is_python: impl FnMut(&str) -> bool) -> bool {
    catalog.lines().any(|line| {
        let mut fields = line.split('\t');
        match (fields.next(), fields.next(), fields.next(), fields.next()) {
            (Some(name), Some(_bytes), Some(_title), None) if secure_name(name) => is_python(name),
            _ => false,
        }
    })
}

fn secure_name(n: &str) -> bool {
    (1..=23).contains(&n.len()) && n.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_-".contains(&b)) && n != "agent"
}

fn draw_qr(c: &mut Canvas, text: &str, r: Rect) {
    let Ok(q) = qrcodegen::QrCode::encode_text(text, qrcodegen::QrCodeEcc::Medium) else { return };
    let n = q.size() + 8; // a four-module quiet zone
    let m = (r.width().min(r.height()) / n).max(1);
    let (x0, y0) = (r.x0 + (r.width() - m * n) / 2, r.y0 + (r.height() - m * n) / 2);
    c.round_rect(Rect::new(x0 - 12, y0 - 12, x0 + m * n + 12, y0 + m * n + 12), 24.0, rgb(255, 255, 255));
    for y in 0..q.size() {
        for x in 0..q.size() {
            if q.get_module(x, y) {
                let (px, py) = (x0 + (x + 4) * m, y0 + (y + 4) * m);
                c.fill(Rect::new(px, py, px + m, py + m), rgb(0, 0, 0));
            }
        }
    }
}

fn wrap(face: &violet::Face, s: &str, width: i32) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = String::new();
    for word in s.split_whitespace() {
        let next = if line.is_empty() { word.to_string() } else { format!("{line} {word}") };
        if face.width(&next) > width && !line.is_empty() {
            lines.push(std::mem::replace(&mut line, word.to_string()));
        } else {
            line = next;
        }
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

fn draw(c: &mut Canvas, fonts: &Fonts, a: &Agent) {
    c.fill(c.bounds(), BACKGROUND);
    violet::header(c, fonts, &a.saved.name);
    let small = fonts.regular(26.0);
    let body = fonts.regular(30.0);
    small.draw(c, &small.fit(&a.status, W as i32 - 80), 40, 250, MUTED);
    if !a.paired() {
        let host = a.using.split("://").nth(1).unwrap_or(&a.using).trim_end_matches('/');
        let relay_line = format!("{} · {host}", if a.relay_up { "Relay connected" } else { "Connecting to the relay" });
        if a.scanning.is_some() {
            draw_preview(c, a.preview.as_ref(), PREVIEW);
            violet::button(c, &fonts.medium(30.0), SCAN_BOX, "Show my code instead", PANEL, INK);
        } else if let Some(inv) = &a.invitation {
            body.centered(c, &format!("Pairing with {}…", inv.name), 0, W as i32, 640, INK);
            small.centered(c, &small.fit(&relay_line, W as i32 - 80), 0, W as i32, 700, MUTED);
            violet::button(c, &fonts.medium(30.0), SCAN_BOX, "Show my code instead", PANEL, INK);
        } else {
            draw_qr(c, &a.pairing_url(), Rect::new(80, 300, 640, 860));
            body.centered(c, "Open Violet Agent on your Mac", 0, W as i32, 940, INK);
            body.centered(c, "and show it this code,", 0, W as i32, 985, INK);
            body.centered(c, "or scan the code your Mac shows.", 0, W as i32, 1030, INK);
            small.centered(c, &small.fit(&relay_line, W as i32 - 80), 0, W as i32, 1110, MUTED);
            violet::button(c, &fonts.bold(32.0), SCAN_BOX, "Scan the Mac's code", ACCENT, BACKGROUND);
            if a.emulator {
                let label = if a.local_pending { "Looking for this Mac…" } else { "Connect to this Mac" };
                violet::button(c, &fonts.bold(32.0), LOCAL_BOX, label, PANEL, INK);
            }
        }
        return;
    }
    draw_talk(c, fonts, a);
    draw_lines(c, fonts, a);
    if let Some((_, title)) = &a.built {
        violet::button(c, &fonts.bold(36.0), OPEN_BOX, &format!("Open {title}"), ACCENT, BACKGROUND);
    }
    violet::button(c, &fonts.medium(26.0), UNPAIR_BOX, "Unpair", PANEL, MUTED);
}

/// A grey camera frame, turned upright (the sensor lies on its side), scaled to fill `r`.
fn draw_preview(c: &mut Canvas, frame: Option<&(usize, usize, Vec<u8>)>, r: Rect) {
    let Some((w, h, g)) = frame else {
        c.fill(r, rgb(0, 0, 0));
        return;
    };
    // Upright, the picture is h wide and w tall.
    let scale = (r.width() as f32 / *h as f32).min(r.height() as f32 / *w as f32);
    let (uw, uh) = ((*h as f32 * scale) as i32, (*w as f32 * scale) as i32);
    let (ox, oy) = (r.x0 + (r.width() - uw) / 2, r.y0 + (r.height() - uh) / 2);
    c.fill(r, rgb(0, 0, 0));
    let width = c.w;
    for y in 0..uh {
        let sx = ((y as f32 / scale) as usize).min(w - 1);
        let row = (oy + y) as usize * width;
        for x in 0..uw {
            let sy = h - 1 - ((x as f32 / scale) as usize).min(h - 1);
            let v = g[sy * w + sx] as u32;
            c.px[row + (ox + x) as usize] = 0xff00_0000 | v << 16 | v << 8 | v;
        }
    }
}

fn draw_talk(c: &mut Canvas, fonts: &Fonts, a: &Agent) {
    c.fill(TALK, BACKGROUND);
    let online = a.session.is_some();
    let (color, label) = match (online, a.muted, a.activity) {
        (false, _, _) => (PANEL, "Offline"),
        (true, _, Activity::Speaking) => (ACCENT, "Speaking · tap to stop"),
        (true, _, Activity::Thinking) => (rgb(0x9d, 0x8c, 0xf0), "Thinking…"),
        (true, _, Activity::Building) => (rgb(0xf2, 0x9e, 0x38), "Building…"),
        (true, true, _) => (PANEL, "Muted · tap to listen"),
        (true, false, Activity::Listening) => (rgb(0x6e, 0xc8, 0xa8), "Listening"),
    };
    let pulse = if online && !a.muted { a.level * 60.0 } else { 0.0 };
    c.circle(ORB.0, ORB.1, 170.0 + pulse, mix(BACKGROUND, color, 0.25));
    c.circle(ORB.0, ORB.1, 140.0 + pulse * 0.5, color);
    fonts.medium(30.0).centered(c, label, 0, W as i32, 860, INK);
}

fn draw_lines(c: &mut Canvas, fonts: &Fonts, a: &Agent) {
    c.fill(LINES, BACKGROUND);
    let face = fonts.regular(30.0);
    let mut rows: Vec<(bool, String)> = Vec::new();
    let all = a.lines.iter().cloned().chain(a.partial.clone().map(|p| (false, p)));
    for (user, text) in all {
        for l in wrap(&face, &text, W as i32 - 100) {
            rows.push((user, l));
        }
    }
    let show = rows.len().saturating_sub(10);
    for (k, (user, l)) in rows[show..].iter().enumerate() {
        let y = LINES.y0 + 34 + k as i32 * 40;
        let x = if *user { 60 } else { 40 };
        face.draw(c, l, x, y, if *user { MUTED } else { INK });
    }
}

fn main() {
    let mut screen = Screen::open().expect("no screen");
    let ui = violet::events().expect("no events");
    let fonts = Fonts::load();
    let typography = violet::faceplate::Typography::load();
    let (tx, rx) = mpsc::channel::<Msg>();
    {
        let tx = tx.clone();
        std::thread::spawn(move || {
            for e in ui {
                if tx.send(Msg::Ui(e)).is_err() {
                    return;
                }
            }
        });
    }
    let listening = Arc::new(AtomicBool::new(false));
    // Bounded mic queue (6 x 40 ms = 240 ms max) drained directly in the main loop
    // so stale mic chunks never accumulate into a multi-second backlog.
    let (mic_tx, mic_rx) = mpsc::sync_channel(6);
    voice::microphone(listening.clone(), mic_tx);
    let (speech_tx, speech_rx) = mpsc::channel();
    let (played_tx, played_rx) = mpsc::channel();
    let playing = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let play_log = Arc::new(voice::PlayLog::default());
    let mut route = voice::Route::parse(&violet::sys("status")).unwrap_or(voice::Route::Speaker(15));
    let mut route_read = Instant::now();
    voice::speaker(speech_rx, played_tx, playing.clone(), play_log.clone());
    {
        let tx = tx.clone();
        std::thread::spawn(move || {
            for p in played_rx {
                if tx.send(Msg::Played(p)).is_err() {
                    return;
                }
            }
        });
    }
    // The shared setting "relay" names another relay: a URL, or HOST:PORT for plain HTTP
    // on a local network (`build/moto-package "open-run=@sys set relay 192.168.1.20:8787"`).
    let setting = violet::sys("get relay");
    let relay_set = !matches!(setting.as_str(), "" | "error" | "default");
    let relay = match setting.as_str() {
        "" | "error" | "default" => RELAY.to_string(),
        s if s.contains("://") => s.to_string(),
        s => format!("http://{s}"),
    };
    // The direct path's STUN servers: `@sys set stun HOST:PORT`, or `off`.
    let stun: Vec<String> = match violet::sys("get stun").trim() {
        "" | "error" | "default" => match STUN_BUILT {
            Some(s) => vec![s.to_string()],
            None => STUN.iter().map(|s| s.to_string()).collect(),
        },
        "off" => Vec::new(),
        s => vec![s.to_string()],
    };
    let saved = Saved::load();
    let me = Identity::from_seed(saved.seed);
    println!("agent: key {} relay {relay}", &secure::hex(&me.public())[..16]);
    let status = violet::sys("status");
    let status = violet::fields(&status);
    let mut a = Agent {
        composer: faceplate::Composer::new(),
        chat: chat::Chat::new(),
        models: models::ModelPicker::new(),
        typed_status_supported: false,
        typed_retry_at: None,
        sheet: None,
        emulator: status.get("emulator").is_some_and(|v| v == "1"),
        local_pending: false,
        shield_requested: false,
        shield_polled: None,
        shield_on: false,
        shield_checked: None,
        speak_mac_replies: speak_mac_replies_on(),
        speech_origin_mac: false,
        me,
        saved,
        using: relay.clone(),
        relay,
        relay_set,
        invitation: None,
        scanning: None,
        camera_failed: false,
        notice: None,
        preview: None,
        direct: None,
        direct_gen: 0,
        direct_key: [0; 32],
        direct_up: None,
        direct_next: None,
        direct_fails: 0,
        stun,
        generation: 0,
        link: None,
        room: [0; 16],
        secret: None,
        offer: None,
        session: None,
        relay_up: false,
        status: String::new(),
        activity: Activity::Listening,
        level: 0.0,
        out_level: 0.0,
        lines: Vec::new(),
        builds: Default::default(),
        staged_offer: None,
        offer_pub: None,
        next_offer: None,
        os_install: None,
        os_said: None,
        os_records: vec![],
        os_now: None,
        os_looked: None,
        os_files: os_install::Files::phone(),
        started: Instant::now(),
        partial: None,
        install: None,
        overlay_install: None,
        twin: twin::TwinEngine::new(),
        overlay_enroll_poll: None,
        overlay_stage_path: OVERLAY_STAGE_PATH.into(),
        sys_hook: Box::new(|cmd| violet::sys(cmd)),
        python_requested: None,
        locomo: locomo::Locomo::default(),
        llm: llm::Broker::default(),
        glass: glass::Broker::default(),
        built: None,
        listening,
        // Start muted when booted behind Home so Home shows calm TAP TO TALK until tapped.
        muted: true,
        home_session: false,
        pending_mic_wake: false,
        pending_mic_since: None,
        wakelock_held: false,
        wakelock_at: None,
        wakelock_hook: Box::new(|on| violet::sys(if on { "wakelock 1" } else { "wakelock 0" }).starts_with("ok")),
        pending_send: None,
        // Started behind Home at boot when paired, so not necessarily in front.
        focused: status.get("focused").map_or(true, |v| v == "1"),
        speech: speech_tx,
        speaking: false,
        tx,
        shots: Default::default(),
        phone_epoch: Default::default(),
        dirty: true,
        mic_bytes: 0,
        gate: voice::Gate::default(),
        offered: Instant::now(),
        silence: 0,
        since: Instant::now(),
    };
    if let Some(pairing) = a.saved.screenshot_pairing() {
        let (chat, lines) = chat::Chat::load(chat::PATH, &pairing);
        a.chat = chat;
        a.lines = lines;
        a.composer.message = a.chat.error.clone();
    }
    // one edge on a phone whose band Display prints over the app: Display's (display-agent-8)
    a.composer.edge_by_display = status.get("band").is_some_and(|v| v == "over");
    // Hydrate any persisted "From your Mac" staged offer and custom OS status for Home / Settings.
    if let Some(offer) = StagedOffer::load_persisted() {
        offer.persist_tmp();
        a.offer_pub = Some(offer.compact_setting());
        a.staged_offer = Some(offer);
    } else {
        let _ = std::fs::remove_file(OFFER_TMP_PATH);
        a.offer_pub = Some("-".into());
    }
    a.os_start();
    a.tell_custom_os();
    if a.paired() {
        a.builds = builds::Builds::resume(&violet::sys(&format!("get {}", violet::faceplate::building::KEY)));
    }
    a.receive_handoff();
    let mut touch_start=None;
    a.connect();
    {
        let (submit, cancel) = (a.tx.clone(), a.tx.clone());
        llm::serve(move |r| submit.send(Msg::Llm(r)).is_ok(), move |id| { let _ = cancel.send(Msg::LlmCancel(id)); });
    }
    {
        let (submit, cancel) = (a.tx.clone(), a.tx.clone());
        glass::serve(
            move |r| submit.send(Msg::Glass(r)).is_ok(),
            move |id| { let _ = cancel.send(Msg::GlassCancel(id)); },
        );
    }
    // For the pictures of the agent's screens on the Mac: a conversation to show
    // (`VIOLET_AGENT_TALK`, lines split by `|`, yours starting with `>`), a listening agent
    // (`VIOLET_AGENT_PHASE=listening|thinking|speaking`) and a camera that is not there.
    #[cfg(target_os = "macos")]
    {
        if let Ok(talk) = std::env::var("VIOLET_AGENT_TALK") {
            a.lines = talk.split('|').map(|l| match l.strip_prefix('>') { Some(you) => (true, you.to_string()), None => (false, l.to_string()) }).collect();
        }
    }
    host_phase(&mut a);
    let mut c = screen.canvas();
    let mut last_draw = Instant::now() - Duration::from_secs(1);
    let mut last_home_ipc = Instant::now() - Duration::from_secs(1);
    let mut last_voice_pub = Instant::now() - Duration::from_secs(1);
    let mut last_voice_active = false;
    let mut mic_glow_level: f32 = 0.0;
    let mut last_cmd = String::new();
    let mut voice_command_token = String::from("-");
    let mut last_voice_command_token = String::new();
    let mut last_voice_muted = true;
    let mut last_voice_connecting = false;
    let mut last_ui_pub = String::new();
    let mut last_isle = String::new();
    let mut last_home_build: Option<String> = None;
    let mut last_offer_pub: Option<String> = None;
    let mut last_line_pub = String::new();
    // How long the loop may wait for news: 20 ms, or less when a frame is due sooner on the
    // panel's grid (violet::frame::due); and a finger's news, drawn on the next frame of the
    // grid, not after the gate for other news (display-agent-6)
    let mut wait = Duration::from_millis(20);
    let mut touched = false;
    loop {
        let mut first = match rx.recv_timeout(wait) {
            Ok(m) => Some(m),
            Err(mpsc::RecvTimeoutError::Timeout) => None,
            Err(_) => return,
        };
        let mut handled = 0usize;
        while let Some(msg) = first.take().or_else(|| if handled < 64 { rx.try_recv().ok() } else { None }) {
            handled += 1;
            match msg {
                Msg::Ui(e) if e.focus_gained() => {
                    violet::faceplate::refresh();
                    // Home's compact voice surface and this full Agent screen share one
                    // session. Focusing the Agent (or waking the display) changes the view,
                    // not the user's voice intent.
                    agent_focus_gained(&mut a);
                    a.ask_sheet();
                    host_phase(&mut a);
                    a.receive_handoff();
                    a.update_mic();
                    a.sync_wakelock();
                    a.dirty = true;
                }
                Msg::Ui(e) if e.kind == violet::device::LIFECYCLE && e.value == violet::device::FOCUS_LOST => {
                    touch_start=None;
                    agent_focus_lost(&mut a);
                }
                Msg::Ui(e) if a.emoji_touch(&e) => { touched = true; touch_start = None; }
                Msg::Ui(e) if e.kind == violet::device::TOUCH_DOWN => { touched = true; touch_start=Some((e.x,e.y)); a.touch_down(e.x, e.y, e.t_us, &typography); }
                Msg::Ui(e) if e.kind == violet::device::TOUCH_MOVE => {
                    touched = true;
                    if touch_start.is_some_and(|(x,y): (i32,i32)|(x-e.x).abs().max((y-e.y).abs())>violet::faceplate::px(violet::faceplate::tokens::gesture::SLOP)){touch_start=None}
                    a.touch_move(e.x, e.y, e.t_us);
                }
                Msg::Ui(e) if e.kind == violet::device::TOUCH_UP => {
                    touched = true;
                    // a touch the conversation took for a scroll presses nothing
                    let taken = a.touch_up(e.t_us);
                    if touch_start.take().is_some_and(|(x,y)|(x-e.x).abs().max((y-e.y).abs())<=violet::faceplate::px(violet::faceplate::tokens::gesture::SLOP)) && !taken {a.tap(e.x,e.y,&typography)}
                }
                Msg::Ui(e) if e.kind == violet::device::LIFECYCLE && e.value == violet::device::APPS_CHANGED => a.ensure_python(),
                Msg::Ui(e) if a.paired() && a.composer.typing && violet::keyboard::from_event(&e).is_some() => a.typed_key(violet::keyboard::from_event(&e).unwrap()),
                Msg::Ui(_) => {}
                Msg::Net(gen, e) if gen == a.generation => a.on_net(e),
                Msg::Net(..) => {}
                Msg::Direct(gen, e) if gen == a.direct_gen => a.on_direct(e),
                // An old path's leftovers still go through the relay.
                Msg::Direct(_, direct::Event::Down(_, unsent)) => {
                    for m in unsent {
                        a.relay_send(m);
                    }
                }
                Msg::Direct(..) => {}
                Msg::Scan(s) => a.on_scan(s),
                Msg::Phone(epoch, id, mut result) if a.phone_epoch.load(Ordering::Relaxed) == epoch => {
                    control::release_display(&mut result);
                    a.send_json(json!({"t": "phone_result", "id": id, "result": result}));
                }
                Msg::Phone(..) => {}
                Msg::Llm(r) => a.llm_request(r),
                Msg::LlmCancel(id) => {
                    if a.llm.cancel(id) {
                        a.send_json(json!({"t": "llm_cancel", "id": id}));
                    }
                }
                Msg::Glass(r) => {
                    if let Some(msg) = a.glass.start(r, a.session.is_some()) {
                        a.send_json_sure(msg);
                    }
                }
                Msg::GlassCancel(id) => {
                    a.glass.cancel(&id);
                }
                Msg::Local(result) => {
                    a.local_pending = false;
                    if !a.paired() {
                        match result {
                            Ok(invitation) => { a.invitation = Some(invitation); a.connect(); }
                            // a Mac that does not answer or is busy: a notice; the screen shows the code again
                            Err(why) => { a.notice = Some(faceplate::Notice::new(why.clone(), "", 4000)); a.status = why; a.dirty = true; }
                        }
                    }
                }
                Msg::Mic(_) => {}
                Msg::Played(voice::Played::Report(r)) => {
                    if let Ok(msg) = serde_json::from_str::<Value>(&r) {
                        a.send_json(json!({"t": "audio_report", "msg": msg}));
                    }
                }
                Msg::Played(voice::Played::Audible(on)) => {
                    a.speaking = on;
                    if on {
                        a.activity = Activity::Speaking;
                    } else if a.activity == Activity::Speaking {
                        a.activity = Activity::Listening;
                    }
                    a.sync_wakelock();
                    a.dirty = true;
                }
            }
        }
        while let Ok(mic_msg) = mic_rx.try_recv() {
            match mic_msg {
                voice::Mic::Samples(pcm, peak, at) => {
                    if let Some(d)=&a.composer.dictation {
                        if d.ready && a.focused && a.session.is_some(){
                            a.level=(peak as f32/4800.).clamp(0.,1.);a.dirty=true;
                            let mut packet=d.token.to_le_bytes().to_vec();packet.extend_from_slice(&pcm);a.send(0x25,&packet);
                        }
                        continue
                    }
                    if a.session.is_some() && a.listening.load(Ordering::Relaxed) {
                        match a.gate.feed(pcm, peak, play_log.level_at(at), route, at) {
                            voice::Gated::Audio(chunks) => {
                                mic_glow_level = (peak as f32 / 4800.0).clamp(0.0, 1.0);
                                if a.silence > 0 {
                                    let n = std::mem::take(&mut a.silence);
                                    a.send(0x23, &n.to_le_bytes());
                                }
                                for c in chunks {
                                    let enc = voice::mulaw(&c);
                                    a.mic_bytes += enc.len() as u64;
                                    a.send(0x22, &enc);
                                }
                            }
                            voice::Gated::Silence(0) => {
                                mic_glow_level *= 0.45;
                            }
                            // Silence goes as one count every 200 ms.
                            voice::Gated::Silence(n) => {
                                mic_glow_level *= 0.45;
                                a.silence += n;
                                if a.silence >= 3200 {
                                    let n = std::mem::take(&mut a.silence);
                                    a.send(0x23, &n.to_le_bytes());
                                }
                            }
                        }
                    } else if a.listening.load(Ordering::Relaxed) {
                        mic_glow_level = (peak as f32 / 5500.0).clamp(0.0, 1.0);
                    } else {
                        mic_glow_level = 0.0;
                    }
                    let level = (peak as f32 / 8000.0).min(1.0);
                    if (level - a.level).abs() > 0.05 {
                        a.level = level;
                        a.dirty = true;
                    }
                }
                voice::Mic::PermissionDenied(why) => {
                    a.on_mic_permission_denied(why);
                }
                voice::Mic::Failed(why) => {
                    println!("agent: {why}");
                    a.status = why;
                    a.dirty = true;
                }
            }
        }
        if a.composer.dictation.as_ref().is_some_and(|d|d.began.elapsed()>Duration::from_secs(95)){a.cancel_dictation();a.composer.message="Dictation timed out".into();a.dirty=true;}
        a.poll_chat_models(Instant::now());
        a.flush_pending_send();
        a.check_pending_mic_timeout(Instant::now());
        a.tick_keys(Instant::now());
        a.sync_wakelock();
        a.poll_shield();
        a.poll_overlay_enroll();
        a.poll_os(Instant::now());
        a.poll_twin(false);
        if a.session.is_none() {
            if a.llm.busy() {
                a.llm.fail_all("offline", "The phone lost its connection to the Mac.");
            }
            if a.glass.in_flight() > 0 {
                a.glass.fail_all_offline();
            }
        }
        // Home & top-band Pixel V10 voice IPC via /dev/violet/sys shared settings (agent.cmd / agent.ui / agent.line).
        // Poll every 100 ms so top-ear & bottom-mic controls stay snappy without starving single-core audio.
        // The volume step and headphones, for the microphone gate's echo check.
        if a.session.is_some() && route_read.elapsed() >= Duration::from_millis(if a.speaking { 200 } else { 500 }) {
            route_read = Instant::now();
            route = voice::Route::parse(&violet::sys("status")).unwrap_or(route);
        }
        if last_home_ipc.elapsed() >= Duration::from_millis(100) {
            last_home_ipc = Instant::now();
            a.receive_send();
            let cmd_raw = violet::sys("get agent.cmd");
            let cmd_s = cmd_raw.trim();
            if !cmd_s.is_empty() && cmd_s != last_cmd && !cmd_s.starts_with("error") {
                last_cmd = cmd_s.to_string();
                if let Some((token, verb)) = cmd_s.split_once(':') {
                    if matches!(verb, "talk" | "mute" | "barge" | "end") {
                        voice_command_token = token.to_string();
                    }
                    if a.handle_agent_cmd(verb) {
                        while mic_rx.try_recv().is_ok() {}
                    }
                }
            }
            let phase = if !a.paired() {
                "unpaired"
            } else if !a.home_session && a.muted && !a.speaking {
                "idle"
            } else if a.session.is_none() {
                "connecting"
            } else if a.speaking || a.activity == Activity::Speaking {
                "speaking"
            } else if a.muted {
                "muted"
            } else {
                "listening"
            };
            let out_peak = playing.load(Ordering::Relaxed).min(32767) as f32;
            let out_norm = (out_peak / 7500.0).clamp(0.0, 1.0);
            let active_lvl = if phase == "speaking" {
                out_norm
            } else if phase == "listening" {
                mic_glow_level.clamp(0.0, 1.0)
            } else {
                0.0
            };
            let lvl = (((active_lvl * 100.0).clamp(0.0, 100.0)) as u32 / 10) * 10;
            let ui_pub = format!("{}|{}|{}", if a.paired() { 1 } else { 0 }, phase, lvl);
            // the island in the band (round 22): its version, its tone and whether the agent
            // thinks; Display draws it from these (runtime/open/trusted_ui.rs `island_word`)
            let isle = island_word(a.activity == Activity::Thinking, a.paired());
            if isle != last_isle {
                last_isle = isle.clone();
                let _ = violet::sys(&format!("set agent.isle {isle}"));
            }
            // (9 Dec) the build on Home (faceplate::building), the one place that tells it
            let build = a.builds.home(Instant::now());
            if last_home_build.as_ref() != Some(&build) {
                a.dirty = true; // its card in the chat says the same
            }
            builds::publish(&mut last_home_build, violet::faceplate::building::KEY, &build, violet::sys);
            if ui_pub != last_ui_pub {
                last_ui_pub = ui_pub.clone();
                let _ = violet::sys(&format!("set agent.ui {ui_pub}"));
            }
            let raw_line = a.partial.as_deref()
                .or_else(|| a.lines.last().map(|l| l.1.as_str()))
                .unwrap_or(a.status.as_str());
            let clean_line: String = raw_line
                .replace(['\n', '\r'], " ")
                .trim()
                .replace(' ', "~")
                .chars()
                .take(58)
                .collect();
            if clean_line != last_line_pub {
                last_line_pub = clean_line.clone();
                let _ = violet::sys(&format!("set agent.line {clean_line}"));
            }
        }
        // Publish personal "From your Mac" staged offer state (`agent.offer`) immediately whenever
        // it changes (no 100 ms Home-IPC lag between `finish_install` / `offer_dismiss` and Home).
        if a.offer_pub.is_some() && a.offer_pub != last_offer_pub {
            last_offer_pub = a.offer_pub.clone();
            if let Some(value) = &a.offer_pub {
                let _ = violet::sys(&format!("set {OFFER_KEY} {value}"));
            }
        }
        // Push live audio levels to Display's edge and band (every 33 ms while a voice is live, as
        // os/agent.js feeds its edge: at 80 ms the light running out along the edge went in
        // stair-steps of 26 px, display-agent-18; Display's 40 ms attack follows each).
        if !a.emulator || a.paired() {
            let voice_active = a.header_voice_active();
            let interval = if voice_active { VOICE_LEVEL_EVERY } else { Duration::from_millis(500) };
            let connecting = voice_active && a.session.is_none();
            if voice_active != last_voice_active || a.muted != last_voice_muted
                || connecting != last_voice_connecting || voice_command_token != last_voice_command_token
                || (voice_active && last_voice_pub.elapsed() >= interval) {
                last_voice_active = voice_active;
                last_voice_muted = a.muted;
                last_voice_connecting = connecting;
                last_voice_command_token = voice_command_token.clone();
                last_voice_pub = Instant::now();
                let out_peak = playing.load(Ordering::Relaxed).min(32767) as f32;
                let out_u8 = if voice_active { ((out_peak / 7500.0).clamp(0.0, 1.0) * 255.0) as u8 } else { 0 };
                let in_u8 = if voice_active && !a.muted { (mic_glow_level.clamp(0.0, 1.0) * 255.0) as u8 } else { 0 };
                let _ = violet::sys(&format!("voice {} {} {} {} {} {}", voice_active as u8, a.muted as u8, out_u8, in_u8, voice_command_token, connecting as u8));
            }
        }
        if a.session.is_none() {
            a.locomo.set_available(false);
        }
        for request in a.locomo.requests() {
            a.send_json(request);
        }
        if a.session.is_some() && a.direct.is_none() && a.direct_next.is_some_and(|t| Instant::now() > t) {
            a.direct_next = None;
            a.start_direct();
        }
        if a.should_offer_again(Instant::now()) {
            a.offer_hello();
        }
        if a.since.elapsed() > Duration::from_secs(20) {
            let coupling = match route {
                voice::Route::Speaker(step) => format!("volume {step} echo coupling {:.2}", a.gate.coupling(step)),
                voice::Route::Headphones => "headphones".to_string(),
            };
            println!("agent: microphone {} B/s to the Mac; loudest {}, floor {:.0}, {coupling}, {} chunks held back as echo, echo up to {} ms late", a.mic_bytes / a.since.elapsed().as_secs().max(1), a.gate.loudest, a.gate.floor, a.gate.echoes, a.gate.delay_ms);
            a.gate.loudest = 0;
            a.gate.echoes = 0;
            a.gate.delay_ms = 0;
            a.mic_bytes = 0;
            a.since = Instant::now();
        }
        // the agent's figure moves with a voice and while it thinks: drawn again without news
        // and while something opens or closes (round 27: the glide). Whatever moves is drawn on
        // every frame of the panel (display-agent-6: it was drawn at 16 to 30 a second, and the
        // keyboard, the menus and the scroll under the finger stepped)
        // (round 4: the pairing screen drew itself whole 30 times a second for its small ring
        // while the relay was being reached, "agent: movement 537 frames in 16289 ms, gap avg
        // 30.4"; now only the parts that move are drawn and presented, the rest once: there,
        // and for the ring where the answer will stand while the agent thinks)
        a.step_sheet();
        let opening = a.composer.moving() || a.notice.as_ref().is_some_and(|n| n.moving());
        let motion = faceplate::motion(&a);
        let moving = a.focused && (opening || motion != faceplate::Motion::Still);
        if a.focused && (opening || motion == faceplate::Motion::Whole) {
            a.dirty = true;
        }
        // the live grain of the orange key steps on eight times a second
        if a.focused && a.paired() && a.composer.grain_due() {
            a.dirty = true;
        }
        // a notice goes when its time is up and it is back in the island
        if a.notice.as_ref().is_some_and(|n| n.gone()) {
            a.notice = None;
            a.dirty = true;
        }
        a.out_level = (playing.load(Ordering::Relaxed).min(32767) as f32 / 7500.0).clamp(0.0, 1.0);
        wait = Duration::from_millis(20);
        let draw = to_draw(a.focused, a.dirty, moving);
        if draw != Draw::Nothing && frame_wanted(moving || touched, last_draw.elapsed()) {
            // on the panel's grid: one period after the last frame shown, whatever drawing took
            let due = violet::frame::due();
            if due.is_zero() {
                touched = false;
                last_draw = Instant::now();
                // only the parts that move, over the last whole frame the surface still holds;
                // the screen whole when there is news (or the parts cannot be drawn alone)
                let parts = if draw == Draw::Parts { faceplate::parts(&a, &mut c, &typography, last_draw) } else { None };
                match parts {
                    Some(rects) => {
                        for r in rects {
                            screen.show(&c, r);
                        }
                    }
                    None => {
                        a.dirty = false;
                        faceplate::frame(&a, &mut c, &typography, &fonts);
                        screen.show_all(&c);
                    }
                }
                // still moving: the next frame of the grid is asked for at once, not after the
                // 20 ms that wait for news (perf-7: frames were the drawing plus 20 ms apart,
                // about 30 a second on the phone)
                if moving {
                    wait = Duration::ZERO;
                }
            } else {
                wait = due.min(wait);
            }
        }
    }
}

/// What a pass of the loop draws.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Draw {
    /// Nothing: the screen is not in front, or nothing is new and nothing moves.
    Nothing,
    /// Only the parts that move (`faceplate::parts`).
    Parts,
    /// The screen whole: there is news, or what moves needs it.
    Whole,
}

/// `dirty`: there is news (or what moves needs the whole screen); `moving`: something moves on
/// the screen in front. Idle (nothing new, nothing moving) draws nothing at all.
fn to_draw(focused: bool, dirty: bool, moving: bool) -> Draw {
    if !focused {
        Draw::Nothing
    } else if dirty {
        Draw::Whole
    } else if moving {
        Draw::Parts
    } else {
        Draw::Nothing
    }
}

/// While a voice is live its levels go to Display this often (os/agent.js `setInterval(tick, 33)`).
const VOICE_LEVEL_EVERY: Duration = Duration::from_millis(33);
/// News that moves nothing (a line of text arriving) is drawn at most this often; what moves,
/// or answers a finger, on every frame of the panel.
const NEWS_EVERY: Duration = Duration::from_millis(33);

/// Whether a dirty screen is drawn now (on the panel's grid, `violet::frame::due`): at once
/// when something moves or a finger has just done something; other news no sooner than
/// NEWS_EVERY after the last frame, as it was.
fn frame_wanted(moving: bool, since: Duration) -> bool {
    moving || since >= NEWS_EVERY
}

fn agent_focus_gained(a: &mut Agent) {
    a.focused = true;
    a.dirty = true;
}

fn agent_focus_lost(a: &mut Agent) {
    // a finger on it when it went: no key left down, nothing left held
    a.let_go();
    a.cancel_dictation();
    a.focused = false;
    a.update_mic();
    a.sync_wakelock();
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::{atomic::Ordering, Arc, Mutex};
    use std::sync::mpsc::{self, Receiver};
    use std::time::{Duration, Instant};

    use serde_json::Value;

    use crate::{link, secure, Activity, Agent};

    #[test]
    fn unpair_persists_without_network_and_survives_reload() {
        let dir = std::env::temp_dir().join(format!("violet-unpair-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("agent");
        let path = path.to_str().unwrap();
        let mut saved = super::test_agent().saved;
        saved.peer = Some([22; 32]);
        saved.pairing = Some([23; 16]);
        saved.peer_name = "Studio Mac".into();
        saved.relay = Some("https://example.test".into());
        saved.save_to(path).unwrap();
        saved.forget_peer_to(path).unwrap();
        let loaded = super::Saved::load_from(path);
        assert_eq!(loaded.seed, saved.seed);
        assert_eq!(loaded.name, saved.name);
        assert!(loaded.peer.is_none());
        assert!(loaded.pairing.is_none());
        assert!(loaded.relay.is_none());
        assert!(loaded.peer_name.is_empty());
        assert!(!std::path::Path::new(&format!("{path}.next")).exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn unpair_does_not_claim_success_if_revocation_cannot_be_saved() {
        let mut saved = super::test_agent().saved;
        saved.peer = Some([22; 32]);
        saved.pairing = Some([23; 16]);
        saved.peer_name = "Studio Mac".into();
        assert!(saved.forget_peer_to("/dev/null/agent").is_err());
        assert_eq!(saved.peer, Some([22; 32]));
        assert_eq!(saved.pairing, Some([23; 16]));
        assert_eq!(saved.peer_name, "Studio Mac");
    }

    fn paired_sessions() -> (secure::Session, secure::Session, secure::Identity, [u8; 16]) {
        let phone = secure::Identity::from_seed([7; 32]);
        let mac = secure::Identity::from_seed([22; 32]);
        let (pk, mk) = (phone.public(), mac.public());
        let room = secure::session_room(&pk, &mk);
        let offer = secure::offer(&phone, secure::PHONE, secure::SESSION, &room, None);
        let hp = secure::parse_hello(&offer.message, &room).unwrap();
        let ans = secure::answer(&mac, secure::MAC, secure::SESSION, &room, None, &hp.x);
        let hm = secure::parse_hello(&ans.message, &room).unwrap();
        let phone_s = secure::complete(offer, &hm, secure::PHONE, &room, &pk, &mk).unwrap();
        let mac_s = secure::complete(ans, &hp, secure::MAC, &room, &pk, &mk).unwrap();
        (phone_s, mac_s, mac, room)
    }

    pub(crate) fn connected_agent() -> (Agent, Receiver<Vec<u8>>, secure::Session, secure::Identity, [u8; 16], Arc<Mutex<Vec<bool>>>) {
        let mut a = super::test_agent();
        let (phone_s, mac_s, mac, room) = paired_sessions();
        let (tx, rx) = mpsc::channel();
        let locks = Arc::new(Mutex::new(Vec::new()));
        let locks_hook = locks.clone();
        a.saved.peer = Some(mac.public());
        a.room = room;
        a.relay_up = true;
        a.session = Some(phone_s);
        a.link = Some(link::Outbox::from_sender(tx));
        a.wakelock_hook = Box::new(move |on| {
            locks_hook.lock().unwrap().push(on);
            true
        });
        (a, rx, mac_s, mac, room, locks)
    }

    pub(crate) fn drain_json(rx: &Receiver<Vec<u8>>, mac_s: &mut secure::Session) -> Vec<Value> {
        let mut out = Vec::new();
        while let Ok(raw) = rx.try_recv() {
            if let Some(plain) = mac_s.open(&raw) {
                if plain.first() == Some(&0x10) {
                    if let Ok(v) = serde_json::from_slice::<Value>(&plain[1..]) {
                        out.push(v);
                    }
                }
            }
        }
        out
    }

    #[test]
    fn opening_agent_preserves_the_live_home_voice_session() {
        let (mut a, rx, mut mac_s, _, _, locks) = connected_agent();
        a.focused = false;
        assert!(!a.handle_agent_cmd("talk"));
        let sent = drain_json(&rx, &mut mac_s);
        assert_eq!(sent, vec![serde_json::json!({"t": "mic", "listening": true})]);
        assert!(a.listening.load(Ordering::Relaxed));
        assert!(a.wakelock_held);
        assert_eq!(*locks.lock().unwrap(), vec![true]);

        a.speaking = true;
        a.activity = Activity::Speaking;
        a.dirty = false;

        super::agent_focus_gained(&mut a);
        a.update_mic();
        a.sync_wakelock();

        assert!(a.focused);
        assert!(a.dirty);
        assert!(a.home_session);
        assert!(!a.muted);
        assert!(a.speaking);
        assert!(a.listening.load(Ordering::Relaxed));
        assert!(a.wakelock_held);
        assert!(drain_json(&rx, &mut mac_s).is_empty(), "focus_gained must not send mic end or reconnect");
        assert_eq!(*locks.lock().unwrap(), vec![true]);
    }

    #[test]
    fn barge_in_and_unmute_in_liquid_agent_stay_on_agent_screen() {
        let (mut a, rx, mut mac_s, _, _, locks) = connected_agent();
        // Start from idle Agent screen: collapses to Home's compact voice surface.
        assert!(a.orange_voice_tap(), "starting voice from idle Agent returns to Home");
        assert!(a.home_session && !a.muted && a.listening.load(Ordering::Relaxed) && a.wakelock_held);
        assert_eq!(drain_json(&rx, &mut mac_s), vec![serde_json::json!({"t": "mic", "listening": true})]);

        // Barge-in while Bro is speaking in Liquid Agent view: stays on Agent screen.
        a.speaking = true;
        a.activity = Activity::Speaking;
        assert!(!a.orange_voice_tap(), "barge-in must not kick out of Liquid Agent");
        assert!(a.home_session && !a.muted && !a.speaking && a.listening.load(Ordering::Relaxed) && a.wakelock_held);
        let msgs = drain_json(&rx, &mut mac_s);
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0]["t"], "stop");

        // Mute inside active session, then unmute via orange key: stays on Agent screen.
        assert!(a.handle_agent_cmd("mute"));
        let _ = drain_json(&rx, &mut mac_s);
        assert!(a.home_session && a.muted && !a.listening.load(Ordering::Relaxed) && a.wakelock_held);
        assert!(!a.orange_voice_tap(), "unmuting an active session stays in Liquid Agent");
        assert!(a.home_session && !a.muted && a.listening.load(Ordering::Relaxed) && a.wakelock_held);
        assert_eq!(drain_json(&rx, &mut mac_s), vec![serde_json::json!({"t": "mic", "listening": true})]);

        // Tap stop while listening (not speaking): ends session cleanly and releases wake lock.
        assert!(!a.orange_voice_tap());
        assert!(!a.home_session && a.muted && !a.listening.load(Ordering::Relaxed) && !a.wakelock_held);
        let ended = drain_json(&rx, &mut mac_s);
        assert!(ended.iter().any(|m| *m == serde_json::json!({"t": "mic", "listening": false, "end": true})));
        assert_eq!(*locks.lock().unwrap(), vec![true, false]);
    }

    #[test]
    fn focus_lost_and_wake_preserve_live_voice_session_and_cancel_dictation() {
        let (mut a, rx, mut mac_s, _, _, locks) = connected_agent();
        a.handle_agent_cmd("talk");
        let _ = drain_json(&rx, &mut mac_s);

        // Screen off or switching behind Home -> FOCUS_LOST keeps session and wake lock alive.
        super::agent_focus_lost(&mut a);
        assert!(!a.focused);
        assert!(a.home_session && !a.muted && a.listening.load(Ordering::Relaxed) && a.wakelock_held);
        assert!(drain_json(&rx, &mut mac_s).is_empty());

        // Screen wake -> FOCUS_GAINED resumes the same session with no extra wire traffic.
        super::agent_focus_gained(&mut a);
        a.update_mic();
        a.sync_wakelock();
        assert!(a.focused);
        assert!(a.home_session && !a.muted && a.listening.load(Ordering::Relaxed) && a.wakelock_held);
        assert!(drain_json(&rx, &mut mac_s).is_empty());
        assert_eq!(*locks.lock().unwrap(), vec![true]);

        // Foreground-only dictation cancels on FOCUS_LOST.
        a.end_voice_session(true);
        let _ = drain_json(&rx, &mut mac_s);
        a.composer.dictation = Some(super::faceplate::Dictation {
            token: 42,
            ready: true,
            finishing: false,
            heard: String::new(),
            began: Instant::now(),
        });
        a.update_mic();
        assert!(a.listening.load(Ordering::Relaxed));
        super::agent_focus_lost(&mut a);
        assert!(a.composer.dictation.is_none());
        assert!(!a.listening.load(Ordering::Relaxed));
        assert!(!a.wakelock_held);
        assert_eq!(drain_json(&rx, &mut mac_s), vec![serde_json::json!({"t": "dictation", "action": "cancel", "id": 42})]);
    }

    #[test]
    fn explicit_hangup_stops_capture_releases_wakelock_and_wake_does_not_restart() {
        let (mut a, rx, mut mac_s, _, _, locks) = connected_agent();
        a.handle_agent_cmd("talk");
        a.speaking = true;
        a.activity = Activity::Speaking;
        let _ = drain_json(&rx, &mut mac_s);

        assert!(a.handle_agent_cmd("end"));
        assert!(!a.home_session && a.muted && !a.speaking && !a.pending_mic_wake);
        assert!(!a.listening.load(Ordering::Relaxed));
        assert!(!a.wakelock_held);
        assert_eq!(*locks.lock().unwrap(), vec![true, false]);
        let msgs = drain_json(&rx, &mut mac_s);
        assert!(msgs.iter().any(|m| m["t"] == "stop"));
        assert!(msgs.iter().any(|m| *m == serde_json::json!({"t": "mic", "listening": false, "end": true})));

        // Screen off + wake must not restart mic capture or re-acquire a wake lock.
        super::agent_focus_lost(&mut a);
        super::agent_focus_gained(&mut a);
        a.update_mic();
        a.sync_wakelock();
        assert!(!a.home_session && a.muted && !a.listening.load(Ordering::Relaxed) && !a.wakelock_held);
        assert!(drain_json(&rx, &mut mac_s).is_empty());
        assert_eq!(*locks.lock().unwrap(), vec![true, false]);
    }

    #[test]
    fn mic_permission_revocation_tears_down_session_and_releases_wakelock() {
        let (mut a, rx, mut mac_s, _, _, locks) = connected_agent();
        a.handle_agent_cmd("talk");
        let _ = drain_json(&rx, &mut mac_s);
        assert!(a.listening.load(Ordering::Relaxed) && a.wakelock_held);

        a.on_mic_permission_denied("microphone: permission denied".into());
        assert!(!a.home_session && a.muted && !a.pending_mic_wake);
        assert!(!a.listening.load(Ordering::Relaxed));
        assert!(!a.wakelock_held);
        assert_eq!(a.status, "microphone: permission denied");
        assert_eq!(*locks.lock().unwrap(), vec![true, false]);
        let msgs = drain_json(&rx, &mut mac_s);
        assert!(msgs.iter().any(|m| *m == serde_json::json!({"t": "mic", "listening": false, "end": true})));

        super::agent_focus_gained(&mut a);
        a.update_mic();
        a.sync_wakelock();
        assert!(!a.listening.load(Ordering::Relaxed) && !a.wakelock_held);
    }

    #[test]
    fn transport_failure_ends_active_session_releases_wakelock_and_reconnect_does_not_restart() {
        for loss in [link::Net::PeerDown, link::Net::Lost("socket reset".into())] {
            let (mut a, rx, mut mac_s, mac, room, locks) = connected_agent();
            a.handle_agent_cmd("talk");
            a.speaking = true;
            let _ = drain_json(&rx, &mut mac_s);
            assert!(a.listening.load(Ordering::Relaxed) && a.wakelock_held);

            a.on_net(loss);
            assert!(a.session.is_none());
            assert!(!a.home_session && a.muted && !a.pending_mic_wake && !a.speaking);
            assert!(!a.listening.load(Ordering::Relaxed));
            assert!(!a.wakelock_held);
            assert_eq!(*locks.lock().unwrap(), vec![true, false]);

            // Later reconnect handshake must not silently re-wake mic capture.
            a.relay_up = true;
            a.offer_hello();
            let offer_msg = rx.try_recv().expect("offer hello sent");
            let hp = secure::parse_hello(&offer_msg, &room).unwrap();
            let ans = secure::answer(&mac, secure::MAC, secure::SESSION, &room, None, &hp.x);
            let ans_msg = ans.message.clone();
            let mut new_mac_s = secure::complete(ans, &hp, secure::MAC, &room, &a.me.public(), &mac.public()).unwrap();
            a.on_hello(&ans_msg);
            assert!(a.session.is_some());
            let post = drain_json(&rx, &mut new_mac_s);
            assert!(post.iter().any(|m| m["t"] == "hello" && m["listening"] == false));
            assert!(!post.iter().any(|m| m["t"] == "mic" && m["listening"] == true));
            assert!(!a.listening.load(Ordering::Relaxed));
            assert!(!a.wakelock_held);
            assert_eq!(*locks.lock().unwrap(), vec![true, false]);
        }

        // Pending tap-to-talk while offline times out and releases its wake lock.
        let (mut a, _, _, _, _, locks) = connected_agent();
        a.session = None;
        a.handle_agent_cmd("talk");
        assert!(a.pending_mic_wake && a.wakelock_held);
        let started = a.pending_mic_since.unwrap();
        a.check_pending_mic_timeout(started + Duration::from_secs(5));
        assert!(a.pending_mic_wake && a.wakelock_held);
        a.check_pending_mic_timeout(started + super::PENDING_MIC_TIMEOUT);
        assert!(!a.pending_mic_wake && !a.home_session && a.muted && !a.wakelock_held);
        assert_eq!(*locks.lock().unwrap(), vec![true, false]);
    }

    #[test]
    fn muting_a_connecting_call_keeps_its_timeout_and_releases_power_on_failure() {
        let (mut a, _, _, _, _, locks) = connected_agent();
        a.session = None;
        a.handle_agent_cmd("talk");
        let started = a.pending_mic_since.unwrap();
        a.handle_agent_cmd("mute");
        assert!(a.home_session && a.muted && !a.pending_mic_wake);
        assert_eq!(a.pending_mic_since, Some(started));
        assert!(a.voice_session_active() && a.wakelock_held);
        assert!(!a.listening.load(Ordering::Relaxed));
        a.check_pending_mic_timeout(started + super::PENDING_MIC_TIMEOUT);
        assert!(!a.voice_session_active() && !a.home_session && !a.wakelock_held);
        assert_eq!(*locks.lock().unwrap(), vec![true, false]);
    }

    #[test]
    fn a_muted_connecting_call_stays_muted_when_the_mac_answers() {
        let (mut a, rx, _, mac, room, _) = connected_agent();
        a.session = None;
        a.handle_agent_cmd("talk");
        a.handle_agent_cmd("mute");
        a.offer_hello();
        let offer = rx.try_recv().expect("offer hello sent");
        let hp = secure::parse_hello(&offer, &room).unwrap();
        let answer = secure::answer(&mac, secure::MAC, secure::SESSION, &room, None, &hp.x);
        let message = answer.message.clone();
        let mut mac_session = secure::complete(answer, &hp, secure::MAC, &room, &a.me.public(), &mac.public()).unwrap();
        a.on_hello(&message);
        assert!(a.session.is_some() && a.home_session && a.muted);
        assert!(!a.pending_mic_wake && a.pending_mic_since.is_none());
        assert!(!a.listening.load(Ordering::Relaxed));
        assert!(a.voice_session_active() && a.wakelock_held);
        let messages = drain_json(&rx, &mut mac_session);
        assert!(messages.iter().any(|m| m["t"] == "hello" && m["listening"] == false));
        assert!(!messages.iter().any(|m| m["t"] == "mic" && m["listening"] == true));
    }

    #[test]
    fn a_new_connection_is_offered_until_the_mac_answers_it() {
        let (mut a, ..) = connected_agent();
        let later = || Instant::now() + Duration::from_secs(16);
        assert!(!a.should_offer_again(later()), "connected");
        a.on_net(link::Net::PeerUp);
        assert!(a.session.is_some() && a.should_offer_again(later()), "the Mac came back, and may only hear the new one");
        assert!(!a.should_offer_again(Instant::now()));
        a.relay_up = false;
        assert!(!a.should_offer_again(later()));
    }

    /// The whole way of a build whose Mac goes away in the middle: what Home is told at each step.
    #[test]
    fn a_build_waits_for_its_mac_and_takes_what_it_says_next() {
        use serde_json::json;
        let (mut a, rx, mut mac_s, mac, room, _) = connected_agent();
        let list = |n: u64, stage: &str| json!({"t": "builds", "sequence": n, "builds": [{"id": 178, "title": "Focus Timer", "stage": stage}]});
        a.on_json(list(40, "building"));
        assert!(drain_json(&rx, &mut mac_s).iter().any(|m| m["t"] == "builds_applied" && m["sequence"] == 40));
        a.on_net(link::Net::PeerDown);
        let gone = Instant::now() + Duration::from_secs(60);
        assert_eq!(a.builds.home(Instant::now()), "building|Focus~Timer");
        assert_eq!(a.builds.home(gone), "waiting|Focus~Timer");
        // Violet Agent was restarted meanwhile: its numbers begin again
        a.offer_hello();
        let hp = secure::parse_hello(&rx.try_recv().unwrap(), &room).unwrap();
        let answer = secure::answer(&mac, secure::MAC, secure::SESSION, &room, None, &hp.x);
        let message = answer.message.clone();
        let mut mac_s = secure::complete(answer, &hp, secure::MAC, &room, &a.me.public(), &mac.public()).unwrap();
        a.on_hello(&message);
        assert!(drain_json(&rx, &mut mac_s).iter().any(|m| m["t"] == "hello" && m["build_snapshot"] == 1));
        assert_eq!(a.builds.home(gone), "waiting|Focus~Timer", "connected is not yet told");
        a.on_json(list(1, "failed"));
        assert_eq!(a.builds.home(gone), "-");
        // its `hello` was lost: the Mac asks for it again
        a.on_json(json!({"t": "hello_again"}));
        let said: Vec<_> = drain_json(&rx, &mut mac_s);
        assert_eq!(said.iter().filter(|m| m["t"] == "hello" && m["build_snapshot"] == 1).count(), 1);
        a.on_json(json!({"t": "builds"}));
        assert!(!drain_json(&rx, &mut mac_s).iter().any(|m| m["t"] == "builds_applied" && m["sequence"] != 1));
    }

    #[test]
    fn disconnected_or_old_speaking_activity_is_not_a_live_voice_session() {
        let (mut a, _, _, _, _, _) = connected_agent();
        a.activity = Activity::Speaking;
        assert!(!a.voice_session_active());
        a.home_session = true;
        a.session = None;
        assert!(!a.voice_session_active());
        a.pending_mic_since = Some(Instant::now());
        assert!(a.voice_session_active());
    }

    #[test]
    fn a_delayed_playback_event_after_end_cannot_restore_live_call_corners() {
        let (mut a, _, _, _, _, _) = connected_agent();
        a.handle_agent_cmd("talk");
        assert!(a.header_voice_active());
        a.handle_agent_cmd("mute");
        assert!(a.header_voice_active(), "muting keeps the call visible");
        a.handle_agent_cmd("end");
        assert!(!a.header_voice_active());
        // The playback thread may already have queued Audible(true) before End.
        a.speaking = true;
        a.activity = Activity::Speaking;
        a.sync_wakelock();
        assert!(!a.header_voice_active());
        assert!(a.voice_session_active() && a.wakelock_held, "existing playback power behavior is preserved");
        a.handle_agent_cmd("talk");
        assert!(a.header_voice_active());
        a.handle_agent_cmd("end");
        assert!(!a.header_voice_active());
        // Opt-in replies to typed messages use playback without opening a live call.
        a.speaking = true;
        assert!(!a.header_voice_active());
    }

    #[test]
    fn idle_agent_holds_no_mic_and_no_wakelock_and_active_renews_before_lapse() {
        let (mut a, rx, mut mac_s, _, _, locks) = connected_agent();
        super::agent_focus_gained(&mut a);
        a.update_mic();
        a.sync_wakelock();
        super::agent_focus_lost(&mut a);
        assert!(!a.listening.load(Ordering::Relaxed));
        assert!(!a.wakelock_held);
        assert!(locks.lock().unwrap().is_empty(), "idle agent must never take a wake lock");

        let t0 = Instant::now();
        a.handle_agent_cmd("talk");
        let _ = drain_json(&rx, &mut mac_s);
        a.wakelock_at = Some(t0);
        assert_eq!(*locks.lock().unwrap(), vec![true]);

        a.sync_wakelock_at(t0 + Duration::from_secs(100));
        assert_eq!(*locks.lock().unwrap(), vec![true], "no premature renewal");

        a.sync_wakelock_at(t0 + super::WAKELOCK_RENEW);
        assert_eq!(*locks.lock().unwrap(), vec![true, true], "renews before 10-minute lapse");

        a.handle_agent_cmd("end");
        assert_eq!(*locks.lock().unwrap(), vec![true, true, false]);
        assert!(!a.wakelock_held);
    }

    #[test]
    fn what_moves_is_drawn_on_every_frame_of_the_panel() {
        use std::time::Duration;
        // display-agent-6: a glide, a ring or the scroll under the finger was drawn 33 to 60 ms
        // apart; now nothing holds a moving frame back but the panel's own grid
        assert!(super::frame_wanted(true, Duration::from_millis(1)));
        assert!(super::frame_wanted(true, Duration::ZERO));
        // news that moves nothing still waits its 33 ms
        assert!(!super::frame_wanted(false, Duration::from_millis(16)));
        assert!(super::frame_wanted(false, Duration::from_millis(33)));
        // and the voice reaches the edge as often as the design feeds it
        assert_eq!(super::VOICE_LEVEL_EVERY, Duration::from_millis(33));
    }

    #[test]
    fn idle_draws_nothing_news_draws_whole_and_what_moves_draws_its_parts() {
        use super::{to_draw, Draw};
        // in front, nothing new and nothing moving: no frame at all (round 4: the pairing
        // screen drew itself whole 30 times a second while it waited for the relay)
        assert_eq!(to_draw(true, false, false), Draw::Nothing);
        // only the parts that move (the pairing screen's small ring, its ring, its code)
        assert_eq!(to_draw(true, false, true), Draw::Parts);
        // news: whole, moving or not
        assert_eq!(to_draw(true, true, false), Draw::Whole);
        assert_eq!(to_draw(true, true, true), Draw::Whole);
        // behind another screen: never
        assert_eq!(to_draw(false, true, true), Draw::Nothing);
    }

    #[test]
    fn the_liquid_pours_in_the_tone_of_the_agents_own_page() {
        let _look = super::faceplate::classic();
        // Display's liquid gives way to this tone as the agent's screen pours out; it is the
        // page's own ground, paired or not (round 4: it was the island's light stone over the
        // dark page, a light flash over the whole screen)
        for paired in [false, true] {
            let word = super::island_word(false, paired);
            let tone = word.split('|').nth(1).and_then(|t| u32::from_str_radix(t, 16).ok()).unwrap();
            assert_eq!(tone, super::faceplate::page_ground(paired) & 0x00ff_ffff, "{word}");
            // the agent's page is the other appearance of a light phone: a dark tone
            let luma = ((tone >> 16 & 255) * 3 + (tone >> 8 & 255) * 6 + (tone & 255)) / 10;
            assert_eq!(luma < 128, !violet::faceplate::look().dark, "{word}");
        }
    }

    #[test]
    fn only_installed_programs_can_request_python() {
        let list = "native\t32\tNative\npython\t64\tPython\tpackage\ntally\t37\tTally\n.free\t0";
        let mut checked = Vec::new();
        assert!(super::installed_python_app(list, |name| {
            checked.push(name.to_string());
            name == "tally"
        }));
        assert_eq!(checked, ["native", "tally"]);
        assert!(!super::installed_python_app(".free\t1024\t\n", |_| panic!()));
    }

    /// The pairing screen's code, drawn as on the phone (round 26: in dots, on its light plate
    /// 3.6 modules high), for the Mac's decoder (companion/mac/Tests/decode_qr.swift reads it
    /// back).
    #[test]
    fn pairing_code_draws() {
        let mut c = violet::Canvas::new(720, 1600);
        let url = "violet-agent:1?r=https://example.apps.chariots.sh&k=nif642QP8M59daxr5YLqmjdgUWfZVPTYZFsd-zX23_Y&s=Cgs7s24Ubm5GCft4oiKaZJgeb61R67Vkao0TtA2kv0U&n=Violet";
        let (paper, ink) = (0xfff1_f0ef, 0xff1e_1e1d);
        c.fill(c.bounds(), ink);
        let high = violet::faceplate::tokens::module(360., 4.) * super::code::PLATE_MODULES;
        c.round_rect(violet::faceplate::bounds(12., 204., 336., high), 16., paper);
        super::code::Code::new(url).unwrap().draw(&mut c, 12. + (336. - high) / 2., 204., high, ink, paper, None);
        let mut ppm = b"P6\n720 1600\n255\n".to_vec();
        for y in 0..1600 {
            for x in 0..720 {
                let p = c.get(x, y);
                ppm.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, p as u8]);
            }
        }
        let out = std::env::var("AGENT_QR_OUT").unwrap_or_else(|_| std::env::temp_dir().join("agent-qr.ppm").display().to_string());
        std::fs::write(out, ppm).unwrap();
    }

    #[test]
    fn handshake_device_name_omits_moto_branding() {
        assert_eq!(super::handshake_device_name(false), "Violet phone");
        assert_eq!(super::handshake_device_name(true), "VioletOS emulator");
    }
    #[test]
    fn mac_typed_audio_silent_by_default_and_respects_opt_in() {
        use serde_json::json;
        let (speech_tx, speech_rx) = mpsc::channel();
        let mut a = super::test_agent();
        a.speech = speech_tx;
        assert!(!a.speak_mac_replies, "default off for new and existing installs");

        // Mac-origin speaking state + PCM must be dropped while opt-in is off,
        // while text transcripts still sync cleanly.
        a.on_json(json!({"t": "state", "state": "speaking", "origin": "mac_text"}));
        assert!(a.activity != super::Activity::Speaking);
        let mut pcm_rec = vec![0x21u8];
        pcm_rec.extend_from_slice(&1u32.to_le_bytes());
        pcm_rec.extend_from_slice(&[0x10, 0x20, 0x30, 0x40]);
        a.on_record(&pcm_rec);
        let mut mulaw_rec = vec![0x24u8];
        mulaw_rec.extend_from_slice(&2u32.to_le_bytes());
        mulaw_rec.extend_from_slice(&[0x7f, 0x80]);
        a.on_record(&mulaw_rec);
        assert!(speech_rx.try_recv().is_err(), "no phone audio sent when opt-in is off");

        a.on_json(json!({"t": "transcript", "who": "user", "text": "build a daily quote app", "final": true}));
        a.on_json(json!({"t": "transcript", "who": "agent", "text": "Installed Daily Quote on your phone.", "final": true}));
        assert_eq!(a.lines.len(), 2);
        assert_eq!(a.lines[0], (true, "build a daily quote app".into()));
        assert_eq!(a.lines[1], (false, "Installed Daily Quote on your phone.".into()));

        // Phone-origin voice turn still plays normally while opt-in is off.
        a.on_json(json!({"t": "state", "state": "speaking", "origin": "phone"}));
        assert!(a.activity == super::Activity::Speaking);
        a.on_record(&pcm_rec);
        assert!(matches!(speech_rx.try_recv(), Ok(super::voice::Speech::Pcm(1, _))));

        // Opt-in enabled: Mac-origin speech routes to the speaker.
        a.apply_speak_mac_replies(true);
        assert!(a.speak_mac_replies);
        a.on_json(json!({"t": "state", "state": "speaking", "origin": "mac_text"}));
        assert!(a.activity == super::Activity::Speaking);
        a.on_record(&mulaw_rec);
        assert!(matches!(speech_rx.try_recv(), Ok(super::voice::Speech::Pcm(2, _))));

        // Turning opt-in off while Mac-origin speech is active stops playback.
        a.speaking = true;
        a.apply_speak_mac_replies(false);
        assert!(!a.speak_mac_replies);
        assert!(matches!(speech_rx.try_recv(), Ok(super::voice::Speech::Control(ref k, _)) if k == "stop"));
        assert!(a.activity == super::Activity::Listening);
    }

    #[test]
    fn hello_includes_overlay_enrolled_and_base() {
        let base_hex = "a".repeat(64);
        let status_line = format!(
            "enrolled=1 mac=StudioMac arch=aarch64 base={base_hex} probation=0 active=none rollbacks=0\n"
        );
        let (mut a, rx, _, mac, room, _) = connected_agent();
        a.session = None;
        a.sys_hook = Box::new(move |cmd| {
            if cmd == "overlay status" {
                status_line.clone()
            } else {
                String::from("error unexpected\n")
            }
        });
        a.offer_hello();
        let offer_msg = rx.try_recv().expect("offer hello sent");
        let hp = secure::parse_hello(&offer_msg, &room).unwrap();
        let ans = secure::answer(&mac, secure::MAC, secure::SESSION, &room, None, &hp.x);
        let ans_msg = ans.message.clone();
        let mut mac_s = secure::complete(ans, &hp, secure::MAC, &room, &a.me.public(), &mac.public()).unwrap();

        a.on_hello(&ans_msg);
        let msgs = drain_json(&rx, &mut mac_s);
        let hello = msgs.iter().find(|m| m["t"] == "hello").expect("hello sent");
        assert_eq!(hello["overlay_enrolled"], true);
        assert_eq!(hello["overlay_base"], base_hex);
    }

    #[test]
    fn overlay_enroll_triggers_trusted_ui_and_polls_until_approved() {
        use serde_json::json;
        let base_hex = "b".repeat(64);
        let pubkey_hex = format!("04{}", "c".repeat(128));
        let enrolled_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let cmds = Arc::new(Mutex::new(Vec::<String>::new()));

        let (mut a, rx, mut mac_s, _, _, _) = connected_agent();
        {
            let enrolled_flag = enrolled_flag.clone();
            let cmds = cmds.clone();
            let base_hex = base_hex.clone();
            a.sys_hook = Box::new(move |cmd| {
                cmds.lock().unwrap().push(cmd.to_string());
                if cmd.starts_with("overlay enroll ") {
                    String::from("ok consent_required\n")
                } else if cmd == "overlay status" {
                    let e = usize::from(enrolled_flag.load(Ordering::Relaxed));
                    format!("enrolled={e} mac=StudioMac arch=aarch64 base={base_hex} probation=0 active=none rollbacks=0\n")
                } else {
                    String::from("error unexpected\n")
                }
            });
        }

        a.on_json(json!({
            "t": "overlay_enroll",
            "pubkey": pubkey_hex,
            "mac_name": "Studio Mac"
        }));
        let initial = drain_json(&rx, &mut mac_s);
        assert_eq!(initial.len(), 1);
        assert_eq!(initial[0]["t"], "overlay_status");
        assert_eq!(initial[0]["enrolled"], false);
        assert_eq!(initial[0]["base"], base_hex);
        assert_eq!(initial[0]["result"], "ok consent_required");
        assert!(a.overlay_enroll_poll.is_some());
        assert!(cmds.lock().unwrap()[0].starts_with(&format!("overlay enroll {pubkey_hex} Studio Mac")));

        // User approves Trusted UI prompt -> next poll reports enrolled=true and stops polling.
        enrolled_flag.store(true, Ordering::Relaxed);
        let (started, _) = a.overlay_enroll_poll.unwrap();
        a.poll_overlay_enroll_at(started + super::OVERLAY_ENROLL_POLL_EVERY);
        assert!(a.overlay_enroll_poll.is_none());
        let approved = drain_json(&rx, &mut mac_s);
        assert_eq!(approved.len(), 1);
        assert_eq!(approved[0]["t"], "overlay_status");
        assert_eq!(approved[0]["enrolled"], true);
        assert_eq!(approved[0]["base"], base_hex);
        assert_eq!(approved[0]["result"], "ok enrolled");
    }

    #[test]
    fn overlay_install_streams_chunks_and_applies_live_and_handles_errors() {
        use serde_json::json;
        let base_hex = "1".repeat(64);
        let sha_hex = "2".repeat(64);
        let sig_hex = "3".repeat(128);
        let stage_path = std::env::temp_dir()
            .join(format!("agent-overlay-unit-{}.stage", std::process::id()))
            .display()
            .to_string();
        let stage_path_check = stage_path.clone();

        // Success path
        let (mut a, rx, mut mac_s, _, _, _) = connected_agent();
        a.overlay_stage_path = stage_path.clone();
        let captured_cmd = Arc::new(Mutex::new(String::new()));
        let captured_bytes = Arc::new(Mutex::new(Vec::<u8>::new()));
        {
            let captured_cmd = captured_cmd.clone();
            let captured_bytes = captured_bytes.clone();
            let stage_path_check = stage_path_check.clone();
            a.sys_hook = Box::new(move |cmd| {
                if cmd.starts_with("overlay apply ") {
                    *captured_cmd.lock().unwrap() = cmd.to_string();
                    *captured_bytes.lock().unwrap() = std::fs::read(&stage_path_check).unwrap_or_default();
                    let _ = std::fs::remove_file(&stage_path_check);
                    String::from("ok pid=42\n")
                } else {
                    String::from("ok\n")
                }
            });
        }

        a.on_json(json!({
            "t": "staged_offer",
            "offer_id": "ov-1",
            "kind": "os_overlay",
            "target_name": "home",
            "title": "Blue Home",
            "mac_name": "Studio Mac",
            "local_seq": 7
        }));
        let _ = drain_json(&rx, &mut mac_s);

        let payload = b"ELF_OVERLAY_PAYLOAD_BYTES_1234567890".to_vec();
        a.on_json(json!({
            "t": "overlay_install",
            "offer_id": "ov-1",
            "name": "home",
            "arch": "aarch64",
            "base": base_hex,
            "local_seq": 7,
            "sha256": sha_hex,
            "sig": sig_hex,
            "size": payload.len()
        }));
        assert_eq!(a.staged_offer.as_ref().unwrap().state, "installing");
        assert_eq!(a.staged_offer.as_ref().unwrap().pct, 0);

        for (idx, chunk) in payload.chunks(10).enumerate() {
            let offset = (idx * 10) as u32;
            let mut rec = Vec::with_capacity(5 + chunk.len());
            rec.push(0x30);
            rec.extend_from_slice(&offset.to_le_bytes());
            rec.extend_from_slice(chunk);
            a.on_record(&rec);
        }
        assert_eq!(a.staged_offer.as_ref().unwrap().pct, 95);

        a.on_json(json!({"t": "overlay_install_end", "offer_id": "ov-1", "name": "home"}));
        assert_eq!(
            *captured_cmd.lock().unwrap(),
            format!("overlay apply home aarch64 {base_hex} 7 {sha_hex} {sig_hex}")
        );
        assert_eq!(*captured_bytes.lock().unwrap(), payload);
        assert!(a.staged_offer.is_none());
        assert_eq!(a.offer_pub.as_deref(), Some("-"));
        let msgs = drain_json(&rx, &mut mac_s);
        assert!(msgs.iter().any(|m| m["t"] == "offer_status" && m["offer_id"] == "ov-1" && m["state"] == "installed" && m["pct"] == 100));

        // Failure path
        let (mut b, rx2, mut mac_s2, _, _, _) = connected_agent();
        b.overlay_stage_path = stage_path.clone();
        b.sys_hook = Box::new(|cmd| {
            if cmd.starts_with("overlay apply ") {
                String::from("error overlay P-256 signature verification failed\n")
            } else {
                String::from("ok\n")
            }
        });
        b.on_json(json!({
            "t": "staged_offer",
            "offer_id": "ov-2",
            "kind": "os_overlay",
            "target_name": "home",
            "title": "Bad Sig Home"
        }));
        let _ = drain_json(&rx2, &mut mac_s2);
        b.on_json(json!({
            "t": "overlay_install",
            "offer_id": "ov-2",
            "name": "home",
            "arch": "aarch64",
            "base": base_hex,
            "local_seq": 8,
            "sha256": sha_hex,
            "sig": sig_hex,
            "size": 4
        }));
        let mut rec = vec![0x30u8];
        rec.extend_from_slice(&0u32.to_le_bytes());
        rec.extend_from_slice(b"\x7fELF");
        b.on_record(&rec);
        b.on_json(json!({"t": "overlay_install_end", "offer_id": "ov-2", "name": "home"}));
        assert_eq!(b.staged_offer.as_ref().unwrap().state, "failed");
        let msgs2 = drain_json(&rx2, &mut mac_s2);
        assert!(msgs2.iter().any(|m| {
            m["t"] == "offer_status"
                && m["offer_id"] == "ov-2"
                && m["state"] == "failed"
                && m["error"] == "error overlay P-256 signature verification failed"
        }));
        let _ = std::fs::remove_file(&stage_path);
    }

    #[test]
    fn a_kept_build_is_in_the_agents_own_files_and_is_told_only_while_its_apps_run() {
        for path in [super::OFFER_DATA_PATH, super::CUSTOM_OS_DATA_PATH, super::SAVED] {
            let name = path.strip_prefix("/data/").unwrap();
            assert!(name == "agent" || name.starts_with("agent."), "{path}: another owner's name");
        }
        let tmp = include_str!("../manifest.txt").lines().find_map(|l| l.strip_prefix("tmp:")).unwrap();
        assert!(tmp.split_whitespace().any(|n| super::OFFER_TMP_PATH == format!("/tmp/{n}")), "the manifest does not name the offer's file");
        assert_eq!(super::custom_os_value(r#"{"mac_name":"Studio Mac","title":"Blue Home"}"#, "").as_deref(), Some("Studio~Mac|Blue~Home"));
        assert_eq!(super::custom_os_value(r#"{"mac_name":"Studio Mac","title":"Blue Home"}"#, "|b").as_deref(), Some("Studio~Mac|Blue~Home|b"));
        assert_eq!(super::custom_os_value("not json", ""), None);
        // a value over 64 bytes is refused whole: long names are cut instead
        let long = super::custom_os_value(&serde_json::json!({"mac_name": "é".repeat(40), "title": "ü".repeat(60)}).to_string(), "").unwrap();
        assert_eq!((long.len(), long.split('|').map(|w| w.chars().count()).collect::<Vec<_>>()), (63, vec![16, 15]));
        let offer = super::StagedOffer::from_json(&serde_json::json!({"offer_id": "o", "kind": "os", "state": "installing", "pct": 100, "title": "A title of more than forty-eight characters, spelled out"}), "").unwrap();
        assert_eq!(offer.compact_setting(), "os|installing|100|A~title~of~more~than~forty-eight~characters,~s");
        assert!(super::overlay_active("enrolled=1 mac=StudioMac arch=aarch64 base=00 probation=0 active=home:7 rollbacks=0"));
        assert!(!super::overlay_active("enrolled=1 mac=StudioMac arch=aarch64 base=00 probation=0 active=none rollbacks=0"));
        assert!(!super::overlay_active("error"));
    }

    #[test]
    fn staged_app_offer_matches_install_and_dismiss_clears_installing_state() {
        use serde_json::json;
        let (mut a, rx, mut mac_s, _, _, _) = connected_agent();
        a.on_json(json!({
            "t": "staged_offer",
            "offer_id": "app-pomo-1",
            "kind": "app",
            "target_name": "Pomodoro",
            "title": "Pomodoro"
        }));
        let _ = drain_json(&rx, &mut mac_s);
        let offer = a.staged_offer.as_ref().unwrap();
        // By the name it installs as, whatever its case, or its offer_id.
        assert!(offer.matches_app_install("pomodoro", "Other", None));
        assert!(!offer.matches_app_install("other_slug", "pomodoro", None), "another app with its title");
        assert!(offer.matches_app_install("other_slug", "Other", Some("app-pomo-1")));
        assert!(!offer.matches_app_install("other_slug", "Other", Some("other-id")));

        // Transition to installing (20%) and verify offer_dismiss clears it immediately.
        a.accept_staged_offer(false);
        assert_eq!(a.staged_offer.as_ref().unwrap().state, "installing");
        assert!(!a.staged_offer.as_ref().unwrap().matches_app_install("focustimer", "Focus Timer", None),
            "a build installed meanwhile is not this offer");
        let _ = drain_json(&rx, &mut mac_s);

        a.handle_agent_cmd("offer_dismiss");
        assert!(a.staged_offer.is_none(), "offer_dismiss must clear installing offer");
        assert_eq!(a.offer_pub.as_deref(), Some("-"));
        let msgs = drain_json(&rx, &mut mac_s);
        assert!(msgs.iter().any(|m| m["t"] == "dismiss_offer" && m["offer_id"] == "app-pomo-1"));

        // The Mac's reason for a failure is shown whichever field it came in.
        for (field, why) in [("error", "No phone image to send"), ("message", "The build stopped")] {
            a.on_json(json!({"t": "staged_offer", "offer_id": "app-pomo-3", "kind": "app", "title": "Pomodoro"}));
            a.on_json(json!({"t": "offer_status", "offer_id": "app-pomo-3", "state": "failed", field: why}));
            let offer = a.staged_offer.as_ref().unwrap();
            assert_eq!((offer.state.as_str(), offer.summary.as_str()), ("failed", why));
        }

        // Dismissing a failed offer also clears it immediately.
        a.on_json(json!({
            "t": "staged_offer",
            "offer_id": "app-pomo-2",
            "kind": "app",
            "target_name": "pomodoro",
            "title": "Pomodoro",
            "state": "failed"
        }));
        let _ = drain_json(&rx, &mut mac_s);
        a.handle_agent_cmd("offer_dismiss");
        assert!(a.staged_offer.is_none(), "offer_dismiss must clear failed offer");
        assert_eq!(a.offer_pub.as_deref(), Some("-"));
    }

    #[test]
    fn shield_polling_yields_to_glass_and_backs_off_on_relay() {
        use serde_json::json;
        let (mut a, _rx, _, _, _, _) = connected_agent();
        a.shield_requested = true;
        a.shield_on = true;
        a.direct_up = None;

        // Idle relay-only with empty outbox: allowed initially.
        assert!(a.should_poll_shield());

        // Relay-only enforces >= 1000 ms cadence (not 250 ms).
        a.shield_polled = Some(Instant::now() - Duration::from_millis(300));
        assert!(!a.should_poll_shield(), "relay-only must not poll Shield at 250-300 ms");
        a.shield_polled = Some(Instant::now() - Duration::from_millis(1100));
        assert!(a.should_poll_shield(), "relay-only allows Shield after >= 1 s when idle");

        // Any queued/in-flight relay message blocks Shield on relay-only.
        a.link.as_ref().unwrap().send(b"pending".to_vec()).unwrap();
        assert!(!a.should_poll_shield(), "relay-only must back off when link.queued() >= 1");

        // Fresh empty outbox, start a VioletGlass request: Shield pauses while in-flight
        // and stays paused during the 5 s recently-active window after completion.
        let (tx2, _rx2) = mpsc::channel();
        a.link = Some(link::Outbox::from_sender(tx2));
        let (g_tx, _g_rx) = mpsc::channel();
        assert!(a.glass.start(
            crate::glass::Request {
                id: "g1".into(),
                method: "POST".into(),
                path: "/v1/open".into(),
                content_type: Some("application/json".into()),
                accept_encoding: Some("gzip".into()),
                body: Vec::new(),
                reply: g_tx,
            },
            true,
        ).is_some());
        assert!(!a.should_poll_shield(), "relay-only must pause Shield while Glass is in flight");

        // Complete the Glass request: still paused during the 5 s quiet window.
        a.glass.answer(&json!({"t": "glass_resp", "id": "g1", "status": 200, "body_b64": ""}));
        assert_eq!(a.glass.in_flight(), 0);
        assert!(!a.should_poll_shield(), "relay-only must keep Shield paused during 5 s Glass quiet window");

        // Over direct UDP, Shield stays responsive at 250 ms even while Glass is active.
        a.direct_up = Some("192.168.1.5:9999".into());
        a.shield_polled = Some(Instant::now() - Duration::from_millis(300));
        assert!(a.should_poll_shield(), "direct UDP preserves 250 ms Shield cadence");
    }
}

fn handshake_device_name(emulator: bool) -> &'static str {
    if emulator { "VioletOS emulator" } else { "Violet phone" }
}

const OFFER_DATA_PATH: &str = "/data/agent.offer.json";
const OFFER_TMP_PATH: &str = "/tmp/.agent-offer.json";
/// (/data/agent.*: the only names in /data the Agent may write, system/sentinel `owns_data`)
const CUSTOM_OS_DATA_PATH: &str = "/data/agent.custom_os.json";
const OFFER_KEY: &str = "agent.offer";
const CUSTOM_OS_KEY: &str = "agent.custom_os";
/// Matches `runtime/open/overlay.rs:staging_path("/apps/agent")`.
const OVERLAY_STAGE_PATH: &str = "/data/agent.overlay-staging";
const MAX_OVERLAY_BYTES: usize = 16 << 20;
const OVERLAY_ENROLL_POLL_EVERY: Duration = Duration::from_millis(250);
const OVERLAY_ENROLL_POLL_TIMEOUT: Duration = Duration::from_secs(30);

/// Parse `violet::sys("overlay status")` (`enrolled=0|1 mac=... arch=... base=<64-hex> ...`).
fn parse_overlay_status(raw: &str) -> (bool, String) {
    let fields = violet::fields(raw);
    let enrolled = fields.get("enrolled").is_some_and(|v| v == "1");
    let base = fields
        .get("base")
        .filter(|v| v.len() == 64 && v.bytes().all(|b| b.is_ascii_hexdigit()))
        .cloned()
        .unwrap_or_default();
    (enrolled, base)
}

/// Target hardware board advertised in PhoneLink `hello` (`fogona`, `pure`, or `qemu`).
fn board_name(emulator: bool) -> &'static str {
    if let Some(b) = option_env!("VIOLET_BOARD") {
        if !b.trim().is_empty() {
            return b;
        }
    }
    if emulator {
        "qemu"
    } else if cfg!(target_pointer_width = "64") {
        "fogona"
    } else {
        "pure"
    }
}

/// A shared setting's value is one word of at most 64 bytes (runtime/open/device.rs `sys_set`):
/// `head`, `title` and `tail`, the title cut to what fits.
fn setting_value(head: &str, title: &str, tail: &str) -> String {
    let mut title = encode_setting_token(title, 48);
    while head.len() + title.len() + tail.len() > 64 && title.pop().is_some() {}
    format!("{head}{title}{tail}")
}

fn encode_setting_token(s: &str, max_chars: usize) -> String {
    let cleaned: String = s
        .replace(['|', '\n', '\r', '\t'], " ")
        .trim()
        .replace(' ', "~")
        .chars()
        .take(max_chars)
        .collect();
    if cleaned.is_empty() {
        "-".into()
    } else {
        cleaned
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct StagedOffer {
    pub offer_id: String,
    /// Normalized offer kind for Home: `"app"` or `"os"`.
    pub kind: String,
    /// Raw protocol kind (`"app"`, `"os"`, `"os_overlay"`, `"os_full"`).
    pub raw_kind: String,
    pub target_name: String,
    pub title: String,
    pub summary: String,
    pub mac_name: String,
    /// `"building"`, `"ready"`, `"installing"` or `"failed"`; of a whole system also `"approving"`,
    /// `"verifying"`, `"restart_ready"`, `"trying"`, `"rolled_back"`, `"went_back"` and
    /// `"unreachable"` (os_install.rs).
    pub state: String,
    pub pct: u8,
    pub base_version: Option<u32>,
    pub local_seq: Option<u64>,
    pub requires_restart: bool,
    /// The owner asked for it on this phone.
    pub accepted: bool,
    /// Home may offer to try a whole system first: the Mac says the build knows how, and this phone does.
    pub can_try: bool,
    /// The owner asked for that.
    pub as_try: bool,
}

impl StagedOffer {
    pub(crate) fn from_json(v: &Value, default_mac: &str) -> Option<Self> {
        let offer_id = v["offer_id"].as_str().unwrap_or("").trim().to_string();
        if offer_id.is_empty() {
            return None;
        }
        // (`raw_kind`: our own file's, see `to_json`; the Mac has only "kind")
        let raw_kind = v["raw_kind"].as_str().or(v["kind"].as_str()).unwrap_or("app").trim().to_string();
        let kind = match raw_kind.as_str() {
            "os" | "os_overlay" | "os_full" => "os".to_string(),
            _ => "app".to_string(),
        };
        let target_name = v["target_name"].as_str().unwrap_or("").trim().to_string();
        let title = v["title"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .unwrap_or_else(|| if !target_name.is_empty() { target_name.clone() } else if kind == "os" { "Personal OS build".into() } else { "New app".into() });
        let summary = v["summary"].as_str().unwrap_or("").trim().to_string();
        let mac_name = v["mac_name"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(default_mac)
            .to_string();
        let state = match v["state"].as_str().unwrap_or("ready") {
            s @ ("building" | "installing" | "failed") => s.to_string(),
            s @ ("approving" | "verifying" | "restart_ready" | "trying" | "rolled_back" | "went_back") if raw_kind == "os_full" => s.to_string(),
            _ => "ready".to_string(),
        };
        let pct = v["pct"].as_u64().unwrap_or(0).min(100) as u8;
        let base_version = v["base_version"].as_u64().and_then(|n| u32::try_from(n).ok());
        let local_seq = v["local_seq"].as_u64();
        let requires_restart = v["requires_restart"]
            .as_bool()
            .unwrap_or_else(|| raw_kind == "os_full");
        Some(Self {
            offer_id,
            kind,
            raw_kind,
            target_name,
            title,
            summary,
            mac_name,
            state,
            pct,
            base_version,
            local_seq,
            requires_restart,
            accepted: v["accepted"] == true,
            // (the Mac's 1, or our own file's)
            can_try: v["can_try"] == 1 || v["can_try"] == true,
            as_try: v["try"] == true,
        })
    }

    pub(crate) fn to_json(&self) -> Value {
        json!({
            "offer_id": self.offer_id,
            "kind": self.kind,
            "raw_kind": self.raw_kind,
            "target_name": self.target_name,
            "title": self.title,
            "summary": self.summary,
            "mac_name": self.mac_name,
            "state": self.state,
            "pct": self.pct,
            "base_version": self.base_version,
            "local_seq": self.local_seq,
            "requires_restart": self.requires_restart,
            "accepted": self.accepted,
            "can_try": self.can_try,
            "try": self.as_try,
        })
    }

    /// The phone was back in the system from before: the new one did not start, or was only tried.
    pub(crate) fn went_back(&self) -> bool {
        matches!(self.state.as_str(), "rolled_back" | "went_back")
    }

    /// `accept_offer`, with whether it is only to be tried.
    fn saying_try(&self, mut accept: Value) -> Value {
        if self.as_try {
            accept["try"] = json!(1);
        }
        accept
    }

    /// True when an incoming app install (`install` / `install_end`) is this staged app offer's: by its `offer_id`, or
    /// the name it installs as. Only an offer without one goes by its title: another app can be installed (a build of
    /// the Mac's) while this one waits, and two apps can have one title.
    pub(crate) fn matches_app_install(&self, name: &str, title: &str, request: Option<&str>) -> bool {
        self.kind == "app"
            && ((!self.offer_id.is_empty() && request == Some(self.offer_id.as_str()))
                || if self.target_name.is_empty() {
                    !self.title.is_empty() && self.title.eq_ignore_ascii_case(title)
                } else {
                    self.target_name.eq_ignore_ascii_case(name)
                })
    }

    /// Compact ephemeral setting value `KIND|STATE|PCT|TITLE` (whitespace-free).
    pub(crate) fn compact_setting(&self) -> String {
        setting_value(&format!("{}|{}|{}|", self.kind, self.state, self.pct.min(100)), &self.title, "")
    }

    pub(crate) fn load_persisted() -> Option<Self> {
        let raw = std::fs::read_to_string(OFFER_DATA_PATH).ok()?;
        let v: Value = serde_json::from_str(&raw).ok()?;
        Self::from_json(&v, "Your Mac")
    }

    pub(crate) fn persist(&self) {
        let body = self.to_json().to_string();
        let _ = std::fs::write(OFFER_DATA_PATH, &body);
        let _ = std::fs::write(OFFER_TMP_PATH, &body);
    }

    pub(crate) fn persist_tmp(&self) {
        let _ = std::fs::write(OFFER_TMP_PATH, self.to_json().to_string());
    }

    pub(crate) fn clear_files() {
        let _ = std::fs::remove_file(OFFER_DATA_PATH);
        let _ = std::fs::remove_file(OFFER_TMP_PATH);
    }
}

fn persist_custom_os(
    mac_name: &str,
    title: &str,
    summary: &str,
    raw_kind: &str,
    target_name: &str,
    base_version: Option<u32>,
    local_seq: Option<u64>,
) {
    let payload = json!({
        "mac_name": mac_name,
        "title": title,
        "summary": summary,
        "kind": raw_kind,
        "target_name": target_name,
        "base_version": base_version,
        "local_seq": local_seq,
    });
    let _ = std::fs::write(CUSTOM_OS_DATA_PATH, payload.to_string());
}

/// What an `offer_status` says in words: the Mac puts a failure in "error", progress in "message".
fn said(v: &Value) -> Option<String> {
    ["message", "error"].iter().filter_map(|k| v[*k].as_str()).map(str::trim).find(|s| !s.is_empty()).map(String::from)
}

/// The `agent.custom_os` value, `MAC|TITLE`, for a build's record (its mac_name and title), or
/// with `|SLOT` as its `tail` for a whole system in that boot slot (`Agent::os_label`).
fn custom_os_value(raw: &str, tail: &str) -> Option<String> {
    let v: Value = serde_json::from_str(raw).ok()?;
    let mac = v["mac_name"].as_str().unwrap_or("Your Mac");
    let title = v["title"].as_str().unwrap_or("Personal build");
    let mut mac = encode_setting_token(mac, 32);
    while mac.len() > 32 {
        mac.pop();
    }
    Some(setting_value(&format!("{mac}|"), title, tail))
}

/// The runtime's answer about the Mac's apps; its one refusal the owner can do something about, in words.
fn in_words(answer: &str) -> String {
    if answer == "error trying a system" { format!("error {}", os_install::TRYING) } else { answer.into() }
}

/// Does `overlay status` name an app of the Mac's that runs in place of the image's
/// (`active=none`, or `active=home:7,...`)?
fn overlay_active(status: &str) -> bool {
    violet::fields(status).get("active").is_some_and(|v| v != "none")
}

/// What Display is told of the agent's island and liquid (runtime/open/trusted_ui.rs
/// `island_word`): the island's version (agentIsle) with the edge or the two voices, none with a
/// figure; a tone; whether the agent thinks; its form. "word|rrggbb|1|edge".
///
/// The tone is the agent's page's own ground (`faceplate::page_ground`). Round 31 took the
/// island out of the band (Display's NO_ISLAND), and Display uses this tone for one thing: the
/// liquid's black gives way to it as the agent's screen pours out (and back as it runs in),
/// "the tone of the agent's screen" (status_band.rs `Droplet::colour`). It was the island's
/// `raised` tone, a light stone on the light phone: the pour turned the screen light grey and
/// then faded to the dark page over about 220 ms, the lip and the closing blanked the dark page
/// to light grey (round 4: "the screen flashes and glitches as if it were broken").
fn island_word(thinking: bool, paired: bool) -> String {
    let look = violet::faceplate::look();
    let form = look.settings.get("agentForm");
    let style = if matches!(form, "edge" | "voices") { look.settings.get("agentIsle") } else { "" };
    let tone = faceplate::page_ground(paired);
    format!("{style}|{:06x}|{}|{form}", tone & 0x00ff_ffff, thinking as u8)
}

