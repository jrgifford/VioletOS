//! Pictures of the system's prompts as Display draws them (ui.rs `prompt`), Studio's and the
//! old look's, for a comparison by eye with the Faceplate reference (handoff/screens/owner-allow
//! and owner-pair). Not part of `make test-unit`:
//!
//!   rustc --edition=2021 --test -O --cfg band_over_app system/compositor/tests/prompts_png.rs -o build/tests/display/prompts
//!   build/tests/display/prompts --ignored          (writes build/tests/display/prompt-pictures/*.ppm)
//!
//! Under the prompt lies a stand-in for Studio's Home (white, its boxes #f0f0f0), the system
//! font is src/glyphs.h, and the touch targets the prompt is drawn with are checked to be the
//! ones its taps are judged by (trusted.rs `studio_rect`).
#![allow(dead_code, unused_imports)]

#[path = "../blit.rs"]
mod blit;
#[path = "../display.rs"]
mod display;
#[path = "../gate.rs"]
mod gate;
#[path = "../planes.rs"]
mod planes;
#[path = "../scene.rs"]
mod scene;
#[path = "../trusted.rs"]
mod trusted;
#[path = "../ui.rs"]
mod ui;
#[path = "../../../runtime/protocol.rs"]
mod protocol;

#[no_mangle]
extern "C" fn ipc_call(_slot: u32, _m: &mut protocol::Message) {}
#[no_mangle]
extern "C" fn ipc_receive(_slot: u32, _m: &mut protocol::Message) -> u32 {
    0
}
#[no_mangle]
extern "C" fn ipc_reply(_m: &mut protocol::Message) {}
#[no_mangle]
extern "C" fn ticks() -> u32 {
    0
}
#[no_mangle]
#[allow(non_upper_case_globals)]
static ticks_per_ms: u32 = 1000;
#[no_mangle]
extern "C" fn delay_ms(_ms: u32) {}
#[no_mangle]
extern "C" fn hold_cpu(_on: u32) {}

use display::{Hardware, CLASSIC_W, PIXELS, TAIL_WORDS};
use scene::{Rect, H, W};
use trusted::{Ask, ALLOW, CAP_LOCATION, CAP_PAIR, DENY, PAIR_NUMERIC};

const GLYPHS: &str = include_str!("../../../src/glyphs.h");

struct Screen {
    px: Vec<u32>,
    font: Vec<(u8, [u8; 5])>,
}

impl Screen {
    /// Studio's Home, roughly: white, a wide box and two rows of square ones.
    fn home() -> Screen {
        let mut px = vec![0xffff_ffffu32; PIXELS + TAIL_WORDS];
        for [x, y, w, h] in [[24, 80, 672, 332], [24, 420, 332, 332], [364, 420, 332, 332], [24, 760, 332, 162], [364, 760, 332, 162], [24, 930, 332, 332], [364, 930, 332, 332], [24, 1270, 332, 332], [364, 1270, 332, 332]] {
            for yy in y..(y + h).min(H) {
                for xx in x..x + w {
                    px[(yy * W + xx) as usize] = 0xfff0_f0f0;
                }
            }
        }
        Screen { px, font: font() }
    }
    fn save(&self, name: &str) {
        let dir = std::path::Path::new("build/tests/display/prompt-pictures");
        std::fs::create_dir_all(dir).unwrap();
        let mut out = format!("P6\n{W} {H}\n255\n").into_bytes();
        for &p in &self.px[..PIXELS] {
            out.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, p as u8]);
        }
        std::fs::write(dir.join(format!("{name}.ppm")), out).unwrap();
    }
}

/// src/glyphs.h: the alphabet, then five columns a character.
fn font() -> Vec<(u8, [u8; 5])> {
    let alphabet = GLYPHS.split('"').nth(1).unwrap().as_bytes().to_vec();
    let table = &GLYPHS[GLYPHS.find("glyph[][5] = {").unwrap() + 14..];
    let numbers: Vec<u8> = table.split(|c: char| !c.is_ascii_digit()).filter(|s| !s.is_empty()).map(|s| s.parse().unwrap()).collect();
    alphabet.iter().enumerate().map(|(i, &c)| (c, numbers[i * 5..i * 5 + 5].try_into().unwrap())).collect()
}

