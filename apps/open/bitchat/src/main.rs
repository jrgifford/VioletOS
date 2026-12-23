//! bitchat for VioletOS: public chat with nearby phones running bitchat
//! (iOS and Android), over Bluetooth LE with no internet in between.
//!
//! The phone advertises the bitchat service and serves its characteristic
//! (ble.rs); peers connect, subscribe and exchange signed packets (proto.rs).
//! Only the public "mesh" channel is supported: no private messages yet, and
//! no relaying (this phone is a leaf of the mesh).
//!
//! (9 Dec) In Studio, the phone's design, it is Messages (studio.rs, after faceplate
//! os/apps/messages.js): the phones near as the page's figure, the public channel as bubbles,
//! the system's keyboard; the classic look keeps the page it had.
mod ble;
mod keyboard;
mod proto;
mod studio;

use std::collections::{HashMap, VecDeque};
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use keyboard::{Key, Keyboard};
use violet::device::{TOUCH_DOWN, TOUCH_MOVE, TOUCH_UP};
use violet::faceplate::{self as fp, tokens::gesture, Typography};
use violet::{colors::*, mix, rgb, Canvas, Fonts, Rect, Screen, W};

const SAVED: &str = "/data/bitchat";
/// Signed text must stay under iOS's compression threshold (proto::COMPRESS_FROM).
const MAX_TEXT: usize = 99;
const ANNOUNCE_EVERY: Duration = Duration::from_secs(12);
const GREEN: violet::Color = rgb(0x5c, 0xd6, 0x8a);

enum Input {
    Touch(violet::Event),
    Focus,
    /// One H4 packet from the controller.
    Hci(Vec<u8>),
    /// The controller is off (or went off).
    HciDown,
    /// The difference between the network's clock and ours, in milliseconds.
    Clock(i64),
}

struct Peer {
    nickname: String,
    signing_key: [u8; 32],
    seen: Instant,
}

struct Line {
    from: String,
    text: String,
    mine: bool,
    /// When it was said (seconds since 1970, on the network's clock).
    at: i64,
}

/// A finger on Messages in Studio: where it came down, what it is on, whether it has moved
/// past the slop and whether it scrolls the page.
#[derive(Clone, Copy, Debug)]
struct Finger {
    x: f32,
    y: f32,
    hit: studio::Hit,
    on_keys: bool,
    moved: bool,
    scrolling: bool,
}

struct App {
    host: ble::Host,
    me: Option<proto::Identity>,
    nickname: String,
    peers: HashMap<[u8; 8], Peer>,
    lines: Vec<Line>,
    seen: VecDeque<String>,
    assembler: proto::Assembler,
    /// Milliseconds to add to the local clock; set from HTTPS or a peer.
    offset: i64,
    clock_known: bool,
    down: bool,
    typing: bool,
    text: String,
    keyboard: Keyboard,
    pressed: Option<Hit>,
    last_announce: Instant,
    entropy: Vec<u8>,
    status: String,
    /// Addresses heard advertising bitchat.
    nearby: Vec<([u8; 6], i8)>,
    /// Studio (the design in use): Messages with the system's keyboard and a page that scrolls.
    studio: bool,
    keys: keyboard::SystemKeyboard,
    /// The system's keyboard has been brought up once (until then it is not drawn or measured).
    keys_shown: bool,
    flow: fp::scroll::Scroller,
    /// The page stands at its end and stays there as words come.
    pinned: bool,
    finger: Option<Finger>,
    send_down: bool,
    laid: studio::Laid,
    /// Which lines, how many near and which quiet line `laid` was laid out for.
    laid_for: Option<(usize, usize, Option<String>)>,
    /// The city whose clock writes the times (the shared setting time.city).
    city: usize,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Hit {
    Home,
    Composer,
    Send,
}

const COMPOSER: Rect = Rect::new(28, 1520, 552, 1584);
const SEND: Rect = Rect::new(568, 1520, 692, 1584);
const TYPING_COMPOSER: Rect = Rect::new(28, 950, 552, 1014);
const TYPING_SEND: Rect = Rect::new(568, 950, 692, 1014);

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

impl App {
    fn new(studio: bool, city: usize) -> Self {
        Self {
            host: ble::Host::new("VioletOS"),
            me: None,
            nickname: String::new(),
            peers: HashMap::new(),
            lines: Vec::new(),
            seen: VecDeque::new(),
            assembler: proto::Assembler::default(),
            offset: 0,
            clock_known: false,
            down: false,
            typing: false,
            text: String::new(),
            keyboard: Keyboard::default(),
            pressed: None,
            last_announce: Instant::now(),
            entropy: Vec::new(),
            status: String::new(),
            nearby: Vec::new(),
            studio,
            keys: keyboard::SystemKeyboard::with_action("send"),
            keys_shown: false,
            flow: fp::scroll::Scroller::new(1.0, 0.0),
            pinned: true,
            finger: None,
            send_down: false,
            laid: studio::Laid::default(),
            laid_for: None,
            city,
        }
    }

