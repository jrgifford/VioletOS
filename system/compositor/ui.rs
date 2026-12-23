//! What Display draws itself: the band, the lock screen, the passcode pad
//! and keyboard, and the prompts (the rules are trusted.rs). Every rectangle
//! is clipped to the rows that are the system's (scene.rs `system_region`),
//! so nothing here can reach the client's rows while an app is shown, and
//! nothing a client presents can reach these: Display alone writes scanout.
//! The font is the system's 5 x 7 one (src/glyphs.h), from the board; Studio's prompts print
//! in Inter (prompt_type.rs).
use super::display::Hardware;
use super::scene::{Rect, H, W};
use super::trusted::{self, Ask, Mode, Ui, BAND_H, PROMPT_H, PROMPT_Y};

pub const BG: u32 = 0xff191620;
pub const PANEL: u32 = 0xff302a39;
pub const INK: u32 = 0xffeeeaf8;
pub const ACCENT: u32 = 0xffd1b0fe;
pub const ALERT: u32 = 0xffff5a5f;
pub const OK_GREEN: u32 = 0xff6ee7a8;
pub const AMBER: u32 = 0xffeeb264;
#[path="status_band.rs"]
mod status_band;
#[path = "prompt_type.rs"]
// (9 Dec) Studio's prompts in Inter (the type and the apps' pictures, ~43 KB) only where the band is drawn over
// the app: the phone, and QEMU built as the phone. The 32-bit QEMU image has one 1 MiB catalog window and
// keeps the plain prompts (CI: "catalog exceeds boot window").
#[cfg(band_over_app)]
mod prompt_type;
pub use status_band::{paint_header, header_colors, HeaderColors, VoiceStyle, CORNER_ROWS};
pub use status_band::droplet::{self, Droplet};
pub use status_band::edge::{self, Edge};
pub use status_band::{paint_droplet, side_mask, DOTS_ACCENT};
pub use status_band::{luma, band_ink, dots_box, droplet_row, paint_edge, paint_over, reach_columns, regrow, LIGHT_INK, SCREEN_SHARE_PILL, SCREEN_SHARE_X0, SCREEN_SHARE_X1};
pub use status_band::{IslandView, PHASE_SPEAKING, PHASE_THINKING};
#[allow(unused_imports)]
pub use status_band::{battery_box, battery_box_in, BATTERY, LOW, ST_CHARGING, ST_LTE, ST_NO_SIM, STUDIO_INK};
pub const BAND_BG: u32 = status_band::colors::CHASSIS;
pub const HOME_BAND_BG: u32 = BAND_BG;
pub const HOME_MIC_GREEN: u32 = 0xff1f7a4c;
/// Pixel V10 dual-ear top-band layout around the centered front camera cutout.
pub const VOICE_LEFT_END: u32 = 304;
pub const VOICE_RIGHT_START: u32 = 416;
const VOICE_EAR_W: u32 = VOICE_LEFT_END;
pub const VOICE_REST_COLOR: u32 = 0xff7a7a7a;
pub const VOICE_REST_DARK: u32 = 0xff8e8e98;
const VOICE_CELL: u32 = 4;
const VOICE_GRID_COLS: usize = (VOICE_EAR_W as usize / VOICE_CELL as usize) + 1;

/// Voice glow parameters passed from Display to `band_app`.
#[derive(Clone, Copy, Default, PartialEq)]
pub struct VoiceRender {
    pub agent_mic_only: bool,
    pub style: VoiceStyle,
    pub three: bool,
    pub reduced: bool,
    pub connecting: bool,
    pub thinking: bool,
    pub out_history: [u8; 12],
    pub in_history: [u8; 12],
    pub active: bool,
    pub muted: bool,
    pub out_env: f32,
    pub in_env: f32,
    pub clock_s: f32,
    /// Brief tactile tap-confirmation flash (ear 1 = left, 2 = right, env 0..1).
    pub flash_ear: u8,
    pub flash_env: f32,
}

impl VoiceRender {
    /// No voice.
    pub const ZERO: VoiceRender = VoiceRender { agent_mic_only: false, style: VoiceStyle::Edge, three: false, reduced: false, connecting: false, thinking: false, out_history: [0; 12], in_history: [0; 12], active: false, muted: false, out_env: 0.0, in_env: 0.0, clock_s: 0.0, flash_ear: 0, flash_env: 0.0 };
}

/// Whether a touch in the trusted band hits the active screen-share indicator (tap to revoke).
pub fn screen_share_hit(x: i32, y: i32) -> bool {
    y >= 0 && (y as u32) < BAND_H && x >= (SCREEN_SHARE_X0 as i32 - 6) && x <= (SCREEN_SHARE_X1 as i32 + 6)
}

/// Which voice ear `x` falls in (1: left/agent, 2: right/mic, 0: center camera gap).
pub fn voice_ear_target(x: i32) -> u8 {
    if (0..=(VOICE_LEFT_END as i32 + 20)).contains(&x) {
        1
    } else if ((VOICE_RIGHT_START as i32 - 20)..(W as i32)).contains(&x) {
        2
    } else {
        0
    }
}

#[path = "motion_math.rs"]
mod motion_math;
pub use motion_math::{expf, sinf, sqrtf};

#[inline]
fn lnf(x: f32) -> f32 {
    if x <= 0.0 {
        return -80.0;
    }
    let bits = x.to_bits();
    let mut exp = ((bits >> 23) & 0xff) as i32 - 127;
    let mut m = f32::from_bits((bits & 0x007f_ffff) | 0x3f80_0000);
    if m > 1.414_213_56 {
        m *= 0.5;
        exp += 1;
    }
    let t = (m - 1.0) / (m + 1.0);
    let t2 = t * t;
    let ln_m = 2.0 * t * (1.0 + t2 * (0.333_333_34 + t2 * (0.2 + t2 * 0.142_857_15)));
    ln_m + (exp as f32) * 0.693_147_18
}

#[inline]
fn powf(a: f32, p: f32) -> f32 {
    if a <= 0.0 { 0.0 } else { expf(p * lnf(a)) }
}

#[inline]
fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

// Pixel Voice StatusVoiceGlow, adapted from Libraries.dev voice-glow.
// MIT License
//
// Copyright (c) 2026 Jakub Antalik
//
// Permission is hereby granted, free of charge, to any person obtaining a copy
// of this software and associated documentation files (the "Software"), to deal
// in the Software without restriction, including without limitation the rights
// to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
// copies of the Software, and to permit persons to whom the Software is
// furnished to do so, subject to the following conditions:
//
// The above copyright notice and this permission notice shall be included in all
// copies or substantial portions of the Software.
//
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
// IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
// FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
// AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
// LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
// OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
// SOFTWARE.