impl Hardware for Screen {
    fn classic_row(&mut self, _client: u32, _y: usize, _out: &mut [u32; CLASSIC_W]) {}
    fn scanout(&mut self) -> &mut [u32] {
        &mut self.px
    }
    fn ticks(&mut self) -> u32 {
        0
    }
    fn ticks_per_ms(&mut self) -> u32 {
        1000
    }
    fn glyph(&self, c: u8) -> Option<[u8; 5]> {
        self.font.iter().find(|(k, _)| *k == c).map(|(_, g)| *g)
    }
}

/// The band's status word the references show: 1:31, 91 %, Wi-Fi (not drawn while the system
/// asks).
const AT_1_31: u32 = (1 << 31) | 91 | 1 << 16 | 1 << 17 | 91 << 18;

/// A prompt as Display draws it over Studio's Home: the scrim, the card, then the band (server.rs
/// `draw`: the prompt over the screen, then the band in the system's dress).
fn draw(ask: &Ask, studio: Option<bool>, name: &str) -> Screen {
    let mut s = Screen::home();
    {
        let mut pen = ui::Pen::new(&mut s, Rect::new(0, 0, W, H));
        ui::prompt(&mut pen, ask, false, studio);
        ui::band_system(&mut pen, trusted::Mode::Prompt, 0, AT_1_31, studio.is_some());
    }
    s.save(name);
    s
}

/// An image app's prompt with its picture and why (the runtime's SCREEN_PROMPT_WHY pieces).
fn worded(pid: u32, cap: u32, title: &[u8], picture: &[u8], why: &[u8]) -> Ask {
    let mut ask = Ask::new(pid, cap, title, false);
    let mut piece = [0u8; 32];
    piece[..picture.len()].copy_from_slice(picture);
    assert!(ask.words.take(pid, 0, &piece));
    for (k, chunk) in why.chunks(32).enumerate() {
        let mut piece = [0u8; 32];
        piece[..chunk.len()].copy_from_slice(chunk);
        assert!(ask.words.take(pid, k as u32 + 1, &piece));
    }
    ask
}