    fn clock(&self) -> u64 {
        (now_ms() as i64 + self.offset) as u64
    }
    fn seconds(&self) -> i64 {
        (self.clock() / 1000) as i64
    }

    fn composer(&self) -> (Rect, Rect) {
        if self.typing { (TYPING_COMPOSER, TYPING_SEND) } else { (COMPOSER, SEND) }
    }
    fn hit(&self, x: i32, y: i32) -> Option<Hit> {
        let (c, s) = self.composer();
        if violet::HOME_BOX.contains(x, y) {
            Some(Hit::Home)
        } else if s.contains(x, y) {
            Some(Hit::Send)
        } else if c.contains(x, y) {
            Some(Hit::Composer)
        } else {
            None
        }
    }

    /// Handles what the BLE host reported and keeps announcing.
    fn service(&mut self) {
        // Random bytes from the controller (LE Rand) seed the address and keys.
        let results: Vec<_> = self.host.results.drain(..).collect();
        for (op, status, ret) in results {
            if op == 0x2018 && status == 0 && self.me.is_none() {
                self.entropy.extend_from_slice(&ret);
                if self.entropy.len() >= 16 {
                    self.begin();
                }
            }
        }
        if let Some(f) = self.host.failure.take() {
            println!("bitchat: {f}");
            self.status = format!("Bluetooth error: {f}");
        }
        while let Some(e) = self.host.events.pop_front() {
            match e {
                ble::Event::Connected(h) => println!("bitchat: link {h:#x} connected"),
                ble::Event::Disconnected(h) => println!("bitchat: link {h:#x} closed"),
                ble::Event::Subscribed(h) => {
                    println!("bitchat: link {h:#x} subscribed");
                    self.announce_to(Some(h));
                }
                ble::Event::Data(h, bytes) => self.packet(h, &bytes),
                ble::Event::Seen(a, kind, rssi) => {
                    if !self.nearby.iter().any(|x| x.0 == a) {
                        println!("bitchat: a bitchat device {} ({kind}) at {rssi} dBm", proto::hex(&a));
                        self.nearby.push((a, rssi));
                    }
                }
            }
        }
        if self.me.is_some() && self.last_announce.elapsed() >= ANNOUNCE_EVERY {
            self.announce_to(None);
        }
        self.peers.retain(|_, p| p.seen.elapsed() < Duration::from_secs(90));
    }

    fn begin(&mut self) {
        let mut seed = self.entropy.clone();
        let mut more = [0u8; 32];
        if let Ok(mut f) = File::open("/dev/urandom") {
            let _ = f.read_exact(&mut more);
        }
        seed.extend_from_slice(&more);
        seed.extend_from_slice(&now_ms().to_le_bytes());
        let d = |tag: &[u8]| -> [u8; 32] {
            let mut ctx = ring::digest::Context::new(&ring::digest::SHA256);
            ctx.update(tag);
            ctx.update(&seed);
            ctx.finish().as_ref().try_into().unwrap()
        };
        let address: [u8; 6] = d(b"address")[..6].try_into().unwrap();
        let (signing, noise, nickname) = load().unwrap_or_else(|| {
            let (s, n) = (d(b"signing"), d(b"noise"));
            let nick = format!("violet{}", &proto::hex(&d(b"nick")[..2]));
            store(&s, &n, &nick);
            (s, n, nick)
        });
        let me = proto::Identity::new(&signing, &noise);
        println!("bitchat: I am {} ({})", nickname, proto::hex(&me.id));
        self.me = Some(me);
        self.nickname = nickname;
        self.host.advertise(address);
    }

    fn announce_to(&mut self, link: Option<u16>) {
        let Some(me) = &self.me else { return };
        let p = me.announce(&self.nickname, self.clock());
        self.last_announce = Instant::now();
        self.send(&p, link);
    }

    /// Sends a packet to one link, or to every subscribed link.
    fn send(&mut self, p: &proto::Packet, only: Option<u16>) {
        let frame = p.encode();
        for (h, limit) in self.host.subscribed() {
            if only.is_some_and(|o| o != h) {
                continue;
            }
            if frame.len() <= limit {
                self.host.notify(h, &frame);
            } else {
                let mut id = [0u8; 8];
                id.copy_from_slice(&ring::digest::digest(&ring::digest::SHA256, &frame).as_ref()[..8]);
                for f in proto::fragments(p, &frame, limit, id) {
                    self.host.notify(h, &f.encode());
                }
            }
        }
    }