/// Compile-time lookup table for `round((1 - sqrt(i / 128))^1.55 * 4096)` (Pixel V10 lobe falloff).
const LOBE_LUT: [u16; 129] = [
    4096, 3549, 3330, 3166, 3030, 2912, 2806, 2710, 2622, 2541, 2464, 2392, 2324, 2260, 2198, 2139,
    2083, 2029, 1977, 1927, 1878, 1832, 1786, 1742, 1700, 1658, 1618, 1579, 1541, 1504, 1468, 1433,
    1399, 1365, 1333, 1301, 1270, 1239, 1209, 1180, 1151, 1123, 1096, 1069, 1043, 1017,  992,  967,
     943,  919,  896,  873,  850,  828,  806,  785,  764,  744,  724,  704,  685,  666,  647,  629,
     611,  593,  576,  558,  542,  525,  509,  493,  478,  462,  447,  433,  418,  404,  390,  376,
     363,  350,  337,  324,  312,  300,  288,  276,  265,  254,  243,  232,  221,  211,  201,  191,
     182,  172,  163,  154,  146,  137,  129,  121,  113,  105,   98,   91,   84,   77,   71,   65,
      59,   53,   47,   42,   37,   32,   28,   23,   20,   16,   12,    9,    7,    4,    2,    1,
       0,
];

#[derive(Clone, Copy)]
struct LobeQ12 {
    cx: i32,
    inv_rx: i32,
    inv_ry: i32,
    col: [i32; 3],
    alpha: i32,
}

#[inline]
fn lobe_q12(cx: f32, rx: f32, ry: f32, col: [i32; 3], alpha: f32) -> LobeQ12 {
    LobeQ12 {
        cx: (cx * 4096.0) as i32,
        inv_rx: (4096.0 / rx) as i32,
        inv_ry: (4096.0 / ry) as i32,
        col,
        alpha: (alpha * 4096.0 + 0.5) as i32,
    }
}

/// Pure Q12 integer evaluation of the Pixel V10 `StatusVoiceGlow` shader (zero floats in inner loop).
#[inline]
fn eval_voice_q12(
    u: i32,
    v: i32,
    lobes: &[LobeQ12; 7],
    side_col: [i32; 3],
    side_u: i32,
    side_v: i32,
    cam_mask: i32,
    bot_mask: i32,
) -> [u8; 4] {
    let mut cr = 0i32;
    let mut cg = 0i32;
    let mut cb = 0i32;
    let mut ca = 0i32;
    let vy = v + 164; // v - (-0.04) in Q12
    for l in lobes {
        let qy = (vy * l.inv_ry) >> 12;
        if qy >= 4096 {
            continue;
        }
        let qx = ((u - l.cx) * l.inv_rx) >> 12;
        if qx <= -4096 || qx >= 4096 {
            continue;
        }
        let d2 = (qx * qx + qy * qy) >> 12;
        if d2 >= 4096 {
            continue;
        }
        let idx = (d2 >> 5) as usize;
        let frac = d2 & 31;
        let lut0 = LOBE_LUT[idx] as i32;
        let lut1 = LOBE_LUT[idx + 1] as i32;
        let falloff = lut0 + (((lut1 - lut0) * frac) >> 5);
        let a = (l.alpha * falloff) >> 12;
        if a <= 0 {
            continue;
        }
        let inv = 4096 - a;
        cr = ((l.col[0] * a) >> 12) + ((cr * inv) >> 12);
        cg = ((l.col[1] * a) >> 12) + ((cg * inv) >> 12);
        cb = ((l.col[2] * a) >> 12) + ((cb * inv) >> 12);
        ca = a + ((ca * inv) >> 12);
    }
    let sa = ((side_u * side_v) >> 12).min(4096);
    if sa > 0 {
        let inv = 4096 - sa;
        cr = ((side_col[0] * sa) >> 12) + ((cr * inv) >> 12);
        cg = ((side_col[1] * sa) >> 12) + ((cg * inv) >> 12);
        cb = ((side_col[2] * sa) >> 12) + ((cb * inv) >> 12);
        ca = sa + ((ca * inv) >> 12);
    }
    let mask = (bot_mask * cam_mask) >> 12;
    let r = ((((cr * mask) >> 12) * 255 + 2048) >> 12).clamp(0, 255) as u8;
    let g = ((((cg * mask) >> 12) * 255 + 2048) >> 12).clamp(0, 255) as u8;
    let b = ((((cb * mask) >> 12) * 255 + 2048) >> 12).clamp(0, 255) as u8;
    let a = ((((ca * mask) >> 12) * 255 + 2048) >> 12).clamp(0, 255) as u8;
    [r, g, b, a]
}

/// Pixel Voice V11. Work only on the clipped rows of the current composition.
/// The shader returns premultiplied channels. The display plane takes straight alpha.
#[inline(never)]
fn draw_voice_glow<B: Hardware>(p: &mut Pen<B>, x0: u32, voice: f32, clock_s: f32, warm: bool) {
    let ear_clip = Rect::new(x0, 0, x0 + VOICE_EAR_W, BAND_H).intersect(&p.clip);
    if ear_clip.is_empty() {
        return;
    }
    let voice = voice.clamp(0., 1.);
    let depth = 0.09 + voice * 1.45;
    let drift = sinf(clock_s * 1.35) * voice * 0.075;
    let (deep, color, bright) = if warm {
        ([4096, 655, 102], [4096, 1802, 184], [4096, 3031, 737])
    } else {
        ([246, 983, 3891], [143, 2335, 4096], [614, 3523, 4096])
    };
    let lobes = [
        lobe_q12(-0.06 + drift, 0.70, depth * 0.90, deep, 0.80),
        lobe_q12(0.16 - drift, 0.49, depth * 1.12, color, 0.86),
        lobe_q12(0.37 + drift, 0.43, depth * 0.85, bright, 0.76),
        lobe_q12(0.57 - drift, 0.39, depth * 1.02, color, 0.76),
        lobe_q12(0.76 + drift, 0.35, depth * 0.73, deep, 0.66),
        lobe_q12(0.95 - drift, 0.32, depth * 0.65, color, 0.62),
        lobe_q12(0.04, 0.42, depth * 0.66, bright, 0.50),
    ];
    let step = expf(-(VOICE_CELL as f32) / (VOICE_EAR_W as f32 * (0.035 + voice * 0.20)));
    let side_gain_v = 0.14 + voice * 0.45;
    let params = |py: u32| {
        let v = py as f32 / BAND_H as f32;
        let bot = (1.0 - smoothstep(0.82, 1.0, v)) * 4096.;
        let sv = powf((1. - v).max(0.), 1.4) * side_gain_v * 4096.;
        ((v * 4096. + 0.5) as i32, (bot + 0.5) as i32, (sv + 0.5) as i32)
    };
    // Step from the outside in. One exponential per side is enough.
    for gy in ear_clip.y0 / VOICE_CELL..ear_clip.y1.div_ceil(VOICE_CELL) {
        let y0 = gy * VOICE_CELL;
        let upper = params(y0);
        let lower = params(y0 + VOICE_CELL);
        let mut side = 4096.;
        let mut left = [[0u8; 4]; 2];
        for gx in 0..VOICE_GRID_COLS as u32 {
            let x = gx * VOICE_CELL;
            let u = x as f32 / VOICE_EAR_W as f32;
            let camera = ((1. - smoothstep(0.84, 1., u)) * 4096. + 0.5) as i32;
            let pair = [upper, lower].map(|(v, bot, sv)| {
                eval_voice_q12((u * 4096. + 0.5) as i32, v, &lobes, color, (side + 0.5) as i32, sv, camera, bot)
            });
            side *= step;
            if gx > 0 && (left[0][3] | left[1][3] | pair[0][3] | pair[1][3]) != 0 {
                let start = if warm { x - VOICE_CELL } else { W - x };
                for y in y0.max(ear_clip.y0)..(y0 + VOICE_CELL).min(ear_clip.y1) {
                    let Some((base, row)) = p.span(y, start, start + VOICE_CELL) else { continue };
                    let dy = y - y0;
                    for (i, pixel) in row.iter_mut().enumerate() {
                        let dx = base + i as u32 - start;
                        let dx = if warm { dx } else { VOICE_CELL - 1 - dx };
                        let sample = |channel: usize| {
                            let blend = |a: u8, b: u8| a as u32 * (VOICE_CELL - dy) + b as u32 * dy;
                            let a = blend(left[0][channel], left[1][channel]);
                            let b = blend(pair[0][channel], pair[1][channel]);
                            (a * (VOICE_CELL - dx) + b * dx + 8) >> 4
                        };
                        let alpha = sample(3);
                        if alpha != 0 {
                            let straight = |k| ((sample(k) * 255 + alpha / 2) / alpha).min(255);
                            let rgb = straight(0) << 16 | straight(1) << 8 | straight(2);
                            *pixel = status_band::source_over(*pixel, rgb, alpha);
                        }
                    }
                }
            }
            left = pair;
        }
    }
}