#[test]
#[ignore]
fn pictures() {
    // owner-ask-location and owner-allow: Compass, with its picture and its words
    let allow = worded(7, CAP_LOCATION, b"Compass", b"compass", b"It shows the way to water and to places near you.");
    draw(&worded(7, CAP_LOCATION, b"Maps", b"maps", b""), Some(true), "studio-allow-maps");
    let mut installed = Ask::new(7, CAP_LOCATION, b"Compass", false);
    installed.installed = true;
    let pair = Ask::pair(7, b"Braun LE 1", b"482913", PAIR_NUMERIC);
    let mut works = Ask::pair(7, b"Braun LE 1", b"", trusted::PAIR_JUST_WORKS);
    works.kind = trusted::PAIR_JUST_WORKS;
    let a = draw(&allow, Some(true), "studio-allow");
    draw(&installed, Some(true), "studio-allow-installed");
    let p = draw(&pair, Some(true), "studio-pair");
    draw(&works, Some(true), "studio-pair-no-code");
    draw(&allow, None, "old-allow");
    draw(&pair, None, "old-pair");
    // the keys are where their taps are judged: black under ALLOW's middle, grey under DENY's
    // (9 Dec: a pairing's keys are the Allow card's, in a white card from 728 with the rune at
    // 296, 792, owner-pair)
    for (s, pair) in [(&a, false), (&p, true)] {
        for (b, want) in [(ALLOW, 0xff00_0000u32), (DENY, 0xfff0_f0f0)] {
            let [x, y, w, h] = trusted::studio_rect(b);
            assert_eq!(s.px[((y + 4) * W + x + 60) as usize], want, "key {b} pair {pair}");
            assert_eq!(s.px[((y + h - 4) * W + x + w - 60) as usize], want);
        }
    }
    assert_eq!(p.px[(740 * W + 360) as usize], 0xffff_ffff, "the card's top");
    assert_eq!(p.px[(1290 * W + 30) as usize], 0xffff_ffff, "the card round its keys");
    assert_eq!(p.px[(850 * W + 360) as usize] & 0xff, 0x3a, "the rune's stem");
    // the eight questions (owner-ask-*), the agent's screen share, and the screenshot's
    // confirmation in Studio's card (its keys where `snapshot_hit` judges them)
    // the design's apps and words for each (Faceplate os/shell.js PROMPTS); only those the
    // atlas has a picture of are drawn with one (the phone's apps that ask: Compass and Maps)
    for (cap, name, app, why) in [
        (trusted::CAP_NET, "net", &b"Tide Table"[..], &b"It fetches the tides for the harbour."[..]),
        (trusted::CAP_MIC, "microphone", b"Recorder", b"It listens only while you hold Record."),
        (trusted::CAP_CAMERA, "camera", b"Camera", b"It takes pictures when you press the key."),
        (trusted::CAP_BLUETOOTH, "bluetooth", b"Music", b"To play through your headphones."),
        (trusted::CAP_INSTALL_APPS, "install", b"Violet", b"The apps it builds for you go on Home."),
        (trusted::CAP_JIT, "jit", b"Rounds", b"It can change how it works while it runs."),
        (trusted::CAP_LLM, "agent", b"Notes", b"It asks the agent on your Mac to write with you."),
        (trusted::CAP_SCREEN_ONCE, "screen-once", b"Notes", b""),
    ] {
        draw(&worded(7, cap, app, b"", why), Some(true), &format!("studio-ask-{name}"));
    }
    for (ongoing, name) in [(false, "studio-snapshot"), (true, "studio-snapshot-ongoing"), (false, "old-snapshot")] {
        let mut s = Screen::home();
        {
            let mut pen = ui::Pen::new(&mut s, Rect::new(0, 0, W, H));
            ui::snapshot_prompt(&mut pen, ongoing, (name != "old-snapshot").then_some(true));
            ui::band_system(&mut pen, trusted::Mode::Prompt, 0, AT_1_31, name != "old-snapshot");
        }
        s.save(name);
        if name != "old-snapshot" {
            for (b, want) in [(ALLOW, 0xff00_0000u32), (DENY, 0xfff0_f0f0)] {
                let [x, y, w, _] = trusted::studio_rect(b);
                assert!(trusted::snapshot_hit((x + w / 2) as i32, (y + 4) as i32, true) == Some(b));
                assert_eq!(s.px[((y + 4) * W + x + 60) as usize], want, "{name} key {b}");
            }
        }
    }
    // a system of the owner's, with the longest name a manifest holds, and going back to the last
    for (ask, name) in [
        (Ask::owner_os(7, trusted::CAP_OWNER_OS, b"Wilhelmina's MacBook Pro", *b"1A2B-3C4D"), "owner-os"),
        (Ask::owner_os(7, trusted::CAP_OWNER_TRY, b"Wilhelmina's MacBook Pro", *b"1A2B-3C4D"), "owner-try"),
        (Ask::new(7, trusted::CAP_OS_KEEP, b"", false), "os-keep"),
        (Ask::new(7, trusted::CAP_OS_BACK, b"", false), "os-back"),
        (Ask::new(7, trusted::CAP_USB, b"", false), "usb-access"),
    ] {
        draw(&ask, Some(true), &format!("studio-{name}"));
        draw(&ask, None, &format!("old-{name}"));
    }
    // the scrim lies over the app once: the white Home under it is 18 % darker
    assert_eq!(a.px[(300 * W + 4) as usize], ui_mix_check());
    assert_eq!(CAP_PAIR, trusted::CAP_PAIR);
}