    fn packet(&mut self, link: u16, bytes: &[u8]) {
        let Some(p) = proto::decode(bytes) else {
            println!("bitchat: {} bytes from {link:#x} that are not a packet", bytes.len());
            return;
        };
        let Some(me) = &self.me else { return };
        if p.sender == me.id {
            return;
        }
        // The first peer's clock sets ours if the network could not.
        if !self.clock_known && matches!(p.kind, proto::ANNOUNCE | proto::MESSAGE) {
            self.offset = p.timestamp as i64 - now_ms() as i64;
            self.clock_known = true;
            println!("bitchat: clock set from a peer (offset {} ms)", self.offset);
        }
        if p.kind == proto::FRAGMENT {
            if let Some(f) = proto::Fragment::decode(&p.payload) {
                if let Some(whole) = self.assembler.add(p.sender, f) {
                    self.handle(link, whole);
                }
            }
            return;
        }
        self.handle(link, p);
    }

    fn handle(&mut self, link: u16, p: proto::Packet) {
        let digest = ring::digest::digest(&ring::digest::SHA256, &p.payload);
        let key = format!("{}-{}-{}-{}", proto::hex(&p.sender), p.timestamp, p.kind, proto::hex(&digest.as_ref()[..4]));
        if self.seen.contains(&key) {
            return;
        }
        self.seen.push_back(key);
        if self.seen.len() > 1000 {
            self.seen.pop_front();
        }
        let from = proto::hex(&p.sender);
        match p.kind {
            proto::ANNOUNCE => {
                let Some(a) = p.content().and_then(|c| proto::Announce::decode(&c)) else { return };
                if proto::peer_id(&a.noise_key) != p.sender || !p.verify(&a.signing_key) {
                    println!("bitchat: announce from {from} does not check out");
                    return;
                }
                let new = !self.peers.contains_key(&p.sender);
                if let Some(old) = self.peers.get(&p.sender) {
                    if old.signing_key != a.signing_key {
                        println!("bitchat: {from} changed its signing key; ignored");
                        return;
                    }
                }
                println!("bitchat: {} is {from}{}", a.nickname, if new { " (new)" } else { "" });
                if new {
                    let at = self.seconds();
                    self.lines.push(Line { from: String::new(), text: format!("{} joined", a.nickname), mine: false, at });
                }
                self.peers.insert(p.sender, Peer { nickname: a.nickname, signing_key: a.signing_key, seen: Instant::now() });
                if new {
                    self.announce_to(Some(link));
                }
            }
            proto::MESSAGE if p.recipient.map_or(true, |r| r == proto::BROADCAST) => {
                let Some(peer) = self.peers.get_mut(&p.sender) else {
                    println!("bitchat: message from {from}, who has not announced");
                    return;
                };
                if !p.verify(&peer.signing_key) {
                    println!("bitchat: message from {from} has a bad signature");
                    return;
                }
                peer.seen = Instant::now();
                let text = String::from_utf8_lossy(&p.content().unwrap_or_default()).into_owned();
                println!("bitchat: <{}> {}", peer.nickname, text);
                let from = peer.nickname.clone();
                let at = self.seconds();
                self.lines.push(Line { from, text, mine: false, at });
            }
            proto::LEAVE => {
                if let Some(peer) = self.peers.get(&p.sender) {
                    if p.verify(&peer.signing_key) {
                        let name = peer.nickname.clone();
                        self.peers.remove(&p.sender);
                        let at = self.seconds();
                        self.lines.push(Line { from: String::new(), text: format!("{name} left"), mine: false, at });
                    }
                }
            }
            proto::REQUEST_SYNC | proto::NOISE_HANDSHAKE | proto::NOISE_ENCRYPTED => {}
            k => println!("bitchat: ignoring packet type {k:#04x} from {from}"),
        }
    }

    fn say(&mut self) {
        let text = self.text.trim().to_string();
        if text.is_empty() {
            return;
        }
        let Some(me) = &self.me else { return };
        let p = me.message(&text, self.clock());
        self.send(&p, None);
        println!("bitchat: <{}> {}", self.nickname, text);
        let at = self.seconds();
        self.lines.push(Line { from: self.nickname.clone(), text, mine: true, at });
        self.text.clear();
        // what you said is seen: the page goes to its end
        self.pinned = true;
    }