fn draw_voice_band<B: Hardware>(p: &mut Pen<B>, voice: &VoiceRender) {
    let level = |a: f32| if voice.reduced { if a > 0.15 { 0.8 } else { 0. } } else { a };
    let time = if voice.reduced { 0. } else { voice.clock_s };
    draw_voice_glow(p, 0, level(voice.out_env), time, true);
    if !voice.muted {
        draw_voice_glow(p, VOICE_RIGHT_START, level(voice.in_env), time + 1.7, false);
    }
}

/// Drawing clipped to `clip`: straight into scanout, or (`row`) into one screen row being
/// composed in Display's own memory (server.rs `print_overlays`: the band and the liquid are
/// laid over the app's pixels there and the row written to scanout once, never read back).
pub struct Pen<'a, B: Hardware> {
    pub hw: &'a mut B,
    pub clip: Rect,
    /// The row composed (its screen row, and its W pixels), or None: scanout.
    pub row: Option<(u32, &'a mut [u32])>,
}

impl<'a, B: Hardware> Pen<'a, B> {
    /// Drawing into scanout.
    pub fn new(hw: &'a mut B, clip: Rect) -> Self {
        Pen { hw, clip, row: None }
    }

    /// Columns x0..x1 of row y as far as the clip lets them be drawn: the first column and
    /// the pixels (None: none of them).
    pub fn span(&mut self, y: u32, x0: u32, x1: u32) -> Option<(u32, &mut [u32])> {
        let c = self.clip;
        let (a, b) = (x0.max(c.x0), x1.min(c.x1).min(W));
        if y < c.y0 || y >= c.y1 || a >= b {
            return None;
        }
        match &mut self.row {
            Some((ry, buf)) => {
                if y != *ry {
                    return None;
                }
                buf.get_mut(a as usize..b as usize).map(|s| (a, s))
            }
            None => self.hw.scanout().get_mut((y * W + a) as usize..(y * W + b) as usize).map(|s| (a, s)),
        }
    }

    /// The pixel (x, y), if the clip lets it be drawn.
    pub fn px(&mut self, x: i32, y: i32) -> Option<&mut u32> {
        if x < 0 || y < 0 {
            return None;
        }
        self.span(y as u32, x as u32, x as u32 + 1).and_then(|(_, s)| s.first_mut())
    }

    pub fn rect(&mut self, x: u32, y: u32, w: u32, h: u32, color: u32) {
        let r = Rect::new(x, y, x.saturating_add(w), y.saturating_add(h)).intersect(&self.clip);
        if r.is_empty() {
            return;
        }
        for row in r.y0..r.y1 {
            if let Some((_, d)) = self.span(row, r.x0, r.x1) {
                super::blit::fill(d, color);
            }
        }
    }
    pub fn text(&mut self, x: u32, y: u32, s: &[u8], scale: u32, color: u32) {
        for (n, &c) in s.iter().enumerate() {
            let Some(g) = self.hw.glyph(c.to_ascii_uppercase()) else { continue };
            for (col, &bits) in g.iter().enumerate() {
                for bit in 0..7 {
                    if bits & (1 << bit) != 0 {
                        self.rect(x + (6 * n as u32 + col as u32) * scale, y + bit * scale, scale, scale, color);
                    }
                }
            }
        }
    }
    pub fn centered(&mut self, y: u32, s: &[u8], scale: u32, color: u32) {
        let w = (s.len() as u32 * 6 * scale).min(W);
        self.text((W - w) / 2, y, s, scale, color);
    }
}

/// MIC, CAM, and SCR in the band while active, and USB while USB access is on.
fn lamps<B: Hardware>(p: &mut Pen<B>, indicators: u32, mic_x: u32, cam_x: u32) {
    if indicators & 1 != 0 {
        p.text(mic_x, 44, b"MIC", 3, OK_GREEN);
    }
    if indicators & 2 != 0 {
        p.text(cam_x, 44, b"CAM", 3, ALERT);
    }
    if indicators & 4 != 0 {
        p.text(cam_x + 72, 44, b"SCR", 3, AMBER);
    } else if indicators & 8 != 0 {
        p.text(cam_x + 72, 44, b"USB", 3, AMBER);
    }
}

/// The ordinary status band's background, used only when restoring a missing app surface.
pub fn band_ground(studio: bool, ground: Option<u32>) -> u32 {
    status_band::background(studio, ground)
}

/// Apply the same integer black scrim as the system prompt animation.
#[inline]
pub fn scrim_pixel(pixel: u32, dim: u32) -> u32 {
    let weight = 256 - dim.min(256);
    let ch = |s: u32| ((((pixel >> s) & 255) * weight) >> 8) << s;
    0xff00_0000 | ch(16) | ch(8) | ch(0)
}