/// White with black over it by 0.18 (status_band.rs `mix`: 46/256 of the way).
fn ui_mix_check() -> u32 {
    let c = (255 * (256 - 46)) >> 8;
    0xff00_0000 | c << 16 | c << 8 | c
}

/// The band's status word (runtime/open/trusted_ui.rs `band_status`).
fn status(minute: u32, wifi: bool, cell: u32, percent: Option<u32>, extra: u32) -> u32 {
    (1 << 31) | minute | (wifi as u32) << 16 | (percent.is_some() as u32) << 17 | percent.unwrap_or(0) << 18 | (cell & 7) << 25 | extra
}

/// The band over Studio's white Home, as Display prints it (ui.rs `band_over_app`), for a
/// comparison with handoff/screens/owner-band-*.png (their top 64 rows).
fn band(word: u32, studio: bool, name: &str) -> Screen {
    let mut s = Screen::home();
    {
        let ink = ui::band_ink(|_, _| 0xffff_ffff, 0);
        let mut pen = ui::Pen::new(&mut s, Rect::new(0, 0, W, trusted::BAND_H));
        ui::paint_over(&mut pen, word, 0, &ui::VoiceRender::ZERO, ink, studio);
        ui::trust_ring(&mut pen, false);
    }
    s.save(name);
    s
}

#[test]
#[ignore]
fn trusted_prompt_illustration() {
    let normal = band(AT_1_31, true, "trusted-cue-normal");
    let ask = worded(7, CAP_LOCATION, b"Compass", b"compass", b"It shows the way to water and to places near you.");
    let genuine = draw(&ask, Some(true), "trusted-cue-genuine");
    let reference = (8 * W + 360) as usize;
    assert_eq!(normal.px[reference], ui::BG);
    assert_eq!(genuine.px[reference], ui::ACCENT);
    assert_eq!(genuine.px[(4 * W + 360) as usize], ui::BG);
    assert_eq!(genuine.px[(24 * W + 360) as usize], ui::BG);
}

#[test]
#[ignore]
fn band_pictures() {
    // owner-band-cell: mobile data, full signal, 91 %; owner-band-low: one bar, 12 %;
    // owner-band-nosim: Wi-Fi, no SIM, 45 % and charging
    use ui::{ST_CHARGING, ST_LTE, ST_NO_SIM};
    band(status(46, false, 5, Some(91), ST_LTE), true, "band-cell");
    band(status(46, false, 2, Some(12), ST_LTE), true, "band-low");
    band(status(46, true, 0, Some(45), ST_NO_SIM | ST_CHARGING), true, "band-nosim");
    // both: Wi-Fi carries the data, the signal still shows; the old look
    band(status(46, true, 4, Some(100), 0), true, "band-both");
    band(status(46, false, 5, Some(91), ST_LTE), false, "band-cell-old");
    band(status(46, false, 0, Some(45), 0), true, "band-45");
    // USB access on: over Home, over the lock screen and the old look's question
    let on = 8;
    for (name, mode) in [("band-usb", None), ("band-usb-lock", Some(trusted::Mode::Lock)), ("band-usb-old", Some(trusted::Mode::Prompt))] {
        let mut s = Screen::home();
        {
            let word = status(46, true, 4, Some(91), 0);
            let ink = ui::band_ink(|_, _| 0xffff_ffff, 0);
            let mut pen = ui::Pen::new(&mut s, Rect::new(0, 0, W, trusted::BAND_H));
            match mode {
                None => ui::paint_over(&mut pen, word, on, &ui::VoiceRender::ZERO, ink, true),
                Some(mode) => ui::band_system(&mut pen, mode, on, word, false),
            }
        }
        s.save(name);
        assert!((0..trusted::BAND_H * W).any(|i| s.px[i as usize] == if mode.is_some() { ui::AMBER } else { 0xffff_b020 }), "{name}");
    }
}