    /// A Bluetooth keyboard: characters into the message, Backspace, and Enter sends.
    fn hardware(&mut self, e: &violet::Event) -> bool {
        if self.studio && self.typing {
            if let Some(key) = violet::keyboard::from_event(e) {
                return self.apply(vec![key]);
            }
            return false;
        }
        use violet::device::{KEY_BACKSPACE, KEY_ENTER, TEXT};
        match (e.kind, e.code) {
            (TEXT, _) => {
                if let Some(c) = char::from_u32(e.value as u32).filter(|c| !c.is_control()) {
                    if self.text.len() + c.len_utf8() <= MAX_TEXT {
                        self.text.push(c);
                    }
                }
            }
            (_, KEY_BACKSPACE) => {
                self.text.pop();
            }
            (_, KEY_ENTER) if !self.text.is_empty() => self.say(),
            _ => return false,
        }
        true
    }

    fn touch_classic(&mut self, kind: u16, x: i32, y: i32) -> bool {
        match kind {
            TOUCH_DOWN => {
                if self.typing {
                    if let Some(k) = self.keyboard.key_at(x, y) {
                        self.keyboard.pressed = Some(k);
                        return true;
                    }
                }
                self.pressed = self.hit(x, y);
            }
            TOUCH_MOVE => {
                if self.keyboard.pressed.is_some() {
                    self.keyboard.pressed = self.keyboard.key_at(x, y);
                }
            }
            TOUCH_UP => {
                if let Some(k) = self.keyboard.pressed.take() {
                    self.keyboard.press(k, &mut self.text, MAX_TEXT);
                    return true;
                }
                match self.pressed.take() {
                    Some(Hit::Home) => violet::home(),
                    Some(Hit::Composer) => self.typing = !self.typing,
                    Some(Hit::Send) => {
                        self.say();
                        self.typing = false;
                    }
                    None => self.typing = false,
                }
            }
            _ => return false,
        }
        true
    }

    // ---------------------------------------------------------------- Studio (Messages)

    /// Where the room for the page and its foot ends: the bottom edge, or the keyboard's top
    /// while it is up (it rises and falls on the system's one movement).
    fn floor(&self) -> f32 {
        if self.keys_shown {
            800.0 - violet::keyboard::HEIGHT * self.keys.up()
        } else {
            800.0
        }
    }

    /// The line where the conversation would be when nothing is said: why, or nobody near.
    fn quiet(&self) -> Option<String> {
        Some(if self.down {
            "Bluetooth is off. It starts with Wi-Fi: join a network.".to_string()
        } else if !self.status.is_empty() {
            self.status.clone()
        } else if !self.host.ready {
            "Starting Bluetooth…".to_string()
        } else if self.peers.is_empty() {
            studio::NOBODY.to_string()
        } else {
            return None;
        })
    }

    /// Lay the conversation out again when what is said or who is near has changed, and keep
    /// the page at its end while it stands there.
    fn relayout(&mut self, t: &Typography) {
        let quiet = self.quiet();
        let key = Some((self.lines.len(), self.peers.len(), quiet.clone()));
        if key != self.laid_for {
            let city = self.city;
            let clock = move |at: i64| match violet::time::local(violet::time::zone(city), at) {
                Some(l) => l.time(),
                None => String::new(),
            };
            // the public channel: what peers said and what you said (joins and leaves are not words)
            let said: Vec<studio::Said> = self.lines.iter().filter(|l| l.mine || !l.from.is_empty())
                .map(|l| studio::Said { who: if l.mine { "" } else { &l.from }, text: &l.text, mine: l.mine, at: l.at })
                .collect();
            self.laid = studio::lay(t, &said, quiet.as_deref(), &clock);
            self.laid_for = key;
        }
        let (view, most) = studio::room(&self.laid, self.floor());
        self.flow.resize(view, most);
        if self.pinned && !self.flow.tracking() && !self.flow.moving() {
            self.flow.set(most);
        }
    }

    fn can_send(&self) -> bool {
        self.host.ready && self.me.is_some() && !self.text.trim().is_empty()
    }

    /// Keys from the system's keyboard into the field; its return key sends.
    fn apply(&mut self, keys: Vec<violet::keyboard::Key>) -> bool {
        let mut any = false;
        for k in keys {
            any = true;
            if self.keys.emoji_search_input(k) { continue; }
            if k == violet::keyboard::Key::Go {
                if self.can_send() {
                    fp::feel::haptic("press");
                    self.say();
                }
            } else {
                self.keys.press(k, &mut self.text, MAX_TEXT);
            }
        }
        any
    }

    fn type_on(&mut self, on: bool) {
        if on == self.typing {
            return;
        }
        self.typing = on;
        if on {
            self.keys.show();
            self.keys_shown = true;
        } else {
            self.keys.hide();
        }
    }