/// The ring is opaque and independent of any app color, including on an alpha layer.
/// The center and protected margin remain dark even during a genuine prompt.
pub fn trust_ring<B: Hardware>(p: &mut Pen<B>, active: bool) {
    for y in trusted::TRUST_RING_TOP.max(p.clip.y0)..trusted::TRUST_RING_BOTTOM.min(p.clip.y1) {
        if let Some((left, right)) = trusted::trust_ring_span(y) {
            p.rect(left, y, right - left, 1, BG);
        }
        if active {
            if let Some((left, right)) = trusted::trust_circle_span(y, trusted::TRUST_RING_RADIUS - 2) {
                p.rect(left, y, right - left, 1, ACCENT);
            }
            if let Some((left, right)) = trusted::trust_circle_span(y, trusted::TRUST_RING_RADIUS - 7) {
                p.rect(left, y, right - left, 1, BG);
            }
        }
    }
}

/// Cover the same pixels in a classic app's expanded source row before it reaches scanout.
pub fn idle_trust_row(y: u32, row: &mut [u32]) -> bool {
    let Some((left, right)) = trusted::trust_ring_span(y) else { return false };
    row[left as usize..right as usize].fill(BG);
    true
}

/// The band while system UI is up: the accent colour no app can put there
/// (no app's pixels reach these rows at all), and still MIC, CAM and SCR. `studio`: a prompt in
/// Studio, whose band is ink (`band_studio`); `status` the band's status word.
pub fn band_system<B: Hardware>(p: &mut Pen<B>, mode: Mode, indicators: u32, status: u32, studio: bool) {
    band_system_on(p, mode, indicators, status, studio, None);
}

/// Like `band_system`, using `ground` when painting Studio's prompt band so dark themes keep legible ink.
pub fn band_system_on<B: Hardware>(p: &mut Pen<B>, mode: Mode, indicators: u32, status: u32, studio: bool, ground: Option<u32>) {
    #[cfg(band_over_app)]
    if studio && mode == Mode::Prompt {
        band_studio(p, status, indicators, ground);
        trust_ring(p, true);
        return;
    }
    let _ = (studio, status, ground);
    p.rect(0, 0, W, BAND_H, ACCENT);
    p.text(16, 44, b"VIOLET SYSTEM", 3, BG);
    let what: &[u8] = match mode {
        Mode::Lock => b"LOCKED",
        Mode::Entry => b"PASSCODE",
        _ => b"PERMISSION",
    };
    p.text(W - 16 - what.len() as u32 * 18, 44, what, 3, BG);
    if indicators != 0 {
        let w = if indicators & 12 != 0 { 216 } else { 144 };
        p.rect(282, 40, w, 28, BG);
    }
    lamps(p, indicators, 290, 362);
    trust_ring(p, mode == Mode::Prompt);
}

/// Studio's band while the system asks (Faceplate bars.js `fp-band[system]`, handoff/screens/
/// owner-ask-*: `.band` 0,8 360x16 in --fp-system, the print in --fp-on-system, both under the
/// sheet's scrim): a strip of ink over the band's line (rows 16 to 48; the rows above and under it
/// are the app's, under the prompt's scrim), the time at the inset and "System" 8 after it (14/20,
/// the time's figures tabular), the lamps 8 after that, and the battery, round at its ends, its
/// number in the strip's ink. No Wi-Fi, no signal (`if (sys) return ''`).
/// (9 Dec, the owner: "when asked to allow something there is this black bar at the top over the
/// charging that says System: delete that"; Faceplate system.js `trusted`) in Studio the band stays as
/// it is while the system asks: no strip, no word; the time, the signal, the charge and the lamps in
/// the band's own ink over what lies under them (the app's rows under the prompt's scrim).
#[cfg(band_over_app)]
fn band_studio<B: Hardware>(p: &mut Pen<B>, status: u32, indicators: u32, ground: Option<u32>) {
    let ink = ground
        .map(|g| status_band::ink_for(0xff00_0000 | g, true))
        .unwrap_or(status_band::colors::INK_1);
    status_band::paint_over_on(p, status, indicators, &VoiceRender::ZERO, ink, true, ground);
    status_band::screen_share_lamp(p, indicators);
}

/// The soft edge under the band over a Studio app on a light ground (status_band::head_fade).
pub fn head_fade<B: Hardware>(p: &mut Pen<B>, y: u32) {
    status_band::head_fade(p, y);
}

/// The soft edge under the band fading toward `color` (`0x00RRGGBB`, `status_band::head_fade_in`).
pub fn head_fade_in<B: Hardware>(p: &mut Pen<B>, y: u32, color: u32) {
    status_band::head_fade_in(p, y, color);
}

/// The band over the app's own pixels: the time, the charge and the lamps in `ink`, an ink that
/// reads on what lies under them (`band_ink`), and no ground.
pub fn band_over_app<B: Hardware>(p: &mut Pen<B>, status: u32, indicators: u32, voice: &VoiceRender, island: &IslandView, edge: Option<&Edge>, ink: u32, studio: bool) {
    if !cfg!(band_over_app) {
        return; // (only the phone's Display draws over an app: server.rs `lay`)
    }
    match edge {
        // the agent's liquid edge round the screen, and the screen-share lamp Display alone sets
        Some(e) => {
            status_band::paint_edge(p, e);
            status_band::screen_share_lamp(p, indicators);
        }
        None => status_band::paint_over(p, status, indicators, voice, ink, studio),
    }
    status_band::island(p, island);
    trust_ring(p, false);
}

/// The app's name and origin are also retained for system permission prompts.
pub fn band_app<B: Hardware>(p: &mut Pen<B>, status: u32, indicators: u32, voice: &VoiceRender, studio: bool) {
    status_band::paint(p, status, indicators, voice, studio);
    trust_ring(p, false);
}

/// Like `band_app`, matching the band's background and adaptive ink to `ground` when supplied.
pub fn band_app_on<B: Hardware>(p: &mut Pen<B>, status: u32, indicators: u32, voice: &VoiceRender, studio: bool, ground: Option<u32>) {
    status_band::paint_with(p, status, indicators, voice, studio, ground);
    trust_ring(p, false);
}

/// The lock screen or the passcode pad, below the band. `wait`: seconds of
/// back-off left; `notes` and `warnings`: counts the lock screen shows (never
/// who sent a notification or what it says). `fp_note`: optional biometric hint.
pub fn overlay<B: Hardware>(p: &mut Pen<B>, ui: &Ui, mode: Mode, wait: u64, notes: u32, warnings: u32, fp_note: &str) {
    let pass = &ui.pass;
    p.rect(0, BAND_H, W, H - BAND_H, BG);
    p.centered(150, pass.title().as_bytes(), 5, INK);
    let mut digits = [0u8; 20];
    let mut line = [0u8; 40];
    let n = if wait > 0 {
        join(&mut line, &[b"TRY AGAIN IN ", trusted::dec(wait, &mut digits), b" S"])
    } else {
        join(&mut line, &[pass.note.as_bytes()])
    };
    p.centered(250, &line[..n], 3, ALERT);
    // A dot per character: smaller ones for a long passcode.
    let n = pass.digits.len as u32;
    let pitch = if n > 14 { 20 } else { 48 };
    let x0 = 360u32.saturating_sub((n * pitch) / 2);
    for k in 0..n {
        p.rect(x0 + k * pitch + pitch / 5, 330, pitch * 5 / 8, pitch * 5 / 8, ACCENT);
    }
    if mode == Mode::Lock {
        if notes > 0 {
            let mut buf = [0u8; 40];
            let n = if notes == 1 {
                join(&mut buf, &[b"1 NOTIFICATION"])
            } else {
                join(&mut buf, &[trusted::dec(notes as u64, &mut digits), b" NOTIFICATIONS"])
            };
            p.centered(440, &buf[..n], 3, INK);
        }
        if warnings > 0 {
            let mut buf = [0u8; 40];
            let n = join(&mut buf, &[b"SHIELD WARNINGS: ", trusted::dec(warnings as u64, &mut digits)]);
            p.centered(490, &buf[..n], 3, AMBER);
        }
        if !fp_note.is_empty() {
            let color = if fp_note == "TOUCH SENSOR TO UNLOCK" { INK } else { ALERT };
            p.centered(540, fp_note.as_bytes(), 3, color);
        }
    } else {
        p.centered(440, b"ON THE SYSTEM KEYPAD", 3, ACCENT);
        p.centered(480, b"NO APP SEES THESE KEYS", 3, ACCENT);
    }
    let cancel = mode == Mode::Entry;
    let shift = pass.shift;
    let key = |p: &mut Pen<B>, key: u8, [x, y, w, h]: [u32; 4]| {
        let lit = key == trusted::SHIFT && shift;
        p.rect(x, y, w, h, if lit { ACCENT } else { PANEL });
        let glyph = [if key < 10 { b'0' + key } else { key }];
        let (label, scale): (&[u8], u32) = match key {
            trusted::DEL => (b"DEL", if pass.keyboard { 3 } else { 4 }),
            trusted::OK => (b"OK", 5),
            trusted::CANCEL => (b"CANCEL", 4),
            trusted::SWITCH => (if pass.keyboard { b"123" } else { b"ABC" }, 4),
            trusted::SHIFT => (b"SHIFT", 3),
            _ => (&glyph, if pass.keyboard { 5 } else { 7 }),
        };
        // Letters are drawn as capitals (the system font has no others);
        // they type in lower case unless SHIFT is lit, and in the accent
        // colour while it is.
        let ink = if lit { BG } else if shift && key.is_ascii_lowercase() { ACCENT } else { INK };
        let tw = (label.len() as u32 * 6 * scale).saturating_sub(scale);
        p.text(x + w.saturating_sub(tw) / 2, y + h.saturating_sub(7 * scale) / 2, label, scale, ink);
    };
    if pass.keyboard {
        for n in trusted::kb_keys(cancel) {
            let (k, r) = trusted::kb_key(n);
            key(p, k, r);
        }
    } else {
        for n in trusted::pad_keys(cancel) {
            key(p, trusted::pad_key(n), trusted::pad_rect(n));
        }
    }
}

/// Local confirmation for a still image of the screen that preceded this sheet. `studio`: in
/// Studio, and whether the scrim is still to be laid over what is under it (Some(true) once):
/// Studio's card, as an Allow prompt's (trusted.rs `snapshot_hit` judges its keys there).
pub fn snapshot_prompt<B: Hardware>(p: &mut Pen<B>, ongoing: bool, studio: Option<bool>) {
    #[cfg(band_over_app)]
    if let Some(scrim) = studio {
        let (ask, why, keys) = snapshot_words(ongoing);
        studio_card(p, scrim, ask, why, None, None, keys, 0);
        return;
    }
    #[cfg(not(band_over_app))]
    let _ = studio;
    let y = PROMPT_Y;
    p.rect(40, y, 640, PROMPT_H, ACCENT);
    p.rect(46, y + 6, 628, PROMPT_H - 12, PANEL);
    p.centered(y + 45, b"VIOLET SYSTEM", 3, ACCENT);
    let (title, first, second, allow): (&[u8], &[u8], &[u8], &[u8]) = if ongoing {
        (b"ALLOW ONGOING ACCESS?", b"PAIRED AGENT CAN TAKE SCREENSHOTS", b"TURN OFF IN SETTINGS > AGENT", b"ALLOW")
    } else {
        (b"SHARE ONE SCREENSHOT?", b"SEND THE SCREEN YOU JUST SAW", b"TO YOUR PAIRED VIOLET AGENT", b"SHARE")
    };
    p.centered(y + 96, title, 4, INK);
    p.centered(y + 309, first, 3, INK);
    p.centered(y + 362, second, 3, INK);
    for (button, label, bg, ink) in [(trusted::DENY, &b"CANCEL"[..], BG, INK), (trusted::ALLOW, allow, ACCENT, BG)] {
        let [x, by, w, h] = trusted::snapshot_rect(button);
        p.rect(x, by, w, h, bg);
        p.text(x + (w - (label.len() as u32 * 24 - 4)) / 2, by + (h - 28) / 2, label, 4, ink);
    }
}

/// A prompt, over whatever the screen showed (`clear`: the lock screen or
/// the pad was up, and goes from around it). `studio`: in Studio, and
/// whether the scrim is still to be laid over the app (Some(true) once).
pub fn prompt<B: Hardware>(p: &mut Pen<B>, ask: &Ask, clear: bool, studio: Option<bool>) {
    if clear {
        p.rect(0, BAND_H, W, H - BAND_H, BG);
    }
    #[cfg(band_over_app)]
    if let Some(scrim) = studio {
        studio_prompt(p, ask, scrim && !clear, 0);
        return;
    }
    let _ = studio;
    let (y, h) = (PROMPT_Y, PROMPT_H);
    p.rect(40, y, 640, h, ACCENT);
    p.rect(46, y + 6, 628, h - 12, PANEL);
    p.centered(y + 40, b"VIOLET SYSTEM", 3, ACCENT);
    if ask.cap == trusted::CAP_PAIR {
        return pair_prompt(p, ask);
    }
    if trusted::is_system_cap(ask.cap) {
        return system_prompt(p, ask);
    }
    let title: &[u8] = if ask.len == 0 { b"AN APP" } else { ask.title() };
    p.centered(y + 110, title, 5, INK);
    if ask.installed || ask.len == 0 {
        p.centered(y + 170, b"INSTALLED BY VIOLET AGENT", 2, AMBER);
    }
    let lead: &[u8] = if trusted::is_screen_share_cap(ask.cap) { b"AGENT REQUESTS TO" } else { b"WANTS TO" };
    p.centered(y + 220, lead, 3, INK);
    p.centered(y + 260, trusted::cap_words(ask.cap).unwrap_or("").as_bytes(), 3, INK);
    prompt_keys(p, b"DENY", b"ALLOW");
}