    /// A touch on Messages: the keyboard's keys, the field, the send key, the page that scrolls.
    fn touch_studio(&mut self, e: &violet::Event) -> bool {
        let (x, y) = (e.x as f32 / fp::SCALE, e.y as f32 / fp::SCALE);
        let now = Instant::now();
        let stamp = fp::scroll::stamp(e.t_us, now);
        match e.kind {
            TOUCH_DOWN => {
                if self.typing && self.keys_shown && e.y >= violet::keyboard::TOP {
                    let keys = self.keys.touch(TOUCH_DOWN, e.x, e.y, &self.text);
                    self.apply(keys);
                    self.finger = Some(Finger { x, y, hit: studio::Hit::Page, on_keys: true, moved: false, scrolling: false });
                    return true;
                }
                let floor = self.floor();
                let hit = studio::hit(x, y, floor);
                let (view, most) = studio::room(&self.laid, floor);
                self.flow.resize(view, most);
                // a page still moving is caught where it is; that touch presses nothing
                let caught = hit == studio::Hit::Page && self.flow.down(y, stamp, now);
                self.send_down = hit == studio::Hit::Send && self.can_send();
                self.finger = Some(Finger { x, y, hit, on_keys: false, moved: caught, scrolling: false });
            }
            TOUCH_MOVE => {
                let Some(mut f) = self.finger else { return false };
                if f.on_keys {
                    let keys = self.keys.touch(TOUCH_MOVE, e.x, e.y, &self.text);
                    self.apply(keys);
                    return true;
                }
                if !f.moved && (x - f.x).hypot(y - f.y) > gesture::SLOP {
                    f.moved = true;
                    self.send_down = false;
                }
                if f.moved && f.hit == studio::Hit::Page {
                    f.scrolling = true;
                    self.pinned = false;
                    self.flow.moved(y, stamp);
                }
                self.finger = Some(f);
            }
            TOUCH_UP => {
                let Some(f) = self.finger.take() else { return false };
                self.send_down = false;
                if f.on_keys {
                    let keys = self.keys.touch(TOUCH_UP, e.x, e.y, &self.text);
                    self.apply(keys);
                    return true;
                }
                if f.scrolling {
                    self.flow.up(stamp, now);
                } else if !f.moved {
                    match f.hit {
                        studio::Hit::Field => self.type_on(true),
                        studio::Hit::Send if self.can_send() => {
                            fp::feel::haptic("press");
                            self.say();
                        }
                        studio::Hit::Send => self.type_on(true),
                        studio::Hit::Page => self.type_on(false),
                    }
                }
            }
            _ => return false,
        }
        true
    }

    /// Whether anything of Messages moves this frame.
    fn moving(&self) -> bool {
        self.studio && (self.keys.moving() || self.flow.moving())
    }

    /// One frame of what moves: the keyboard, a page let go.
    fn advance(&mut self) {
        if self.keys.moving() {
            self.keys.advance(violet::frame::time());
        }
        if self.flow.moving() && self.finger.is_none() {
            self.flow.step(Instant::now());
            let (_, most) = studio::room(&self.laid, self.floor());
            if !self.flow.moving() {
                self.pinned = self.flow.offset() >= most - 0.5;
            }
        } else if self.finger.is_none() && !self.flow.moving() {
            let (_, most) = studio::room(&self.laid, self.floor());
            if !self.pinned && self.flow.offset() >= most - 0.5 {
                self.pinned = true;
            }
        }
    }

    fn draw(&mut self, c: &mut Canvas, f: &Fonts, t: &Typography) {
        if !self.studio {
            return self.draw_classic(c, f);
        }
        self.relayout(t);
        let page = studio::Page {
            near: self.peers.len(),
            laid: &self.laid,
            scroll: self.flow.offset(),
            floor: self.floor(),
            text: &self.text,
            typing: self.typing,
            can_send: self.can_send(),
            send_down: self.send_down,
        };
        studio::draw(c, t, &page);
        if self.keys_shown && self.keys.in_view() {
            self.keys.draw(c, f);
        }
    }