/// Pairing a Bluetooth device: its name, the six digits to compare (or to
/// type on it), CANCEL and PAIR (trusted.rs DENY and ALLOW).
fn pair_prompt<B: Hardware>(p: &mut Pen<B>, ask: &Ask) {
    let y = PROMPT_Y;
    p.centered(y + 100, b"PAIR WITH", 3, INK);
    let title: &[u8] = if ask.len == 0 { b"A DEVICE" } else { ask.title() };
    p.centered(y + 150, title, 5, INK);
    let (one, two) = pair_lines(ask.kind);
    if ask.kind != trusted::PAIR_JUST_WORKS && ask.code.iter().all(|c| c.is_ascii_digit()) {
        p.centered(y + 230, &ask.code, 8, ACCENT);
    }
    p.centered(y + 310, one, 2, INK);
    p.centered(y + 340, two, 2, INK);
    prompt_keys(p, b"CANCEL", b"PAIR");
}

/// Installing or trying a system the owner built (the Mac it comes from and its key's
/// code, as the Mac shows it), keeping the one tried, going back to the one before or turning USB
/// access on, and what it does.
fn system_prompt<B: Hardware>(p: &mut Pen<B>, ask: &Ask) {
    let y = PROMPT_Y;
    if ask.cap == trusted::CAP_OS_KEEP {
        p.centered(y + 120, b"KEEP THIS", 4, INK);
        p.centered(y + 170, b"SYSTEM", 4, INK);
        p.centered(y + 310, b"IT WILL START FROM NOW ON.", 2, INK);
        p.centered(y + 340, b"YOU CAN STILL GO BACK.", 2, INK);
        return prompt_keys(p, b"NOT NOW", b"KEEP");
    }
    if trusted::is_owner_cap(ask.cap) {
        let tried = ask.cap == trusted::CAP_OWNER_TRY;
        let lead: &[u8] = if tried { b"TRY A SYSTEM FROM" } else { b"INSTALL A SYSTEM FROM" };
        p.centered(y + 90, lead, 3, INK);
        p.centered(y + 130, mac_name(ask), 4, INK);
        p.centered(y + 195, b"CODE", 3, INK);
        p.centered(y + 230, &ask.key, 7, ACCENT);
        if tried {
            p.centered(y + 310, b"IT RUNS ONCE. RESTARTING AGAIN GOES BACK.", 2, INK);
            p.centered(y + 340, b"FILES YOU CHANGE STAY.", 2, INK);
            return prompt_keys(p, b"DENY", b"ALLOW");
        }
        p.centered(y + 310, b"IT REPLACES VIOLETOS ON THIS PHONE.", 2, INK);
    } else if ask.cap == trusted::CAP_USB {
        p.centered(y + 120, b"TURN ON", 4, INK);
        p.centered(y + 170, b"USB ACCESS", 4, INK);
        p.centered(y + 260, b"A COMPUTER CAN THEN SEE AND TAP", 3, INK);
        p.centered(y + 300, b"THE SCREEN AND INSTALL APPS.", 3, INK);
        return prompt_keys(p, b"DENY", b"ALLOW");
    } else {
        p.centered(y + 120, b"GO BACK TO THE", 4, INK);
        p.centered(y + 170, b"PREVIOUS SYSTEM", 4, INK);
        p.centered(y + 310, b"THE PHONE RESTARTS.", 2, INK);
    }
    p.centered(y + 340, b"YOUR FILES STAY.", 2, INK);
    prompt_keys(p, b"DENY", b"ALLOW");
}

/// A prompt's two buttons, as `prompt_hit` judges them.
fn prompt_keys<B: Hardware>(p: &mut Pen<B>, deny: &[u8], allow: &[u8]) {
    for (b, label, bg, ink) in [(trusted::DENY, deny, BG, INK), (trusted::ALLOW, allow, ACCENT, BG)] {
        let [x, by, w, bh] = trusted::prompt_rect(b);
        p.rect(x, by, w, bh, bg);
        let tw = label.len() as u32 * 24 - 4;
        p.text(x + (w - tw) / 2, by + (bh - 28) / 2, label, 4, ink);
    }
}

/// The Mac an owner's system comes from, as a prompt names it.
fn mac_name(ask: &Ask) -> &[u8] {
    if ask.len == 0 { b"a Mac" } else { ask.title() }
}

/// What a pairing prompt says of the code, in two lines.
fn pair_lines(kind: u8) -> (&'static [u8], &'static [u8]) {
    match kind {
        trusted::PAIR_NUMERIC => (b"PAIR ONLY IF THE OTHER", b"DEVICE SHOWS THIS CODE"),
        trusted::PAIR_PASSKEY => (b"TYPE THIS CODE ON IT", b"THEN PRESS ITS ENTER KEY"),
        _ => (b"IT SHOWS NO CODE: PAIR ONLY", b"IF YOU ARE PAIRING IT NOW"),
    }
}

/// Studio's card and keys (black and #f0f0f0) and its print; a pairing's figures in rgb(15 15 15).
const PAPER: u32 = 0xffff_ffff;
const BLACK: u32 = 0xff00_0000;
const GREY: u32 = 0xfff0_f0f0;
const FIGURE_INK: u32 = 0xff0f_0f0f;
/// Why it asks, in black at 56 % (`.sy-ask-why`: rgb(0 0 0 / .56)).
const WHY_SHARE: u32 = 143;
/// The band while the system asks: --fp-system rgb(28 28 28) and --fp-on-system rgb(240 240 240)
/// as the reference shows them, under the sheet's scrim (black at 18 %): 23 and 197.
const SYSTEM_INK: u32 = 0xff17_1717;
const SYSTEM_PRINT: u32 = 0xffc5_c5c5;
const DONT_ALLOW: &[u8] = b"Don\x92t allow";
/// What trying a system means.
#[cfg(band_over_app)]
const TRY_WHY: &[u8] = b"It starts at the next restart. The one after brings back the system you have now. Files you change stay.";

/// The type (prompt_type.rs): the question 17/22, why 14/20, the keys 15/20, the band's 14/20,
/// a pairing's figures 50/52 (tracked 0.02 em, 2 px). The reference's Inter Variable sets its
/// optical size to the type's, which is narrower than the phone's Inter (the same at 14 for one
/// word, `System` 49.11 both): the pen's steps are narrowed to the widths it measures
/// (owner-ask-location, owner-ask-install, owner-pair: the question's lines 2.7 % narrower, why's
/// 1.7 %, the keys' words 2.0 %).
#[cfg(band_over_app)]
const QUESTION: prompt_type::Face = prompt_type::face(0).narrow(973);
#[cfg(band_over_app)]
const WHY: prompt_type::Face = prompt_type::face(1).narrow(983);
#[cfg(band_over_app)]
const KEY: prompt_type::Face = prompt_type::face(2).narrow(980);
#[cfg(band_over_app)]
const BAND: prompt_type::Face = prompt_type::face(1);
#[cfg(band_over_app)]
const FIGURES: prompt_type::Face = prompt_type::face(3).track(32);

/// A prompt in Studio (Faceplate os/system.js `allow` and `pairPrompt`, os/looks.css `.sy-ask`;
/// handoff/screens/owner-ask-* and owner-pair): the app under a scrim of black at 18 % (`scrim`:
/// laid once, as the prompt comes), a white card with corners of 27 at the foot, in it the app's
/// picture (the rough marker's, at rest: prompt_type.rs; none for an app the atlas has none of),
/// the question, why the app asks (its manifest's `why:`, given with the prompt; for an app the
/// agent installed, that it did), and the keys one under the other, the one that allows black
/// (trusted.rs `studio_rect`). A pairing's is the same card: the Bluetooth rune, "Pair with Braun
/// LE 1?", why, the figures in two threes, Pair and Cancel.
#[cfg(band_over_app)]
fn studio_prompt<B: Hardware>(p: &mut Pen<B>, ask: &Ask, scrim: bool, lift: u32) -> u32 {
    if scrim {
        lay_scrim(p);
    }
    let mut line = [0u8; 96];
    if ask.cap == trusted::CAP_OWNER_OS {
        let n = join(&mut line, &[b"Install a system from ", mac_name(ask), b"?"]);
        return studio_card(p, false, &line[..n], b"It replaces VioletOS on this phone. Your files stay.", None, Some(&ask.key), [b"Allow", DONT_ALLOW], lift);
    }
    if ask.cap == trusted::CAP_OWNER_TRY {
        let n = join(&mut line, &[b"Try a system from ", mac_name(ask), b"?"]);
        return studio_card(p, false, &line[..n], TRY_WHY, None, Some(&ask.key), [b"Allow", DONT_ALLOW], lift);
    }
    if ask.cap == trusted::CAP_OS_KEEP {
        return studio_card(p, false, b"Keep this system?", b"It will start from now on. You can still go back in Settings.", None, None, [b"Keep", b"Not now"], lift);
    }
    if ask.cap == trusted::CAP_USB {
        return studio_card(p, false, b"Turn on USB access?", b"A computer on the cable can then see the screen, tap it and install apps.", None, None, [b"Allow", DONT_ALLOW], lift);
    }
    if ask.cap == trusted::CAP_OS_BACK {
        return studio_card(p, false, b"Go back to the previous system?", b"The phone restarts. Your files stay.", None, None, [b"Allow", DONT_ALLOW], lift);
    }
    let pair = ask.cap == trusted::CAP_PAIR;
    let title: &[u8] = if ask.len == 0 { if pair { b"a device" } else { b"an app" } } else { ask.title() };
    if pair {
        // (9 Dec, the owner: "the pair screen should look like the allow screen ... not three
        // pills, but two")
        let shown = ask.kind != trusted::PAIR_JUST_WORKS && ask.code.iter().all(|c| c.is_ascii_digit());
        let n = join(&mut line, &[b"Pair with ", title, b"?"]);
        return studio_card(p, false, &line[..n], pair_why(ask.kind), prompt_type::picture(b"bluetooth"), shown.then_some(&ask.code[..]), [b"Pair", b"Cancel"], lift);
    }
    // "Allow Compass to use where you are?" (the design's sentence, trusted.rs `cap_words`); the
    // agent's screen shares are asked of the agent
    let words = trusted::cap_words(ask.cap).unwrap_or("").as_bytes();
    let n = if trusted::is_screen_share_cap(ask.cap) { join(&mut line, &[b"Allow the paired agent to ", words, b"?"]) } else { join(&mut line, &[b"Allow ", title, b" to ", words, b"?"]) };
    let why: &[u8] = if ask.installed || ask.len == 0 { b"Installed by the Violet agent." } else { ask.why() };
    let picture = if ask.installed { None } else { ask.picture().and_then(prompt_type::picture) };
    studio_card(p, false, &line[..n], why, picture, None, [b"Allow", DONT_ALLOW], lift)
}

/// What the screenshot's confirmation asks in Studio: the question, why, and its two keys.
#[cfg(band_over_app)]
fn snapshot_words(ongoing: bool) -> (&'static [u8], &'static [u8], [&'static [u8]; 2]) {
    if ongoing {
        (b"Allow the paired agent to take screenshots?", b"Turn it off in Settings.", [b"Allow", DONT_ALLOW])
    } else {
        (b"Share one screenshot?", b"Send the screen you just saw to your paired Violet agent.", [b"Share", b"Cancel"])
    }
}

/// Studio's card for the question that is up, standing `lift` device px under its place, with no
/// scrim and nothing under it cleared: a prompt (`ask`), or with None the screenshot's confirmation
/// (`ongoing` as `snapshot_prompt`'s). Returns the card's top at its place. Display draws it strip
/// by strip as it comes in (server.rs `ask_frame`): each piece of it is drawn only into the rows of
/// the pen's clip.
#[cfg(band_over_app)]
pub fn studio_ask<B: Hardware>(p: &mut Pen<B>, ask: Option<&Ask>, ongoing: bool, lift: u32) -> u32 {
    match ask {
        Some(ask) => studio_prompt(p, ask, false, lift),
        None => {
            let (ask, why, keys) = snapshot_words(ongoing);
            studio_card(p, false, ask, why, None, None, keys, lift)
        }
    }
}

/// Why a pairing is asked, in the design's words (os/system.js `pairPrompt`).
#[cfg(band_over_app)]
fn pair_why(kind: u8) -> &'static [u8] {
    match kind {
        trusted::PAIR_NUMERIC => b"Pair only if the other device shows these figures.",
        trusted::PAIR_PASSKEY => b"Type these figures on it, then press its Enter key.",
        _ => b"It shows no figures. Pair only if you are pairing it now.",
    }
}

/// The card's picture: 64 square (os/looks.css `.sy-ask fp-dots` size lg), in #3a3a3a.
const PICTURE: u32 = 128;
const PICTURE_INK: u32 = 0xff3a_3a3a;