    fn draw_classic(&self, c: &mut Canvas, f: &Fonts) {
        c.fill(c.bounds(), BACKGROUND);
        violet::header(c, f, "bitchat");
        let small = f.regular(26.0);
        let status = if self.down {
            "Bluetooth is off. It starts with Wi-Fi: join a network.".to_string()
        } else if !self.status.is_empty() {
            self.status.clone()
        } else if !self.host.ready {
            "Starting Bluetooth…".to_string()
        } else {
            let n = self.peers.len();
            format!(
                "{} · {} {} nearby{}",
                self.nickname,
                n,
                if n == 1 { "person" } else { "people" },
                if self.clock_known { "" } else { " · clock not set" }
            )
        };
        let dot = if self.down || !self.host.ready { MUTED } else if self.peers.is_empty() { ACCENT } else { GREEN };
        c.circle(48.0, 236.0, 9.0, dot);
        small.draw(c, &small.fit(&status, 620), 68, 246, MUTED);
        let names: Vec<&str> = self.peers.values().map(|p| p.nickname.as_str()).collect();
        if !names.is_empty() {
            small.draw(c, &small.fit(&format!("#mesh: {}", names.join(", ")), 650), 40, 290, INK);
        }
        // Messages, newest at the bottom, wrapped to the width.
        let (composer, send) = self.composer();
        let bottom = composer.y0 - 24;
        let face = f.regular(32.0);
        let bold = f.bold(32.0);
        let mut rows: Vec<(String, String, violet::Color)> = Vec::new();
        for l in &self.lines {
            let (who, ink) = if l.from.is_empty() {
                (String::new(), MUTED)
            } else {
                (format!("<{}> ", l.from), if l.mine { ACCENT } else { GREEN })
            };
            let mut first = true;
            let mut line = String::new();
            let indent = bold.width(&who);
            for word in l.text.split(' ') {
                let room = 650 - if first { indent } else { 0 };
                let tried = if line.is_empty() { word.to_string() } else { format!("{line} {word}") };
                if face.width(&tried) > room && !line.is_empty() {
                    rows.push((if first { who.clone() } else { String::new() }, std::mem::take(&mut line), ink));
                    first = false;
                    line = word.to_string();
                } else {
                    line = tried;
                }
            }
            rows.push((if first { who } else { String::new() }, line, ink));
        }
        let mut y = bottom;
        c.set_clip(Rect::new(0, 320, W as i32, bottom + 8));
        for (who, text, ink) in rows.iter().rev() {
            if y < 330 {
                break;
            }
            let x = if who.is_empty() { 40 } else { 40 + bold.draw(c, who, 40, y, *ink) - 40 };
            face.draw(c, text, x, y, if ink == &MUTED { MUTED } else { INK });
            y -= 44;
        }
        c.reset_clip();
        if self.lines.is_empty() {
            let hint = if self.peers.is_empty() {
                "Open bitchat on a phone nearby."
            } else {
                "Say hello to the mesh."
            };
            f.regular(30.0).centered(c, hint, 0, W as i32, 760, MUTED);
        }
        // The composer.
        let lit = |h: Hit| self.pressed == Some(h);
        c.round_rect(composer, 22.0, if lit(Hit::Composer) { mix(PANEL, INK, 0.2) } else { PANEL });
        let shown = if self.text.is_empty() && !self.typing { "Message #mesh".to_string() } else { format!("{}{}", self.text, if self.typing { "|" } else { "" }) };
        let ink = if self.text.is_empty() && !self.typing { MUTED } else { INK };
        let tf = f.regular(30.0);
        let fitted = if tf.width(&shown) > composer.width() - 40 {
            // Show the end of a long message.
            let chars: Vec<char> = shown.chars().collect();
            let mut k = 0;
            while k < chars.len() && tf.width(&chars[k..].iter().collect::<String>()) > composer.width() - 40 {
                k += 1;
            }
            chars[k..].iter().collect()
        } else {
            shown
        };
        tf.draw(c, &fitted, composer.x0 + 20, composer.y0 + 43, ink);
        let can_send = self.host.ready && !self.text.trim().is_empty() && self.me.is_some();
        violet::button(c, &f.medium(28.0), send, "Send", if lit(Hit::Send) || can_send { ACCENT } else { PANEL }, if can_send { BACKGROUND } else { MUTED });
        if self.typing {
            small.draw(c, &format!("{}/{MAX_TEXT}", self.text.len()), 40, composer.y1 + 18, MUTED);
            self.keyboard.draw(c, f);
        }
    }
}

fn load() -> Option<([u8; 32], [u8; 32], String)> {
    let text = std::fs::read_to_string(SAVED).ok()?;
    let mut w = text.split_whitespace();
    let mut key = || -> Option<[u8; 32]> {
        let h = w.next()?;
        let v: Vec<u8> = (0..h.len()).step_by(2).filter_map(|i| u8::from_str_radix(h.get(i..i + 2)?, 16).ok()).collect();
        v.try_into().ok()
    };
    let (s, n) = (key()?, key()?);
    let nick = w.next()?.to_string();
    Some((s, n, nick))
}
fn store(s: &[u8; 32], n: &[u8; 32], nick: &str) {
    if let Err(e) = std::fs::write(SAVED, format!("{} {} {}\n", proto::hex(s), proto::hex(n), nick)) {
        println!("bitchat: could not save the identity: {e}");
    }
}

/// The network's time, from an HTTPS server's Date header ("Wed, 25 Nov 2026 18:04:05 GMT").
fn network_clock() -> Option<i64> {
    let before = now_ms();
    let r = violet::http::get("https://www.google.com/generate_204", &[]).ok()?;
    let date = r.header("date")?;
    let p: Vec<&str> = date.split_whitespace().collect();
    let (day, month, year, time) = (p.get(1)?.parse::<i64>().ok()?, *p.get(2)?, p.get(3)?.parse::<i64>().ok()?, p.get(4)?);
    let month = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"].iter().position(|m| *m == month)? as i64 + 1;
    let t: Vec<i64> = time.split(':').filter_map(|x| x.parse().ok()).collect();
    if t.len() != 3 {
        return None;
    }
    // Days from the civil date (Howard Hinnant's algorithm).
    let (y, m) = if month <= 2 { (year - 1, month + 9) } else { (year, month - 3) };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * m + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    let secs = days * 86400 + t[0] * 3600 + t[1] * 60 + t[2];
    // The server's second began somewhere in the request: take its middle.
    let local = (before + now_ms()) / 2;
    Some(secs * 1000 + 500 - local as i64)
}

/// (Mac host only) A conversation to draw instead of the radio's: `peer<TAB>name` and
/// `said<TAB>who (me for yours)<TAB>seconds since 1970<TAB>words`, one a line
/// (tools/faceplate_scenes_messages_owner.py draws the design's owner-messages with it).
fn fixture(app: &mut App, text: &str) {
    for (i, line) in text.lines().enumerate() {
        let f: Vec<&str> = line.splitn(4, '\t').collect();
        match f.as_slice() {
            ["peer", name] => {
                let mut id = [0u8; 8];
                id[0] = i as u8;
                app.peers.insert(id, Peer { nickname: name.to_string(), signing_key: [0; 32], seen: Instant::now() });
            }
            ["said", who, at, words] => {
                let mine = *who == "me";
                let from = if mine { app.nickname.clone() } else { who.to_string() };
                app.lines.push(Line { from, text: words.to_string(), mine, at: at.parse().unwrap_or(0) });
            }
            _ => {}
        }
    }
    app.host.ready = true;
}

fn main() {
    let mut screen = Screen::open().expect("no screen");
    let fonts = Fonts::load();
    let type_ = Typography::load();
    let mut c = screen.canvas();
    let (tx, rx) = mpsc::channel();
    let fixed = std::env::var("VIOLET_BITCHAT_FIXTURE").ok().and_then(|p| std::fs::read_to_string(p).ok());

    let touches = violet::events().expect("no events");
    let t = tx.clone();
    std::thread::spawn(move || {
        while let Ok(e) = touches.recv() {
            let input = if e.focus_gained() { Input::Focus } else { Input::Touch(e) };
            if t.send(input).is_err() {
                return;
            }
        }
    });
    if fixed.is_none() {
        let t = tx.clone();
        std::thread::spawn(move || {
            for _ in 0..20 {
                if let Some(offset) = network_clock() {
                    let _ = t.send(Input::Clock(offset));
                    return;
                }
                std::thread::sleep(Duration::from_secs(15));
            }
        });
    }

    let hci = if fixed.is_some() {
        None
    } else {
        match OpenOptions::new().read(true).write(true).open("/dev/violet/hci") {
            Ok(f) => Some(std::sync::Arc::new(f)),
            Err(e) => {
                println!("bitchat: no Bluetooth controller: {e}");
                return;
            }
        }
    };
    if let Some(hci) = &hci {
        let reader = hci.clone();
        let t = tx.clone();
        std::thread::spawn(move || {
            let mut buf = vec![0u8; 1100];
            let mut was_down = false;
            loop {
                match (&*reader).read(&mut buf) {
                    Ok(n) if n > 0 => {
                        was_down = false;
                        if t.send(Input::Hci(buf[..n].to_vec())).is_err() {
                            return;
                        }
                    }
                    _ => {
                        if !was_down && t.send(Input::HciDown).is_err() {
                            return;
                        }
                        was_down = true;
                        std::thread::sleep(Duration::from_millis(500));
                    }
                }
            }
        });
    }

    let mut app = App::new(fp::studio::on(), violet::sys("get time.city").trim().parse().unwrap_or(0));
    println!("bitchat: starting");
    if let Some(text) = &fixed {
        fixture(&mut app, text);
    } else {
        app.host.start();
    }
    let mut dirty = true;
    let mut retried = Instant::now();
    loop {
        // Everything the host wants to send, one packet per write.
        while let Some(p) = app.host.out.pop_front() {
            let Some(hci) = &hci else {
                app.host.out.clear();
                break;
            };
            if let Err(e) = (&**hci).write_all(&p) {
                if !app.down {
                    println!("bitchat: the controller is off ({e})");
                }
                app.down = true;
                app.host.out.clear();
                dirty = true;
                break;
            }
        }
        if dirty {
            app.draw(&mut c, &fonts, &type_);
            screen.show_all(&c);
            dirty = false;
        }
        // (in Studio a keyboard or a page on its way asks for frames; a key held asks for its repeat)
        let wait = if app.moving() {
            violet::frame::due()
        } else if let Some(at) = app.keys.next_tick().filter(|_| app.studio && app.typing) {
            at.saturating_duration_since(Instant::now())
        } else {
            Duration::from_secs(1)
        };
        let mut next = match rx.recv_timeout(wait) {
            Ok(i) => Some(i),
            Err(mpsc::RecvTimeoutError::Timeout) => None,
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        };
        let peers = app.peers.len();
        while let Some(input) = next {
            match input {
                Input::Touch(e) if e.kind == violet::device::TEXT || e.kind == violet::device::KEY_DOWN => dirty |= app.hardware(&e),
                Input::Touch(e) if e.kind == violet::device::LIFECYCLE && e.value == violet::device::FOCUS_LOST => {
                    app.keys.cancel_emoji_touch();
                    app.finger = None;
                }
                Input::Touch(e) if app.studio => dirty |= app.touch_studio(&e),
                Input::Touch(e) => dirty |= app.touch_classic(e.kind, e.x, e.y),
                Input::Focus => {
                    // a setting of Design may have changed while another application was in front
                    fp::refresh();
                    app.studio = fp::studio::on();
                    app.laid_for = None;
                    dirty = true;
                }
                Input::Hci(p) => {
                    if app.down {
                        println!("bitchat: the controller is on");
                        app.down = false;
                    }
                    app.host.receive(&p);
                    dirty = true;
                }
                Input::HciDown => {
                    if !app.down {
                        println!("bitchat: the controller is off");
                    }
                    app.down = true;
                    dirty = true;
                }
                Input::Clock(offset) => {
                    println!("bitchat: clock set from the network (offset {offset} ms)");
                    app.offset = offset;
                    app.clock_known = true;
                    dirty = true;
                }
            }
            next = rx.try_recv().ok();
        }
        if app.studio {
            let (keys, redraw) = app.keys.tick();
            dirty |= app.apply(keys) | redraw;
            let moving = app.moving();
            app.advance();
            dirty |= moving;
        }
        if hci.is_some() && app.down && retried.elapsed() > Duration::from_secs(3) {
            // Start over now and then: Radio may have the chip running by now
            // (or it restarted the controller, which forgets everything).
            retried = Instant::now();
            app.host = ble::Host::new("VioletOS");
            app.me = None;
            app.entropy.clear();
            app.peers.clear();
            app.host.start();
        }
        if fixed.is_none() {
            app.service();
        }
        dirty |= app.peers.len() != peers;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use violet::device::{KEY_BACKSPACE, KEY_DOWN, KEY_ENTER, TEXT};
    use violet::keyboard::{Key as SystemKey, Page};

    #[test]
    fn hardware_emoji_search_cannot_edit_or_send_the_draft() {
        let mut app = App::new(true, 0);
        app.host.ready = true;
        app.me = Some(proto::Identity::new(&[1; 32], &[2; 32]));
        app.typing = true;
        app.text = "Draft❤️".into();
        app.keys.press(SystemKey::Page(Page::Emoji), &mut app.text, MAX_TEXT);
        let (x, y) = (fp::px(24.0), violet::keyboard::TOP + fp::px(24.0));
        app.keys.touch(TOUCH_DOWN, x, y, &app.text);
        app.keys.touch(TOUCH_UP, x, y, &app.text);

        let event = |kind, code, value| violet::Event { t_us: 0, kind, code, x: 0, y: 0, value };
        for ch in "heart".chars() {
            assert!(app.hardware(&event(TEXT, 0, ch as i32)));
        }
        assert!(app.hardware(&event(KEY_DOWN, KEY_BACKSPACE, 0)));
        assert!(app.hardware(&event(KEY_DOWN, KEY_ENTER, 0)));
        assert_eq!(app.text, "Draft❤️");
        assert!(app.lines.is_empty());

        assert!(app.hardware(&event(KEY_DOWN, KEY_BACKSPACE, 0)));
        assert_eq!(app.text, "Draft");
    }
}