/// Studio's card for a question (Faceplate os/looks.css `.sy-ask`, the settled sheet): white, 24
/// from the sides, round by 27, standing 12 above the foot, 32 over what is in it (device px
/// twice these). From the foot up: the two keys (trusted.rs `studio_rect`, the first black), 28
/// over them a pairing's figures (50/52, in two threes 12 + 12 apart, `.sy-code`), 20 over those
/// why (14/20, in black at 56 %, 264 wide), 8 over that the question (17/22, 272 wide), each line
/// centred, and 20 over it the picture (64). `scrim`: lay black at 18 % over what is under it
/// first.
/// `lift`: the card and all on it stand this far under their place (coming in: Display's
/// `ask_frame`). Returns the card's top at its place.
#[cfg(band_over_app)]
#[allow(clippy::too_many_arguments)]
fn studio_card<B: Hardware>(p: &mut Pen<B>, scrim: bool, ask: &[u8], why: &[u8], picture: Option<usize>, code: Option<&[u8]>, keys: [&[u8]; 2], lift: u32) -> u32 {
    if scrim {
        lay_scrim(p);
    }
    let (asked, nq) = QUESTION.wrap(ask, 544);
    let (said, nw) = WHY.wrap(why, 528);
    let [_, key_y, _, _] = trusted::studio_rect(trusted::ALLOW);
    let mut bottom = key_y - 56;
    let code_y = bottom - FIGURES.line;
    if code.is_some() {
        bottom = code_y - 40;
    }
    let why_y = bottom - nw as u32 * WHY.line;
    if nw > 0 {
        bottom = why_y - 16;
    }
    let ask_y = bottom - nq as u32 * QUESTION.line;
    bottom = ask_y;
    let picture_y = bottom - 40 - PICTURE;
    if picture.is_some() {
        bottom = picture_y;
    }
    let top = bottom - 64;
    if lift >= H - top {
        return top;
    }
    // (lowered: everything on the card stands `lift` further down; the pen clips what is past
    // the screen's foot)
    let (picture_y, ask_y, why_y, code_y) = (picture_y + lift, ask_y + lift, why_y + lift, code_y + lift);
    round_rect(p, 24, top + lift, 672, 1576 - top, PAPER);
    if let Some(at) = picture {
        prompt_type::draw_picture(p, at, (W - PICTURE) / 2, picture_y, PICTURE, PICTURE_INK);
    }
    for (i, &(a, b)) in asked[..nq].iter().enumerate() {
        QUESTION.centre(p, ask_y + i as u32 * QUESTION.line, &ask[a..b], BLACK, 256);
    }
    for (i, &(a, b)) in said[..nw].iter().enumerate() {
        WHY.centre(p, why_y + i as u32 * WHY.line, &why[a..b], BLACK, WHY_SHARE);
    }
    if let Some(code) = code.filter(|c| c.len() != 6) {
        // a key's code (letters too, which the figures have none of): a line of the question's type
        let mut line = [0u8; 32];
        let n = join(&mut line, &[b"Your Mac shows ", code]);
        QUESTION.centre(p, code_y + (FIGURES.line - QUESTION.line) / 2, &line[..n], BLACK, 256);
    } else if let Some(code) = code {
        // the two threes, 24 apart (the flex gap 12 on each side of the empty span)
        let (one, two) = (&code[..3], &code[3..]);
        let (w1, w2) = (FIGURES.width(one) as i32, FIGURES.width(two) as i32);
        let x = (W * 16) as i32 / 2 - (w1 + 48 * 16 + w2) / 2;
        FIGURES.print(p, x, code_y, one, FIGURE_INK, 256);
        FIGURES.print(p, x + w1 + 48 * 16, code_y, two, FIGURE_INK, 256);
    }
    for (b, label) in [trusted::ALLOW, trusted::DENY].into_iter().zip(keys) {
        studio_key(p, b, label, lift);
    }
    top
}

/// One of Studio's keys (63 high, round by 19): Allow's black with white print, the other grey;
/// its word 15/20 in the middle, its line box half a px down from the key's 21.5 (the reference
/// prints it there: owner-ask-location's Allow inked from 1352 to 1374, its key from 1300).
#[cfg(band_over_app)]
fn studio_key<B: Hardware>(p: &mut Pen<B>, b: u8, label: &[u8], lift: u32) {
    let [x, y, w, h] = trusted::studio_rect(b);
    let y = y + lift;
    if y >= H {
        return;
    }
    let allow = b == trusted::ALLOW;
    round_rect(p, x, y, w, h, if allow { BLACK } else { GREY });
    KEY.centre(p, y + (h - KEY.line) / 2 + 1, label, if allow { PAPER } else { BLACK }, 256);
}

/// Black at 18 % over the app (Studio's `--fp-scrim`), the band's rows too: its line is drawn
/// over it in ink (`band_studio`), and the rows over and under that line are the app's.
#[cfg(band_over_app)]
fn lay_scrim<B: Hardware>(p: &mut Pen<B>) {
    for y in 0..H {
        if let Some((_, d)) = p.span(y, 0, W) {
            for px in d {
                *px = status_band::mix(*px, BLACK, 0.18);
            }
        }
    }
}

/// A box with Studio's corners, 27 for a card and 19 for a key (device px 54 and 38; a box over
/// 128 high is a card), each row's ends smoothed by how much of their pixel the curve covers.
#[cfg(band_over_app)]
fn round_rect<B: Hardware>(p: &mut Pen<B>, x: u32, y: u32, w: u32, h: u32, color: u32) {
    let r = if h > 128 { 54 } else { 38 };
    let c = p.clip;
    for k in 0..h {
        // (only the rows of the pen's clip: a card coming in is drawn a strip at a time)
        if y + k < c.y0 || y + k >= c.y1 {
            continue;
        }
        let m = k.min(h - 1 - k);
        let d = if m < r { (r - m) as f32 - 0.5 } else { 0.0 };
        let inset = r as f32 - sqrtf((r * r) as f32 - d * d);
        let i = inset as u32;
        p.rect(x + i + 1, y + k, w - 2 * i - 2, 1, color);
        for ex in [x + i, x + w - 1 - i] {
            if let Some(px) = p.px(ex as i32, (y + k) as i32) {
                *px = status_band::mix(*px, color, 1.0 - (inset - i as f32));
            }
        }
    }
}

/// Composite a straight-alpha overlay pixel `ov` (`0xAARRGGBB`) over opaque `bg`.
pub fn overlay_blend(bg: u32, ov: u32) -> u32 {
    status_band::source_over(0xff00_0000 | bg, ov, ov >> 24)
}

/// `parts` one after another into `out`; how many bytes.
fn join(out: &mut [u8], parts: &[&[u8]]) -> usize {
    let mut n = 0;
    for part in parts {
        for &b in part.iter() {
            if n < out.len() {
                out[n] = b;
                n += 1;
            }
        }
    }
    n
}
