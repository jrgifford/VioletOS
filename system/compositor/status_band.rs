//! Rasterize the protected status bar using the same design tokens as Home.
use super::{Hardware, Pen, VoiceRender, BAND_H, W};
#[allow(dead_code)]
#[path = "../../apps/lib/violet/src/faceplate/tokens.rs"]
mod tokens;
pub use self::tokens::theme::ash::light as colors;
/// The droplet's three dots outside Studio: the accent (in Studio they are white).
pub const DOTS_ACCENT: u32 = colors::ACCENT;

/// tools/build_faceplate_band.py: a 24-byte header, then the time's figures and colon, the Wi-Fi
/// arcs, the battery's figures, the words "LTE" and "No SIM" and the charging bolt (see the tool
/// for the layout).
const ATLAS: &[u8] = include_bytes!("faceplate-band.alpha");
const SCALE: f32 = tokens::device::HANDSET.scale;
const INSET: u32 = (tokens::layout::INSET * SCALE) as u32;
const GAP: u32 = (tokens::space::S8 * SCALE) as u32;
const fn byte(i: usize) -> usize {
    ATLAS[i] as usize
}
const fn half(i: usize) -> u32 {
    ATLAS[i] as u32 | (ATLAS[i + 1] as u32) << 8
}
const _: () = assert!(ATLAS[0] == b'F' && ATLAS[1] == b'B' && ATLAS[2] == b'A' && ATLAS[3] == b'3', "faceplate-band.alpha: run tools/build_faceplate_band.py");
/// The time (bars.js: caption at the scale 'small', 12/16, tabular figures): each figure's cell
/// and the advance of a figure and of the colon, in sixteenths of a device px.
const TIME_W: usize = byte(4);
const TIME_H: usize = byte(5);
const TIME_ADV: u32 = half(6);
const COLON_ADV: u32 = half(8);
/// The battery's number (`.bat b`: fine, 10/12, tabular).
const FINE_W: usize = byte(10);
const FINE_H: usize = byte(11);
const FINE_ADV: u32 = half(12);
/// Wi-Fi's three arcs (bars.js `.wifi`, 15 x 11), the words in the fine type (their strips end
/// where their advance ends; "LTE"'s advance in sixteenths), and the bolt (6 x 8, its cell's top
/// BOLT_Y rows under the fine line box's).
const WIFI_W: usize = byte(14);
const WIFI_H: usize = byte(15);
const LTE_W: usize = byte(16);
const NOSIM_W: usize = byte(17);
const BOLT_W: usize = byte(18);
const BOLT_H: usize = byte(19);
const BOLT_Y: u32 = byte(20) as u32;
const LTE_ADV: u32 = half(21);
const TIME_AT: usize = 24;
const WIFI_AT: usize = TIME_AT + 11 * TIME_W * TIME_H;
const FINE_AT: usize = WIFI_AT + WIFI_W * WIFI_H;
const LTE_AT: usize = FINE_AT + 10 * FINE_W * FINE_H;
const NOSIM_AT: usize = LTE_AT + LTE_W * FINE_H;
const BOLT_AT: usize = NOSIM_AT + NOSIM_W * FINE_H;
const _: () = assert!(BOLT_AT + BOLT_W * BOLT_H == ATLAS.len(), "faceplate-band.alpha: run tools/build_faceplate_band.py");
/// The battery (bars.js `.bat`): its body in device px at its least (two figures, not charging:
/// 28 wide, owner-band-cell 306,10 28x12), the nub 1 px right of it (2x4, its right corners
/// round by 1), and the share of the ink its body and nub are printed in (`color-mix(currentColor
/// 46%)`). (9 Dec, faceplate e5e53c9, the owner: "the battery is not showing the percentage text
/// with enough white space left and right") the pill is as wide as its figure and 4 on each side
/// of it, never under 28 (`battery_box`); its right end stays.
pub const BATTERY: (u32, u32, u32, u32) = (BATTERY_RIGHT - BATTERY_LEAST, 20, BATTERY_LEAST, (tokens::space::S12 * SCALE) as u32);
const BATTERY_RIGHT: u32 = W - INSET - (tokens::space::S2 * SCALE) as u32;
const BATTERY_LEAST: u32 = (28.0 * SCALE) as u32;
const BATTERY_PAD: f32 = tokens::space::S4 * SCALE;
const BATTERY_CORNER: f32 = tokens::radius::INNER * SCALE;
const BATTERY_SOFT: f32 = 0.46;
/// Wi-Fi's top row (the svg's 11 in the middle of the band's 32, at 10.5: Chrome draws it from
/// 11); its left edge is 8 left of the battery's (owner-band-nosim: 282.64 by a battery 28.36
/// wide).
const WIFI_Y: u32 = 22;

/// How many figures the charge is printed in.
fn figures(pct: u32) -> u32 {
    if pct >= 100 { 3 } else if pct >= 10 { 2 } else { 1 }
}

/// The battery's body for a charge of `pct`, charging or not (device px; its left edge where
/// the width puts it): the figures (after the bolt and 1 px while charging) and 4 each side,
/// never under 28, its right end where it always is (owner-band-nosim: 305.64, 28.36 wide, at
/// 45 % charging).
/// (9 Dec, the owner: "the battery icon should look more sleek, kinda stretched right now"; faceplate
/// os/looks.css `--bat-*`) Studio's battery: the iPhone's shape, a fixed 25 x 12 with a 4 corner.
pub const STUDIO_BATTERY_W: f32 = 25.0 * SCALE;
pub const STUDIO_BATTERY_CORNER: f32 = 4.0 * SCALE;
pub fn battery_box_in(pct: u32, charging: bool, studio: bool) -> (f32, f32, f32, f32) {
    if studio {
        return (BATTERY_RIGHT as f32 - STUDIO_BATTERY_W, BATTERY.1 as f32, STUDIO_BATTERY_W, BATTERY.3 as f32);
    }
    battery_box(pct, charging)
}
pub fn battery_box(pct: u32, charging: bool) -> (f32, f32, f32, f32) {
    // (9 Dec, the owner: "when the phone is charging it should only show the charging icon, not
    // the percentage"; faceplate b81749f) charging: the bolt alone in it
    let content = if charging { BOLT_W as f32 } else { (figures(pct) * FINE_ADV) as f32 / 16.0 };
    let w = (content + 2.0 * BATTERY_PAD).max(BATTERY_LEAST as f32);
    (BATTERY_RIGHT as f32 - w, BATTERY.1 as f32, w, BATTERY.3 as f32)
}
/// The band's status word past the minute, Wi-Fi, the battery and the signal (runtime/open/
/// trusted_ui.rs `band_status`): the data goes over the mobile network, LTE (bars.js `net`); the
/// battery is charging (`charging`: the bolt); the radio has no SIM (`nosim`: the words).
pub const ST_LTE: u32 = 1 << 28;
pub const ST_CHARGING: u32 = 1 << 29;
pub const ST_NO_SIM: u32 = 1 << 30;
/// A charge this low or lower fills in the one red (bars.js `low`, --fp-color-red-base).
pub const LOW: u32 = 15;
/// Studio's print (rgb 15 15 15) and its battery's number, white as its ground.
pub const STUDIO_INK: u32 = 0xff0f_0f0f;
const STUDIO_NUMBER: u32 = 0xffff_ffff;
/// The light print, over what is dark.
pub const LIGHT_INK: u32 = 0xfff2_f1ec;

/// The design's own easing for colour, opacity and size, cubic-bezier(0.2, 0, 0, 1) (faceplate
/// spring.rs `ease`): the bezier's x(s) = t found by halving, then y(s). Strong from the start,
/// a long soft end; never the symmetric smoothstep.
pub fn ease_out(t: f32) -> f32 {
    bezier(t, (0.2, 0.0, 0.0, 1.0))
}

/// cubic-bezier(x1, y1, x2, y2) at `t`: x(s) = t found by halving, then y(s).
#[inline(never)]
pub fn bezier(t: f32, (x1, y1, x2, y2): (f32, f32, f32, f32)) -> f32 {
    if t <= 0.0 {
        return 0.0;
    }
    if t >= 1.0 {
        return 1.0;
    }
    let bez = |s: f32, a: f32, b: f32| 3.0 * (1.0 - s) * (1.0 - s) * s * a + 3.0 * (1.0 - s) * s * s * b + s * s * s;
    let (mut lo, mut hi) = (0.0f32, 1.0f32);
    for _ in 0..20 {
        let mid = (lo + hi) * 0.5;
        if bez(mid, x1, x2) < t { lo = mid } else { hi = mid }
    }
    bez((lo + hi) * 0.5, y1, y2)
}

/// `under` with `ink` laid over it by `a` (0..255).
/// Straight-alpha Porter-Duff `source-over`: `rgb` (bits 23:0) at coverage `sa` (`0..=255`)
/// laid over `dst` (`0xAARRGGBB`). Opaque `dst` (`da == 255`) takes the fast path identical to
/// opaque blending; transparent `dst` (`da == 0`) emits straight coverage ARGB8888 for MDSS DPU.
pub(super) fn source_over(dst: u32, rgb: u32, sa: u32) -> u32 {
    if sa == 0 {
        return dst;
    }
    let rgb = rgb & 0x00ff_ffff;
    let da = dst >> 24;
    if sa >= 255 || da == 0 {
        return (sa.min(255) << 24) | rgb;
    }
    if da == 255 {
        let ch = |s: u32| ((((dst >> s) & 255) * (255 - sa) + ((rgb >> s) & 255) * sa + 127) / 255) << s;
        return 0xff00_0000 | ch(16) | ch(8) | ch(0);
    }
    let w_src = sa * 255;
    let w_dst = da * (255 - sa);
    let w_sum = w_src + w_dst;
    let out_a = ((w_sum + 127) / 255).clamp(1, 255);
    let half = w_sum / 2;
    let ch = |s: u32| ((((rgb >> s) & 255) * w_src + ((dst >> s) & 255) * w_dst + half) / w_sum).min(255) << s;
    (out_a << 24) | ch(16) | ch(8) | ch(0)
}

fn source_over_256(dst: u32, rgb: u32, w: u32) -> u32 {
    if w == 0 {
        return dst;
    }
    let rgb = rgb & 0x00ff_ffff;
    let da = dst >> 24;
    if w >= 256 || da == 0 {
        let a = if w >= 256 { 255 } else { ((w * 255 + 128) >> 8).max(1) };
        return (a << 24) | rgb;
    }
    if da == 255 {
        let ch = |s: u32| ((((dst >> s) & 255) * (256 - w) + ((rgb >> s) & 255) * w) >> 8) << s;
        return 0xff00_0000 | ch(16) | ch(8) | ch(0);
    }
    source_over(dst, rgb, (w * 255 + 128) >> 8)
}

fn blend(under: u32, ink: u32, a: u32) -> u32 {
    source_over(under, ink, a)
}

/// The atlas cell at `at` (w x h) laid over what is under it in `ink` at `share` (of 256), its
/// first row at screen row y and its first column at x, as far as the pen's clip lets it.
fn glyph_over(p: &mut Pen<impl Hardware>, at: usize, w: usize, h: usize, x: u32, y: u32, ink: u32, share: u32) {
    let (y0, y1) = (y.max(p.clip.y0), (y + h as u32).min(p.clip.y1));
    for sy in y0..y1 {
        let row = at + (sy - y) as usize * w;
        let Some((first, d)) = p.span(sy, x, x + w as u32) else { continue };
        let skip = (first - x) as usize;
        for (i, px) in d.iter_mut().enumerate() {
            let a = ATLAS.get(row + skip + i).copied().unwrap_or(0) as u32 * share >> 8;
            if a != 0 {
                *px = blend(*px, ink, a);
            }
        }
    }
}

#[path = "voice_corners.rs"]
mod voice_corners;
pub use voice_corners::{VoiceStyle, CORNER_ROWS};

#[derive(Clone, Copy)]
pub struct HeaderColors {
    pub left: u32,
    pub accent: u32,
    pub right: u32,
    pub fade: Option<u32>,
}

impl HeaderColors {
    pub const INITIAL: Self = Self { left: colors::INK_1, accent: colors::ACCENT, right: colors::INK_1, fade: None };
}

fn near_accent(rgb: u32) -> bool {
    [0, 8, 16].iter().all(|shift| ((rgb >> shift) & 255u32).abs_diff((colors::ACCENT >> shift) & 255) < 76)
}

/// Resolve each end against the *current* app or transition. A Studio soft edge is safe
/// only on surfaces close to the selected paper. Never tint a game toward Home just
/// because the two happen to be on the same side of the light/dark threshold.
pub fn header_colors(mut under: impl FnMut(u32, u32) -> u32, last: HeaderColors, studio: bool, ground: Option<u32>) -> HeaderColors {
    let paper = ground.unwrap_or(STUDIO_NUMBER);
    let mut matched = 0;
    let mut orange = 0;
    let mut total = 0;
    let mut sample = |start: u32, previous| {
        let mut sum = 0;
        let mut count = 0;
        for y in (GAP..GAP + 32).step_by(4) {
            for x in (start..start + 288).step_by(8) {
                let rgb = under(x, y);
                sum += luma(rgb);
                count += 1;
                if start == 0 && near_accent(rgb) {
                    orange += 1;
                }
                if studio && [0, 8, 16].iter().all(|shift| ((rgb >> shift) & 255u32).abs_diff((paper >> shift) & 255) <= 24) {
                    matched += 1;
                }
            }
        }
        total += count;
        contrast(sum / count, previous)
    };
    let left = sample(0, last.left);
    let right = sample(W - 288, last.right);
    let accent = if orange * 8 >= total { left } else { colors::ACCENT };
    HeaderColors { left, accent, right, fade: (studio && matched * 4 >= total * 3).then_some(paper) }
}

/// Light print where what lies under the band is dark, dark print where it is light: the mean
/// luma of every 4th row of 16..48 at every 8th column, `under(x, y)` saying what lies there (the
/// app's own pixels with the liquid over them, worked out once a print: never read back from
/// scanout). It changes side only a margin past the middle (`last`: the print it is in now), so
/// a mid grey scrolled under it cannot flip it from frame to frame.
pub fn band_ink(mut under: impl FnMut(u32, u32) -> u32, last: u32) -> u32 {
    let (mut sum, mut n) = (0u32, 0u32);
    for y in (GAP..GAP + 32).step_by(4) {
        for x in (0..W).step_by(8) {
            sum += luma(under(x, y));
            n += 1;
        }
    }
    contrast(sum / n.max(1), last)
}

fn contrast(mean: u32, last: u32) -> u32 {
    let light = (last & 0x00ff_ffff) == (LIGHT_INK & 0x00ff_ffff);
    if mean < if light { 140 } else { 116 } { LIGHT_INK } else { colors::INK_1 }
}

/// Preferred foreground ink for an opaque background `bg`.
pub fn ink_for(bg: u32, studio: bool) -> u32 {
    if luma(bg) < 128 {
        if studio { STUDIO_NUMBER } else { LIGHT_INK }
    } else if studio {
        STUDIO_INK
    } else {
        colors::INK_1
    }
}

/// The battery's number in the band's ground (bars.js `.bat b { color: var(--fp-chassis) }`):
/// uses `ground` when its lightness matches the pill's contrast side, falling back to light/dark defaults.
pub fn number_ink_on(ink: u32, ground: Option<u32>) -> u32 {
    let dark_pill = luma(ink) < 128;
    if let Some(g) = ground {
        let rgb = 0xff00_0000 | g;
        if dark_pill == (luma(rgb) >= 128) {
            return rgb;
        }
    }
    if dark_pill { colors::CHASSIS } else { tokens::theme::ash::dark::CHASSIS }
}

/// The battery's number in the band's ground (bars.js `.bat b { color: var(--fp-chassis) }`):
/// the light ground under dark print, the dark ground under light print.
pub fn number_ink(ink: u32) -> u32 {
    number_ink_on(ink, None)
}

/// The time, h:mm without a leading nought, from the band's inset: tabular figures, each at
/// the whole device px nearest its place (the reference's text lands within half a px of it).
fn time(p: &mut Pen<impl Hardware>, minute: u32, ink: u32) {
    let (hour, minute) = (minute / 60, minute % 60);
    let chars = [(hour / 10) as u8, (hour % 10) as u8, 10, (minute / 10) as u8, (minute % 10) as u8];
    let mut pen = INSET * 16;
    for &c in &chars[if hour >= 10 { 0 } else { 1 }..] {
        glyph_over(p, TIME_AT + c as usize * TIME_W * TIME_H, TIME_W, TIME_H, (pen + 8) / 16, GAP, ink, 256);
        pen += if c == 10 { COLON_ADV } else { TIME_ADV };
    }
}

/// How much of the pixel whose middle is (cx, cy) lies inside the box (x, y, w, h) whose left
/// corners are round by `rl` and right ones by `rr`.
fn round_cover(x: f32, y: f32, w: f32, h: f32, rl: f32, rr: f32, cx: f32, cy: f32) -> f32 {
    // (a square corner is taken as round by half a px: at 0 a pixel inside covered only half)
    let r = if cx < x + w / 2.0 { rl } else { rr }.min(w / 2.0).min(h / 2.0).max(0.5);
    let qx = (x + r - cx).max(cx - (x + w - r)).max(0.0);
    let qy = (y + r - cy).max(cy - (y + h - r)).max(0.0);
    let outside = super::sqrtf(qx * qx + qy * qy) - r;
    let edge = (cx - x).min(x + w - cx).min(cy - y).min(y + h - cy);
    (0.5 - outside).clamp(0.0, 1.0).min((edge + 0.5).clamp(0.0, 1.0))
}

/// The battery (bars.js `.bat`): its body in the ink at 46 %, the charge filled in the whole
/// ink as far as it goes (cut by the body's round corners: `.bat i { overflow: hidden }`), or at
/// LOW and under in the one red (`low`), the nub 1 px right of it in the ink at 46 %, and the
/// number in `number`, in the middle, after the bolt while charging (`.bat b svg`, 1 px before
/// the figures). `corner`: Studio's battery is round at its ends.
pub(super) fn battery(p: &mut Pen<impl Hardware>, pct: u32, ink: u32, number: u32, charging: bool, corner: f32, studio: bool) {
    let (x, y, w, h) = battery_box_in(pct, charging, studio);
    let (bx, by, bh) = (x as u32, y as u32, h as u32);
    // (`.bat i::before { width: var(--lvl) }`: Chrome ends it on a whole logical px)
    let level = x + (((w / SCALE) * pct.min(100) as f32 / 100.0 + 0.5) as u32) as f32 * SCALE;
    let ink = ink & 0x00ff_ffff;
    let fill = if pct <= LOW { tokens::color::RED_BASE } else { ink };
    let (nx, ny, nw, nh) = (x + w + SCALE, y + h / 2.0 - 2.0 * SCALE, 2.0 * SCALE, 4.0 * SCALE);
    for py in by.max(p.clip.y0)..(by + bh).min(p.clip.y1) {
        let Some((first, d)) = p.span(py, bx, (nx + nw) as u32 + 1) else { continue };
        for (i, px) in d.iter_mut().enumerate() {
            let (cx, cy) = ((first + i as u32) as f32 + 0.5, py as f32 + 0.5);
            let body = round_cover(x, y, w, h, corner, corner, cx, cy);
            if body > 0.0 {
                let lit = (level - (cx - 0.5)).clamp(0.0, 1.0);
                *px = mix(mix(*px, ink, body * BATTERY_SOFT), fill, body * lit);
            } else {
                let a = BATTERY_SOFT * round_cover(nx, ny, nw, nh, 0.0, SCALE, cx, cy);
                if a > 0.0 {
                    *px = mix(*px, ink, a);
                }
            }
        }
    }
    let mut digits = [0u8; 3];
    let n = figures(pct) as usize;
    let mut v = pct.min(100);
    for k in (0..n).rev() {
        digits[k] = (v % 10) as u8;
        v /= 10;
    }
    if charging {
        // the bolt alone, in the middle (no figures while it charges)
        let at = ((x + w / 2.0) * 16.0 + 0.5) as u32 - (BOLT_W as u32 * 16) / 2;
        glyph_over(p, BOLT_AT, BOLT_W, BOLT_H, (at + 8) / 16, by + BOLT_Y, number, 256);
        return;
    }
    let mut pen = ((x + w / 2.0) * 16.0 + 0.5) as u32 - (n as u32 * FINE_ADV) / 2;
    for &c in &digits[..n] {
        glyph_over(p, FINE_AT + c as usize * FINE_W * FINE_H, FINE_W, FINE_H, (pen + 8) / 16, by, number, 256);
        pen += FINE_ADV;
    }
}

/// The mobile signal (bars.js `.cell`): four bars 3 wide and 1.5 apart, 4, 6, 8 and 10 high,
/// standing on the band's row 21 (logical), round by 1; `lit` of them in the ink, the others at
/// 25 %. `right`: where the last bar ends (device px). Each bar starts at the whole logical px
/// nearest its place, as Chrome draws them (owner-band-cell: 264, 268, 273, 277).
fn signal(p: &mut Pen<impl Hardware>, right: f32, lit: u32, ink: u32) {
    let ink = ink & 0x00ff_ffff;
    let foot = 21 * SCALE as u32;
    for k in 0..4u32 {
        let at = right / SCALE - (4.0 * 3.0 + 3.0 * 1.5) + k as f32 * 4.5;
        let x = (at + 0.5) as u32 * SCALE as u32;
        let (w, h) = (3 * SCALE as u32, (4 + 2 * k) * SCALE as u32);
        let share = if k < lit { 1.0 } else { 0.25 };
        for py in (foot - h).max(p.clip.y0)..foot.min(p.clip.y1) {
            let Some((first, d)) = p.span(py, x, x + w) else { continue };
            for (i, px) in d.iter_mut().enumerate() {
                let a = round_cover(x as f32, (foot - h) as f32, w as f32, h as f32, SCALE, SCALE, (first + i as u32) as f32 + 0.5, py as f32 + 0.5) * share;
                if a > 0.0 {
                    *px = mix(*px, ink, a);
                }
            }
        }
    }
}

/// The band over the app's own pixels (no ground of its own): the time, then from the battery
/// leftwards Wi-Fi, the mobile signal and "LTE" or "No SIM" (Faceplate bars.js FpBand, 9 December),
/// and the battery (status bits 0..16 the minute of the day, 16 Wi-Fi linked, 17 a battery,
/// 18..25 its charge, 25..28 cellular signal/bars [0=hidden, 1..5=0..4 bars], 28 LTE, 29
/// charging, 30 no SIM, 31 valid; runtime/open/trusted_ui.rs), the lamps, or while the agent's
/// voice is live its bars, in `ink`. `studio`: in Studio's print, its battery round at its ends
/// with a white number.
pub fn paint_over(p: &mut Pen<impl Hardware>, status: u32, indicators: u32, voice: &VoiceRender, ink: u32, studio: bool) {
    paint_over_on(p, status, indicators, voice, ink, studio, None);
}

/// Draw status glyphs over an existing band background, matching the battery cutout to `ground`
/// when provided and contrasting cleanly against dark/light ink.
pub fn paint_over_on(p: &mut Pen<impl Hardware>, status: u32, indicators: u32, voice: &VoiceRender, ink: u32, studio: bool, ground: Option<u32>) {
    let accent = if ground.is_some_and(near_accent) { ink } else { colors::ACCENT };
    paint_header(p, status, indicators, voice, HeaderColors { left: ink, accent, right: ink, fade: None }, studio, ground);
}

/// One foreground for both hardware overlays and boards with a separate status area.
pub fn paint_header(p: &mut Pen<impl Hardware>, status: u32, indicators: u32, voice: &VoiceRender, palette: HeaderColors, studio: bool, ground: Option<u32>) {
    let adapt = |ink| if studio && ink == colors::INK_1 { STUDIO_INK } else { ink };
    let ink = adapt(palette.right);
    if voice.active {
        voice_corners::paint(p, voice, ink, palette.left, palette.accent);
    } else if status & (1 << 31) != 0 {
        time(p, (status & 0xffff).min(1439), adapt(palette.left));
        // each thing 8 left of the one after it (the band's gap), from the battery's left end
        // (as wide as its figure)
        let (bat_x, ..) = battery_box_in((status >> 18) & 0x7f, status & ST_CHARGING != 0, studio);
        let mut end = (bat_x - GAP as f32 + 0.5) as u32;
        if status & (1 << 16) != 0 {
            let wifi_x = (bat_x - GAP as f32 - WIFI_W as f32 + 0.5) as u32;
            glyph_over(p, WIFI_AT, WIFI_W, WIFI_H, wifi_x, WIFI_Y, ink, 256);
            end = wifi_x - GAP;
        }
        let cell = (status >> 25) & 7;
        if status & ST_NO_SIM != 0 {
            // `.nosim`: the words at 56 %
            glyph_over(p, NOSIM_AT, NOSIM_W, FINE_H, end - NOSIM_W as u32, BATTERY.1, ink, 143);
        } else if cell != 0 {
            let mut right = end as f32;
            if status & ST_LTE != 0 {
                // `.net`: 4 after the bars (the gap less its margin of -4)
                glyph_over(p, LTE_AT, LTE_W, FINE_H, end - LTE_W as u32, BATTERY.1, ink, 256);
                right -= LTE_ADV as f32 / 16.0 + 4.0 * SCALE;
            }
            signal(p, right, cell - 1, ink);
        }
        if status & (1 << 17) != 0 {
            let number = if let Some(g) = ground {
                let rgb = 0xff00_0000 | g;
                if (luma(ink) < 128) == (luma(rgb) >= 128) {
                    rgb
                } else if studio && luma(ink) < 128 {
                    STUDIO_NUMBER
                } else if studio {
                    tokens::theme::studio::dark::CHASSIS
                } else {
                    number_ink_on(ink, None)
                }
            } else if studio && luma(ink) < 128 {
                STUDIO_NUMBER
            } else {
                number_ink_on(ink, None)
            };
            let corner = if studio { STUDIO_BATTERY_CORNER } else { BATTERY_CORNER };
            battery(p, (status >> 18) & 0x7f, ink, number, status & ST_CHARGING != 0, corner, studio);
        }
    }
    // Glow's blue edge is visible even at silence. It replaces only the
    // Agent's own mic lamp, and only while that edge is actually drawn.
    let mic_glow = voice.active && voice.style == VoiceStyle::Glow
        && voice.agent_mic_only && !voice.muted && !voice.connecting;
    for (bit, x) in [(1, 184), (2, 204)] {
        if indicators & bit != 0 && !(bit == 1 && mic_glow) {
            // The agent's glow can be the same orange as a privacy lamp.
            // Leave a contrasting rim even at full output on a dark app.
            if voice.active && voice.style == VoiceStyle::Glow {
                let rim = if luma(palette.accent) > 100 { colors::INK_1 } else { LIGHT_INK };
                disc(p, x as f32 + 6., 32., 9., rim, 1.);
            }
            for dy in 0..12u32 {
                let inset = [4, 2, 1, 1, 0, 0, 0, 0, 1, 1, 2, 4][dy as usize];
                p.rect(x + inset, 26 + dy, 12 - 2 * inset, 1, palette.accent);
            }
        }
    }
    screen_share_lamp(p, indicators);
}

/// Trusted screen-share pill in the top band (bit 2 of indicators, set by Display alone).
/// Positioned in the left ear (`x = 224..284`, clear of the centered camera cutout)
/// so the user always sees when an app screen share is active and can tap it to revoke.
pub const SCREEN_SHARE_X0: u32 = 220;
pub const SCREEN_SHARE_X1: u32 = 288;
pub const SCREEN_SHARE_PILL: u32 = 0xffff_5a5f;
/// USB access is on (bit 3, set by Display alone), where the screen share's pill is when that is
/// not shown. No app draws it or takes it away.
pub const USB_PILL: u32 = 0xffff_b020;

pub fn screen_share_lamp(p: &mut Pen<impl Hardware>, indicators: u32) {
    let (word, pill): (&[u8], u32) = match indicators & 12 {
        0 => return,
        8 => (b"USB", USB_PILL),
        _ => (b"SCR", SCREEN_SHARE_PILL),
    };
    for dy in 0..24u32 {
        let inset = if dy == 0 || dy == 23 {
            4
        } else if dy == 1 || dy == 22 {
            2
        } else if dy == 2 || dy == 21 {
            1
        } else {
            0
        };
        p.rect(SCREEN_SHARE_X0 + inset, 20 + dy, (SCREEN_SHARE_X1 - SCREEN_SHARE_X0) - 2 * inset, 1, pill);
    }
    p.text(SCREEN_SHARE_X0 + 16, 25, word, 2, 0xff19_1620);
}

/// The band on its own ground (a board with the hardware layer: the app's rows start below it),
/// Studio's white in Studio.
pub fn paint(p: &mut Pen<impl Hardware>, status: u32, indicators: u32, voice: &VoiceRender, studio: bool) {
    paint_with(p, status, indicators, voice, studio, None);
}

/// The status band's opaque system background, including its default theme.
pub fn background(studio: bool, ground: Option<u32>) -> u32 {
    ground.map(|g| 0xff00_0000 | g).unwrap_or(if studio { STUDIO_NUMBER } else { colors::CHASSIS })
}

/// Draw the band on its own background using an explicit theme `ground` (`0xffRRGGBB`) and matching
/// adaptive ink, or falling back to Studio white / Ash stone when `ground` is `None`.
pub fn paint_with(p: &mut Pen<impl Hardware>, status: u32, indicators: u32, voice: &VoiceRender, studio: bool, ground: Option<u32>) {
    let bg = background(studio, ground);
    let ink = if ground.is_some() { ink_for(bg, studio) } else { colors::INK_1 };
    p.rect(0, 0, W, BAND_H, bg);
    paint_over_on(p, status, indicators, voice, ink, studio, Some(bg));
}

// ---------------------------------------------------------------- the island (round 22)

/// The island's versions (the setting agentIsle; 0: none is drawn).
pub const ISLE_WORD: u8 = 1;
pub const ISLE_TAB: u8 = 2;
pub const ISLE_HIDDEN: u8 = 3;
pub const ISLE_LINE: u8 = 4;
/// The agent's phase as the island shows it.
pub const PHASE_LISTENING: u8 = 0;
pub const PHASE_THINKING: u8 = 1;
pub const PHASE_SPEAKING: u8 = 2;

/// What the island shows now (Faceplate 0.22, os/agent.js `place` and os/os.css `.ag-says`).
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct IslandView {
    pub style: u8,
    pub phase: u8,
    pub answered: bool,
    /// The island's box: the boxes' pressed key in light, key and ground mixed in dark
    /// (`raised` in os/agent.js), as the agent's own app works it out.
    pub tone: u32,
    /// The answer spring (0: at rest, 1: the agent has answered).
    pub e: f32,
    /// The dip (logical px).
    pub nod: f32,
    /// The lamp's opacity (it breathes while the agent thinks).
    pub lamp: f32,
    /// The agent's voice, 0 to 1 (the line follows it).
    pub level: f32,
}

/// The four words, after the digits and the two icons in the atlas, each in a strip
/// WORD_STRIP wide (tools/build_faceplate_band.py), and how wide each word is drawn.
/// (Round 31 put the island out of use and its words are no longer in the atlas: `word` finds
/// none and draws nothing.)
const WORDS_AT: usize = ATLAS.len();
const WORD_STRIP: usize = 160;
const WORD_WIDTH: [u32; 4] = [111, 105, 115, 124];
/// The island's sizes in logical px (handoff/data/interactions.json `island` at 8727d28:
/// word 96×24 at 6, line 72×24 at 6, tab 48×22 at −8 and 10 longer answered, hidden 48×32
/// at −8 as much as there is an answer) and its corner (8).
const WORD_BOX: [f32; 3] = [96.0, 24.0, 6.0];
const LINE_BOX: [f32; 3] = [72.0, 24.0, 6.0];
const TAB_BOX: [f32; 3] = [48.0, 22.0, -8.0];
const TAB_ANSWERED: f32 = 10.0;
const HIDDEN_BOX: [f32; 3] = [48.0, 32.0, -8.0];
const CORNER: f32 = 8.0;

// (Display has no standard library: no f32::floor)
fn floor(v: f32) -> i32 {
    let i = v as i32;
    if (i as f32) > v { i - 1 } else { i }
}

fn ceil(v: f32) -> i32 {
    let i = v as i32;
    if (i as f32) < v { i + 1 } else { i }
}

pub fn luma(c: u32) -> u32 {
    (((c >> 16) & 255) * 3 + ((c >> 8) & 255) * 6 + (c & 255)) / 10
}

pub(super) fn mix(a: u32, b: u32, t: f32) -> u32 {
    source_over_256(a, b, (t.clamp(0.0, 1.0) * 256.0) as u32)
}

/// (9 Dec, night, the owner: "soft edges on the operating system level, so it works for all the apps,
/// whatever new app is added"; "only on the top, slightly") what scrolls under the band fades into the
/// ground before it reaches the screen's edge, in every Studio app on a light ground: row `y` of the band
/// laid towards white, all of it at the top, nothing at the band's foot (an app's own head edge is white
/// there already, so it shows no change). Laid each time the row is composed from the app's surface, so it
/// is never laid twice.
/// Soft head fade at row `y` blending scrolled content into `color` (`0x00RRGGBB`).
pub fn head_fade_in(p: &mut Pen<impl Hardware>, y: u32, color: u32) {
    let u = (y as f32 + 0.5) / BAND_H as f32;
    if u >= 1.0 {
        return;
    }
    let rgb = color & 0x00ff_ffff;
    let a = 0.94 * (1.0 - u) * (1.0 - u) * (1.0 + 2.0 * u); // eased out to nothing at the foot
    for x in 0..W as i32 {
        over(p, x, y as i32, rgb, a);
    }
}

pub fn head_fade(p: &mut Pen<impl Hardware>, y: u32) {
    head_fade_in(p, y, 0x00ff_ffff);
}

/// Lay `color` over the pixel at (x, y) by `alpha`, inside the band.
fn over(p: &mut Pen<impl Hardware>, x: i32, y: i32, color: u32, alpha: f32) {
    if y >= BAND_H as i32 || alpha <= 0.0 {
        return;
    }
    if let Some(d) = p.px(x, y) {
        *d = if alpha >= 1.0 { 0xff00_0000 | color } else { mix(*d, color, alpha) };
    }
}

/// A rectangle with round corners, its edge smoothed, cut by the band.
fn round_box(p: &mut Pen<impl Hardware>, x: f32, y: f32, w: f32, h: f32, r: f32, color: u32) {
    let r = r.min(w / 2.0).min(h / 2.0);
    for py in floor(y).max(p.clip.y0 as i32)..ceil(y + h).min(BAND_H.min(p.clip.y1) as i32) {
        for px in floor(x).max(0)..ceil(x + w).min(W as i32) {
            let (cx, cy) = (px as f32 + 0.5, py as f32 + 0.5);
            // the distance outside the box's rounded outline
            let qx = (x + r - cx).max(cx - (x + w - r)).max(0.0);
            let qy = (y + r - cy).max(cy - (y + h - r)).max(0.0);
            let outside = super::sqrtf(qx * qx + qy * qy) - r;
            let edge = (cx - x).min(x + w - cx).min(cy - y).min(y + h - cy);
            let cover = (0.5 - outside).clamp(0.0, 1.0).min((edge + 0.5).clamp(0.0, 1.0));
            over(p, px, py, color, cover);
        }
    }
}

fn disc(p: &mut Pen<impl Hardware>, cx: f32, cy: f32, r: f32, color: u32, alpha: f32) {
    for py in (cy - r - 1.0) as i32..=(cy + r + 1.0) as i32 {
        for px in (cx - r - 1.0) as i32..=(cx + r + 1.0) as i32 {
            let (dx, dy) = (px as f32 + 0.5 - cx, py as f32 + 0.5 - cy);
            let cover = (r + 0.5 - super::sqrtf(dx * dx + dy * dy)).clamp(0.0, 1.0);
            over(p, px, py, color, cover * alpha);
        }
    }
}

/// One of the four words, its strip's first `width` columns, at (x, y).
fn word(p: &mut Pen<impl Hardware>, index: usize, width: u32, x: i32, y: i32, ink: u32) {
    let base = WORDS_AT + index * WORD_STRIP * 32;
    for row in 0..32usize {
        for col in 0..width as usize {
            let a = ATLAS.get(base + row * WORD_STRIP + col).copied().unwrap_or(0);
            if a != 0 {
                over(p, x + col as i32, y + row as i32, ink, a as f32 / 255.0);
            }
        }
    }
}

/// The island between the agent's two sides, in the middle of the band.
pub fn island(p: &mut Pen<impl Hardware>, v: &IslandView) {
    let [bw, bh, by] = match v.style {
        ISLE_WORD => WORD_BOX,
        ISLE_LINE => LINE_BOX,
        ISLE_TAB => [TAB_BOX[0], TAB_BOX[1] + TAB_ANSWERED * v.e, TAB_BOX[2]],
        ISLE_HIDDEN => [HIDDEN_BOX[0], HIDDEN_BOX[1] * v.e, HIDDEN_BOX[2]],
        _ => return,
    };
    let h = (bh + v.nod) * SCALE;
    if h < 1.0 {
        return;
    }
    let (w, x, y) = (bw * SCALE, W as f32 / 2.0 - bw * SCALE / 2.0, by * SCALE);
    round_box(p, x, y, w, h, CORNER * SCALE, v.tone & 0x00ff_ffff);
    let ink = if luma(v.tone) < 128 { 0x00f2_f1ec } else { colors::INK_1 & 0x00ff_ffff };
    let accent = colors::ACCENT & 0x00ff_ffff;
    let mid = y + h / 2.0;
    match v.style {
        ISLE_WORD => {
            // a lamp of 6 and, 8 to its right, the word, together in the middle of the box
            let index = if v.answered { 3 } else { match v.phase { PHASE_THINKING => 1, PHASE_SPEAKING => 2, _ => 0 } };
            let (lamp, gap) = (6.0 * SCALE, 8.0 * SCALE);
            let left = W as f32 / 2.0 - (lamp + gap + WORD_WIDTH[index] as f32) / 2.0;
            let listening = !v.answered && v.phase == PHASE_LISTENING;
            disc(p, left + lamp / 2.0, mid, lamp / 2.0, if listening { mix(0xff00_0000 | ink, v.tone, 0.45) & 0x00ff_ffff } else { accent }, if v.answered { 1.0 } else { v.lamp });
            word(p, index, WORD_WIDTH[index], (left + lamp + gap) as i32, (mid - 16.0) as i32 + 1, ink);
        }
        ISLE_TAB | ISLE_HIDDEN => {
            // a chevron down in the accent, 2 above the foot, as much as there is an answer
            let (cx, cy) = (W as f32 / 2.0, y + h - 2.0 * SCALE - 4.0);
            for (dx, dy) in [(-8.0, -4.0), (-4.0, 0.0), (0.0, 4.0), (4.0, 0.0), (8.0, -4.0)] {
                disc(p, cx + dx, cy + dy, 1.6, accent, v.e.clamp(0.0, 1.0));
            }
        }
        _ => {
            // round 21's line: 2.5 thick, round at its ends; 20 listening, 32 thinking, and
            // with the agent's voice 20 + 26·smooth(1.6·level)
            let level = (1.6 * v.level).clamp(0.0, 1.0);
            let length = match v.phase { PHASE_THINKING => 32.0, PHASE_SPEAKING => 20.0 + 26.0 * level * level * (3.0 - 2.0 * level), _ => 20.0 } * SCALE;
            let thick = 2.5 * SCALE;
            round_box(p, W as f32 / 2.0 - length / 2.0, mid - thick / 2.0, length, thick, thick / 2.0, ink);
        }
    }
}

// ---------------------------------------------------------------- the agent's liquid edge (round 37 v)

/// The agent's edge as the design draws it (os/edge.js `createAround`, form `liquid`, edgeSpan
/// `scoop`, the default since v17): ONE black shape, the screen's edge pushed in by a height
/// along it. Summoned, it pours out of the droplet round the whole screen, a swell leading it, the
/// two fronts meeting on the far side; then it rests as an even film with long waves running
/// through it, higher with a voice; sent away, it drains back into the droplet in one movement.
/// The droplet's own outline is joined to it by a soft max, and the whole outline eased, so the
/// two are one liquid. Its numbers are os/interactions.js `POUR` and `scoop` (round 37 v).
pub mod edge {
    use super::super::{expf, sinf, sqrtf};
    use super::droplet::Outline;
    use core::f32::consts::{PI, TAU};

    const SCALE: f32 = 2.0;
    const W: f32 = 360.0;
    const H: f32 = 800.0;
    /// The screen's corner (os/agent.js `corner`; the loop runs on it, `first` 0).
    const R: f32 = 24.0;
    const Q: f32 = PI * R / 2.0;
    /// Where each stretch of the loop ends, clockwise from the top's left end: the top, its right
    /// corner, the right side, its corner, the foot, its corner, the left side, its corner.
    const B1: f32 = W - 2.0 * R;
    const B2: f32 = B1 + Q;
    const B3: f32 = B2 + H - 2.0 * R;
    const B4: f32 = B3 + Q;
    const B5: f32 = B4 + B1;
    const B6: f32 = B5 + Q;
    const B7: f32 = B6 + H - 2.0 * R;
    const L: f32 = B7 + Q;
    /// One place every 4 along it (the design's `pitch` is 2: its waves are hundreds of px long
    /// and its outline eased over ±8, so twice that is the same curve in a quarter of the memory
    /// Display's image carries).
    const N: usize = 570;
    const P: f32 = L / N as f32;
    /// Device rows from the top and the foot printed whole (the corners lie in them).
    pub const CORNER: u32 = 48;
    // POUR: it pours over SPREAD s on CURVE, drains over LEAVE s on LEAVE_CURVE; always FILM px,
    // the waves AMP above it (never less than FLOOR of that while it listens), its tip an S TIP
    // long; by the droplet a crest's height for NECK.0 and easing into the waves over NECK.1; the
    // voice spread ±2 × BLUR and remembered at TRAVEL px/s, each place following it at UP/DOWN a
    // second, the memory at ENV; the droplet's shoulders up to STRETCH × longer, joined by a soft
    // max of FILLET.0 + FILLET.1 × the thickness (/4), the outline eased (`ease` 3 passes of ±4).
    // scoop: waves WAVE long (weights 0.6, 0.4) at SPEED px/s (+ SPEED_GAIN × the voice), a swell
    // LEAD px high leading it round.
    const SPREAD: f32 = 1.9;
    const CURVE: (f32, f32, f32, f32) = (0.42, 0.0, 0.18, 1.0);
    const LEAVE: f32 = 1.4;
    const LEAVE_CURVE: (f32, f32, f32, f32) = (0.25, 0.05, 0.2, 1.0);
    const FILM: f32 = 6.0;
    const TIP: f32 = 240.0;
    const NECK: (f32, f32) = (56.0, 130.0);
    const FLOOR: f32 = 0.2;
    const BLUR: f32 = 30.0;
    const TRAVEL: f32 = 320.0;
    const UP: f32 = 22.0;
    const DOWN: f32 = 9.0;
    const ENV: (f32, f32) = (30.0, 10.0);
    const STRETCH: f32 = 1.6;
    const FILLET: (f32, f32) = (24.0, 1.5);
    const EASE: f32 = 0.3;
    const AMP: f32 = 4.5;
    const WAVE: (f32, f32) = (460.0, 300.0);
    const SPEED: f32 = 62.0;
    const SPEED_GAIN: f32 = 1.8;
    const LEAD: f32 = 2.4;
    /// The voice's memory: MEMORY samples, RATE a second (4.3 s: half the loop at TRAVEL).
    const MEMORY: usize = 128;
    const RATE: f32 = 30.0;

    pub const IDLE: u8 = 0;
    pub const LISTENING: u8 = 1;
    pub const THINKING: u8 = 2;
    pub const SPEAKING: u8 = 3;

    /// Smootherstep (its curvature never jumps: every S of the liquid, round 37 r).
    #[inline(never)]
    fn s2(x: f32) -> f32 {
        let x = x.clamp(0.0, 1.0);
        x * x * x * (x * (6.0 * x - 15.0) + 10.0)
    }
    #[inline(never)]
    fn follow(x: &mut f32, to: f32, dt: f32, up: f32, down: f32) {
        *x += (to - *x) * (1.0 - expf(-dt * if to > *x { up } else { down }));
    }
    /// 0.5 + 0.5 sin x: a wave between 0 and 1.
    #[inline(never)]
    fn wave(x: f32) -> f32 {
        0.5 + 0.5 * sinf(x)
    }

    /// What it keeps from frame to frame, in Display's static memory (its stack is two pages,
    /// and every byte of it is in Display's image): the height at each place now and as printed
    /// (device px, `dev`), and the voice's memory.
    struct Data {
        h: [f32; N],
        hp: [u8; N],
        hist: [f32; MEMORY],
    }
    const DATA0: Data = Data { h: [0.0; N], hp: [0; N], hist: [0.0; MEMORY] };

    #[cfg(not(test))]
    static mut DATA: Data = DATA0;

    #[cfg(not(test))]
    fn data() -> &'static mut Data {
        // (Display is one thread; only the one edge it has touches this)
        unsafe { &mut *core::ptr::addr_of_mut!(DATA) }
    }

    #[cfg(test)]
    fn data() -> &'static mut Data {
        std::thread_local!(static DATA: *mut Data = Box::into_raw(Box::new(DATA0)));
        unsafe { &mut *DATA.with(|d| *d) }
    }

    /// A height in device px with the pixel its edge mixes, and one to spare (0: nothing).
    fn dev(h: f32) -> u32 {
        if h > 0.0 { (h * SCALE) as u32 + 3 } else { 0 }
    }

    /// How far in it reaches (device px) between `a` and `b` along the loop.
    #[inline(never)]
    fn most(a: f32, b: f32) -> u32 {
        let h = &data().h;
        dev((0..((b - a) / P) as usize + 2).map(|k| h[((a / P) as usize + k) % N]).fold(0.0, f32::max))
    }

    /// How far in it reaches at `s` along the loop now or as printed (device px).
    #[inline(never)]
    fn side(s: f32) -> u32 {
        let (d, i) = (data(), (s / P) as usize);
        let (a, b) = (i % N, (i + 1) % N);
        dev(d.h[a].max(d.h[b])).max(d.hp[a].max(d.hp[b]) as u32)
    }

    /// The height at `s` along the loop.
    fn at(h: &[f32; N], s: f32) -> f32 {
        let mut f = s / P;
        if f < 0.0 {
            f += N as f32;
        }
        let i = f as usize;
        let a = h[i % N];
        a + (h[(i + 1) % N] - a) * (f - i as f32)
    }

    /// A logical point as (along the loop, in from the edge).
    fn place(x: f32, y: f32) -> (f32, f32) {
        let (left, up) = (x < R, y < R);
        if (left || x > W - R) && (up || y > H - R) {
            let (dx, dy) = (x - if left { R } else { W - R }, y - if up { R } else { H - R });
            let (ax, ay) = (dx.abs(), dy.abs());
            // how far round the corner, clockwise: its share of the arc by the pseudo-angle (within
            // 4°, 1.7 px along: the outline is eased over ±8)
            let k = if left == up { ay } else { ax } / (ax + ay).max(1e-6);
            let s = if up { if left { B7 } else { B1 } } else if left { B5 } else { B3 };
            return (s + Q * k, R - sqrtf(dx * dx + dy * dy));
        }
        if up {
            (x - R, y)
        } else if y > H - R {
            (B4 + W - R - x, H - y)
        } else if x < W / 2.0 {
            (B6 + H - R - y, x)
        } else {
            (B2 + y - R, W - x)
        }
    }

    pub struct Edge {
        pub phase: u8,
        on: bool,
        leaving: bool,
        born: f32,
        gone: f32,
        reach: f32,
        level: f32,
        env: f32,
        env2: f32,
        at: usize,
        acc: f32,
        fast: f32,
        cv: f32,
        nv: f32,
        fl: f32,
        flow: f32,
        /// How far in it reaches on each side (top, right, foot, left; device px), now and as
        /// printed.
        m: [u32; 4],
        mp: [u32; 4],
    }

    impl Edge {
        pub const fn new() -> Self {
            Edge { phase: IDLE, on: false, leaving: false, born: 0.0, gone: 0.0, reach: 0.0, level: 0.0, env: 0.0, env2: 0.0, at: 0, acc: 0.0, fast: 0.0, cv: 0.0, nv: 0.0, fl: FLOOR, flow: 0.0, m: [0; 4], mp: [0; 4] }
        }

        /// It pours out of the droplet; called again while it drains, it pours out again from
        /// where it stands (os/edge.js `start`).
        pub fn start(&mut self) {
            if self.on && !self.leaving {
                return;
            }
            if self.on {
                let (mut lo, mut hi) = (0.0, 1.0);
                for _ in 0..20 {
                    let mid = (lo + hi) * 0.5;
                    if super::bezier(mid, CURVE) < self.reach { lo = mid } else { hi = mid }
                }
                (self.born, self.leaving) = (lo, false);
                return;
            }
            let mp = self.mp;
            *self = Edge { on: true, mp, ..Edge::new() };
            data().hist.fill(0.0);
        }

        /// It drains back into the droplet (os/edge.js `set('idle')`).
        pub fn stop(&mut self) {
            if self.on && !self.leaving {
                (self.leaving, self.gone) = (true, 0.0);
            }
        }

        /// Gone at once: its pixels given back with the next print (`back`), or not (the agent's
        /// screen pours over it).
        pub fn cut(&mut self, back: bool) {
            let mp = if back { self.mp } else { [0; 4] };
            *self = Edge { mp, ..Edge::new() };
            let d = data();
            d.h.fill(0.0);
            if !back {
                d.hp.fill(0);
            }
        }

        pub fn visible(&self) -> bool {
            self.on
        }
        /// Draining, with more of it to go than the droplet holds (the droplet goes in with the
        /// rest of it).
        pub fn draining(&self) -> bool {
            self.on && self.leaving && self.gone < 0.7
        }
        /// On the screen now or as printed (a print gives its pixels back).
        pub fn printing(&self) -> bool {
            self.on || self.mp != [0; 4]
        }
        /// How far in from each side of the screen (top, right, foot, left; device px) the app's
        /// frames leave the pixels to it, as it stands or as printed: the top's and the foot's
        /// CORNER rows at least, its corners in them. Nowhere: all 0.
        pub fn frame(&self) -> [u32; 4] {
            if !self.printing() {
                return [0; 4];
            }
            let m = |k: usize| self.m[k].max(self.mp[k]);
            [m(0).max(CORNER), m(1), m(2).max(CORNER), m(3)]
        }

        /// The voice now, 0 to 1.
        pub fn push(&mut self, v: f32) {
            self.level = v.clamp(0.0, 1.0);
        }

        /// The voice that has reached `s` from the droplet, spread ±2 BLUR along the edge (os/edge.js
        /// `vAt`): what it remembers of it from when it left.
        #[inline(never)]
        fn voice(&self, hist: &[f32; MEMORY], s: f32) -> f32 {
            let mut v = 0.0;
            for o in -2..=2 {
                let f = ((s + o as f32 * BLUR).max(0.0) / TRAVEL * RATE).min((MEMORY - 2) as f32);
                let i = f as usize;
                let a = hist[(self.at + MEMORY - i) % MEMORY];
                v += a + (hist[(self.at + MEMORY - i - 1) % MEMORY] - a) * (f - i as f32);
            }
            (v * 0.28).min(1.0)
        }

        /// One frame. `drop`: the droplet's outline, on the top edge (`top`) or beside the key.
        pub fn step(&mut self, dt: f32, drop: &Outline, top: bool) {
            if !self.on {
                return;
            }
            let dt = dt.clamp(0.0, 0.05);
            self.born = (self.born + dt / SPREAD).min(1.0);
            if self.leaving {
                self.gone += dt / LEAVE;
                if self.gone >= 1.0 {
                    self.on = false;
                    self.m = [0; 4];
                    data().h.fill(0.0);
                    return;
                }
            }
            let reach = super::bezier(self.born, CURVE) * if self.leaving { 1.0 - super::bezier(self.gone, LEAVE_CURVE) } else { 1.0 };
            self.reach = reach;
            let d = data();
            let idle = self.leaving;
            let lvl = if idle { 0.0 } else { self.level };
            // (each place follows the voice at UP/DOWN as it reaches it: the same easing laid on the
            // memory as it is written, so no place keeps a voice of its own)
            follow(&mut self.env, lvl, dt, ENV.0, ENV.1);
            follow(&mut self.env2, self.env, dt, UP, DOWN);
            self.acc += dt * RATE;
            while self.acc >= 1.0 {
                self.acc -= 1.0;
                self.at = (self.at + 1) % MEMORY;
                d.hist[self.at] = self.env2;
            }
            follow(&mut self.fast, (lvl * 1.4).min(1.0), dt, 30.0, 6.0);
            follow(&mut self.cv, self.fast, dt, UP, DOWN);
            self.flow += dt * SPEED * (0.7 + SPEED_GAIN * self.cv);
            follow(&mut self.fl, if self.phase == THINKING { 0.5 } else { FLOOR }, dt, 3.0, 3.0);
            let v_at = |e: &Edge, s: f32| if idle { 0.0 } else { e.voice(&d.hist, s) };
            let v0 = v_at(self, 0.0);
            follow(&mut self.nv, v0, dt, UP, DOWN);
            let (fl, flow) = (self.fl, self.flow);
            let neck = FILM + AMP * (fl + (1.0 - fl) * self.nv);
            // (1 − born)^0.6, as its square root: Display has no powf
            let lead = if idle { 0.0 } else { LEAD * sqrtf(1.0 - self.born) };
            let front = reach * (L / 2.0 + TIP);
            let thin = if idle { 0.5 + 0.5 * s2(reach * 1.6) } else { 1.0 };
            let s0 = if top { 180.0 - R } else { B2 + super::droplet::KEY_Y - R };
            let stretch = 1.0 + (STRETCH - 1.0) * reach;
            for i in 0..N {
                let s = i as f32 * P;
                let ds = (s - s0).abs();
                let dist = ds.min(L - ds);
                let e = v_at(self, dist);
                let fill = s2((front - dist) / TIP);
                let mut h = 0.0;
                if fill > 0.0 {
                    let wv = 0.6 * wave(TAU * (dist - flow) / WAVE.0) + 0.4 * wave(TAU * (dist - flow * 0.7) / WAVE.1 + 1.7);
                    let mut hg = FILM + AMP * (fl + (1.0 - fl) * e) * wv;
                    let a = (dist - (front - TIP * 0.9)).abs();
                    if lead > 0.0 && a < TIP {
                        // scoop: a swell leads the liquid round, and the two meet on the far side
                        hg += lead * wave(PI * a / TIP + PI / 2.0);
                    }
                    let wn = s2(1.0 - (dist - NECK.0).max(0.0) / NECK.1);
                    h = (hg + (hg.max(neck) - hg) * wn) * fill * thin;
                }
                // the droplet's own outline on its edge, joined by a soft max (a polynomial one as
                // wide as the design's soft plus: k ln 2 at the crossing)
                let along = if top { (s < B1).then_some(s + R) } else { (s >= B2 && s < B3).then(|| s - B2 + R) };
                if let Some(a) = along {
                    let p = drop.profile(a, stretch);
                    let w = 0.6925 * (FILLET.0 + FILLET.1 * h);
                    let k = (0.5 + 0.5 * (p - h) / w).clamp(0.0, 1.0);
                    h += (p - h) * k + w * k * (1.0 - k);
                }
                d.h[i] = h;
            }
            // the whole outline eased, the easing faded in with the pour (nothing poured: the
            // droplet's own outline). The design runs 3 moving averages of ±4 places (2 px each):
            // here one smoothing each way round the loop (EASE a place), about as wide
            let we = s2(reach * 4.0);
            for back in [false, true] {
                let mut y = 0.0;
                for k in 0..N + 24 {
                    let i = if back { (2 * N + 23 - k) % N } else { (k + N - 24) % N };
                    let x = d.h[i];
                    y += (x - y) * EASE;
                    if k >= 24 {
                        d.h[i] = x + (y - x) * we;
                    }
                }
            }
            // how far in it reaches on each side, its corners with both
            self.m = [most(B7, L + B2), most(B1, B4), most(B3, B6), most(B5, L)];
        }

        /// The print has put it on the screen as it stands.
        pub fn printed(&mut self) {
            self.mp = self.m;
            let d = data();
            for i in 0..N {
                d.hp[i] = dev(d.h[i]).min(255) as u8;
            }
        }

        /// The columns of device row `y` it prints: 0..a and b..W (a >= b: the whole row). Between
        /// the top's and the foot's rows, at each side as far as it reaches there now or as
        /// printed; `whole`: all the band the app's frames left to it.
        pub fn spans(&self, y: u32, whole: bool) -> (u32, u32) {
            let (f, w, h) = (self.frame(), (W * SCALE) as u32, (H * SCALE) as u32);
            if f == [0; 4] {
                return (0, w);
            }
            if y < f[0] || y >= h - f[2] {
                return (w, 0);
            }
            if whole {
                return (f[3], w - f[1]);
            }
            let yl = (y as f32 + 0.5) / SCALE;
            (side(B6 + H - R - yl), w - side(B2 + yl - R))
        }

        /// Between the corners' rows: how far in it reaches at the left and the right of device
        /// row `y` (device px, less the half pixel to a pixel's middle).
        pub fn sides(&self, y: u32) -> Option<(f32, f32)> {
            if y < CORNER || y >= (H * SCALE) as u32 - CORNER || !self.on {
                return None;
            }
            let (h, yl) = (&data().h, (y as f32 + 0.5) / SCALE);
            Some((at(h, B6 + H - R - yl) * SCALE - 0.5, at(h, B2 + yl - R) * SCALE - 0.5))
        }

        /// How much of the device pixel (px, py) it covers, 0 to 1.
        pub fn cover(&self, px: u32, py: u32) -> f32 {
            let (s, depth) = place((px as f32 + 0.5) / SCALE, (py as f32 + 0.5) / SCALE);
            let h = at(&data().h, s);
            if !self.on || h <= 0.02 {
                return 0.0;
            }
            // (past a corner's arc, as on it: where the liquid is thin there, it is thin there too)
            ((h - depth.max(0.0)) * SCALE).clamp(0.0, 1.0)
        }
    }
}

/// The liquid edge over the pen's rows, in black.
pub fn paint_edge(p: &mut Pen<impl Hardware>, e: &edge::Edge) {
    if !e.visible() {
        return;
    }
    let c = p.clip;
    for py in c.y0..c.y1 {
        // between the corners' rows each side is one height a row (device px)
        let sides = e.sides(py);
        let Some((first, row)) = p.span(py, c.x0, c.x1) else { continue };
        for (i, px) in row.iter_mut().enumerate() {
            let x = first + i as u32;
            let k = match sides {
                Some((l, r)) => if x < W / 2 { l - x as f32 } else { r - (W - 1 - x) as f32 }.clamp(0.0, 1.0),
                None => e.cover(x, py),
            };
            if k > 0.0 {
                *px = mix(*px, 0, k);
            }
        }
    }
}

/// A dot, cut by the rows the edge owns.
fn disc_rows(p: &mut Pen<impl Hardware>, cx: f32, cy: f32, r: f32, color: u32, alpha: f32, rows: i32) {
    // within the pen's clip: the band is painted strip by strip, each strip only its own rows
    let clip = p.clip;
    let (top, foot) = ((clip.y0 as i32).max(0), (clip.y1 as i32).min(rows) - 1);
    let (left, right) = ((clip.x0 as i32).max(0), (clip.x1 as i32).min(W as i32) - 1);
    for py in floor(cy - r - 1.0).max(top)..=ceil(cy + r + 1.0).min(foot) {
        for px in floor(cx - r - 1.0).max(left)..=ceil(cx + r + 1.0).min(right) {
            let (dx, dy) = (px as f32 + 0.5 - cx, py as f32 + 0.5 - cy);
            // a small dot (a few pixels across, round 32's solid dots) by how many of 16 points
            // in the pixel lie inside it, so it stays round; a larger one by its distance
            let cover = if r < 2.5 {
                let mut n = 0;
                for k in 0..16 {
                    let (sx, sy) = (dx - 0.5 + ((k & 3) as f32 + 0.5) / 4.0, dy - 0.5 + ((k >> 2) as f32 + 0.5) / 4.0);
                    if sx * sx + sy * sy <= r * r {
                        n += 1;
                    }
                }
                n as f32 / 16.0
            } else {
                (r + 0.5 - super::sqrtf(dx * dx + dy * dy)).clamp(0.0, 1.0)
            };
            if cover > 0.0 {
                if let Some(d) = p.px(px, py) {
                    *d = mix(*d, color, cover * alpha);
                }
            }
        }
    }
}

// ---------------------------------------------------------------- the power key's droplet

/// The liquid edge beside the power key (the owner, 3 December: "once you click that, there
/// also appears this satisfying liquid edge on the screen around it, that liquidly appears
/// there, that then gives you the option to pull on that and open the agent page ... black on
/// all designs ... look at the Apple iOS design of that ... Camera Control").
///
/// How Apple makes it (read from iOS 27's DropletUI, CameraOverlayAngel and SpringBoard; see
/// the port's notes): a black container mostly off-screen and the screen's edge, blurred
/// together and cut at half: a metaball, with concave fillets where the two meet. Here the same
/// shape is an exact field: the smooth union of a rounded box and the half-plane beyond the
/// edge, its fillet the droplet's radius. Its springs are Apple's: the shape on damping 0.7,
/// response 0.3 (the button hints); the swell on 1.0 and 0.4; the zoom to the whole screen on
/// 1.1 and 0.424 (the camera's launch from its button).
pub mod droplet {
    use super::super::{expf, sinf};

    const SCALE: f32 = 2.0;
    const W: f32 = 360.0;
    const H: f32 = 800.0;
    /// interactions::agent_open::spring (round 31): iOS's full-screen cover, response 0.344 s,
    /// damping ratio 1.
    const OPEN_RESPONSE: f32 = 0.344;
    /// interactions::agent_open::close_tau (rounds 33 and 34): closing is the exponential curve
    /// at full speed from the first frame, x = e^(−t / tau): 63 % of the way back after 75 ms,
    /// 95 % after 225. One movement, and nothing follows it (no wobble).
    const CLOSE_TAU: f32 = 0.075;
    /// The glide's shortest tau (tokens::glide::LEAST): let go by a hand faster than the
    /// curve begins, its tau is shortened to the hand's, never below this (spring.js glideTo).
    const LEAST_TAU: f32 = 0.04;
    /// interactions::agent_open seen_from and whole_at: the agent's page is seen from 0.88 of
    /// the pour and whole at 0.995 (agent.js `app.style.opacity`).
    pub const SEEN_FROM: f32 = 0.88;
    const WHOLE_AT: f32 = 0.995;
    /// tokens::springs::SHEET: agent.js's `p` is a spring on 'sheet' (0.42 s, damping ratio 1),
    /// and the screen let go short of closing goes back to 1 on it with the hand's velocity
    /// (`p.to(1, { velocity })`).
    const SHEET: (f32, f32) = (0.42, 1.0);
    /// Held from the bottom edge, the outline follows the finger between these (agent.js `lip`:
    /// `clamp(1 + dy / span(), 0.02, 1.02)`).
    const LIP_LEAST: f32 = 0.02;
    const LIP_MOST: f32 = 1.02;
    /// tokens::duration::QUICK (140 ms): the page arrived after the pour had passed SEEN_FROM,
    /// it comes in over this on the design's ease-out.
    const QUICK: f32 = 0.14;
    /// interactions::droplet hint (0.4, 1) and hintBy 10: when the agent has answered and its
    /// page is closed the plateau swells by HINT_BY and back, with a beckon (agent.js `hint`).
    const HINT: (f32, f32) = (0.4, 1.0);
    const HINT_BY: f32 = 10.0;
    /// The first beckon comes this long after it appears (agent.js `beckonAt = born + 1400`).
    const FIRST_BECKON: f32 = 1.4;
    /// A press that moved less than this is a tap (the drag helper's slop, 3): it opens the
    /// agent's page (the owner, 8 December: the dots back, and a tap opens it).
    const TAP_SLOP: f32 = 3.0;
    /// Springs come to rest within these of their place, in the value's own units (position
    /// px and px/s; the pour's progress and progress/s), never a share of the target.
    const PX: (f32, f32) = (0.01, 0.1);
    const UNIT: (f32, f32) = (0.0005, 0.01);
    /// The finger's speed is forgotten when it stops: after IDLE_GRACE s without a move it
    /// fades on IDLE_TAU (a pull held still and then let go is no flick).
    const IDLE_GRACE: f32 = 0.03;
    const IDLE_TAU: f32 = 0.03;
    /// The power key on the Moto G Play 2024: logical rows 261 to 334 at the right edge
    /// (measured from Motorola's renders, ±5).
    pub const KEY_Y: f32 = 297.5;
    pub const KEY_LEN: f32 = 72.0;
    // interactions::droplet (round 32): a liquid, not a box with fillets. From the edge an S
    // to a flat middle, the middle, an S back: the plateau `plateau` long, `out` from the edge
    // at rest; each shoulder `shoulder` + `grows` per px it stands out, one cubic with its first
    // handle on the edge EASE.0 of the shoulder before its end and its second on the plateau's
    // line EASE.1 before its end (tangent at both ends: no corner)
    const EASE: (f32, f32) = (0.42, 0.62);
    /// Alive: it breathes, and every BECKON_EVERY s it bulges once (a kick of BECKON px/s on
    /// the wobble spring) to say it can be pulled.
    const BREATH: f32 = 1.6;
    const BREATH_RATE: f32 = 2.1;
    const BECKON_EVERY: f32 = 3.2;
    const BECKON: f32 = 150.0;
    const WOBBLE: (f32, f32) = (0.5, 0.42);
    /// Its own shape's spring (it comes, it returns).
    const SHAPE: (f32, f32) = (0.34, 0.62);
    /// With the liquid edge as its form (interactions `droplet.calm`): critically damped.
    const CALM: (f32, f32) = (0.6, 1.0);
    /// Pulled: its middle follows the finger along the edge by FOLLOWS, the plateau grows by a
    /// quarter of the pull.
    const FOLLOWS: f32 = 0.5;
    /// Pulled this far in (or flicked in), it opens the agent's page; pushed back this far
    /// toward the edge, the agent goes away.
    pub const COMMIT: f32 = 96.0;
    const FLICK: f32 = 550.0;
    pub const PUSH_AWAY: f32 = 14.0;
    /// The agent's screen poured out of it: in to the far side + SWEEP, the plateau's half to
    /// half the edge + SWEEP, the shoulders longer by WAVE·sin(πp); its black gives way to the
    /// screen's tone over the first MELTS of the way.
    const SWEEP: f32 = 60.0;
    const WAVE: f32 = 150.0;
    const MELTS: f32 = 0.25;
    /// interactions::droplet::dots (round 33): three dots in the accent on the black while it
    /// has not been pulled, GAP apart along the liquid, radius R; one after another swells from
    /// LOW of that to all of it, a round every PERIOD s, each 0.18 of a round after the one
    /// before. They go as it is pulled (gone at GONE_AT px) and as the screen pours out.
    const DOT_R: f32 = 1.7;
    const DOT_GAP: f32 = 7.0;
    const DOT_LOW: f32 = 0.5;
    const DOT_PERIOD: f32 = 1.2;
    const DOT_GONE_AT: f32 = 22.0;

    /// The liquid's numbers on one edge (interactions::droplet, and its `top`, round 33).
    #[derive(Clone, Copy)]
    struct Shape {
        out: f32,
        plateau: f32,
        shoulder: f32,
        grows: f32,
        /// its middle along the edge
        mid: f32,
    }
    /// Beside the power key (round 32).
    const SIDE: Shape = Shape { out: 15.0, plateau: 46.0, shoulder: 30.0, grows: 0.9, mid: KEY_Y };
    /// Hanging from the middle of the top edge over the front camera (round 33, `agentDrop`:
    /// top): pulled DOWN. The camera's hole is NOT measured on the phone: `top.camera` (middle
    /// 180 across and 18 down, radius 10) is the design's estimate from the room the phone's own
    /// band keeps free and Motorola's drawings; OUT reaches 39 down, past it.
    const TOP: Shape = Shape { out: 39.0, plateau: 34.0, shoulder: 12.0, grows: 0.55, mid: 180.0 };
    /// On the top one the dots lie this far down (under the camera), as it stands at rest.
    const TOP_DOTS_AT: f32 = 33.5;

    pub const HIDDEN: u8 = 0;
    pub const SHOWN: u8 = 1;
    pub const HELD: u8 = 2;
    pub const LAUNCH: u8 = 3;
    pub const FADE: u8 = 4;
    /// The agent's screen running back into it (rounds 33 and 34).
    pub const CLOSING: u8 = 5;
    /// The agent's screen held by a finger from the bottom edge (os/agent.js `lip`, round 35:
    /// it is left as any application is): it IS the liquid's outline at the finger's p.
    pub const TRACK: u8 = 6;
    /// Let go short of closing: back to the whole screen on the sheet spring.
    pub const BACK: u8 = 7;

    /// What a release did.
    pub const NOTHING: u8 = 0;
    pub const OPEN: u8 = 1;
    pub const AWAY: u8 = 2;

    #[derive(Clone, Copy, Default)]
    struct Spr {
        x: f32,
        v: f32,
        to: f32,
    }

    impl Spr {
        const fn at(x: f32) -> Self {
            Spr { x, v: 0.0, to: x }
        }
        fn step(&mut self, dt: f32, (response, ratio): (f32, f32), (near, slow): (f32, f32)) -> bool {
            if self.x == self.to && self.v == 0.0 {
                return false;
            }
            let w = core::f32::consts::TAU / response;
            let (k, c) = (w * w, 2.0 * ratio * w);
            let h = dt / 4.0;
            for _ in 0..4 {
                let a = -k * (self.x - self.to) - c * self.v;
                self.v += a * h;
                self.x += self.v * h;
            }
            // at rest within its own units (round 35 audit: a share of `to` let the liquid's
            // middle, 297.5 along, settle with a jump of more than a device pixel)
            if (self.x - self.to).abs() < near && self.v.abs() < slow {
                self.x = self.to;
                self.v = 0.0;
            }
            true
        }
        fn moving(&self) -> bool {
            self.x != self.to || self.v != 0.0
        }
    }

    /// The outline at one moment: out, the plateau's half, its middle along the edge, the
    /// shoulder (logical px).
    #[derive(Clone, Copy, Default, PartialEq)]
    pub struct Outline {
        o: f32,
        half: f32,
        cy: f32,
        sh: f32,
    }

    impl Outline {
        /// Nowhere.
        pub const ZERO: Outline = Outline { o: 0.0, half: 0.0, cy: 0.0, sh: 0.0 };

        /// How far in from its edge it reaches at `a` along it (logical px; 0: not there).
        pub fn at(&self, a: f32) -> f32 {
            if self.o < 0.3 {
                return 0.0;
            }
            let d = (a - self.cy).abs();
            if d <= self.half {
                return self.o;
            }
            self.o * shoulder_at(1.0 - (d - self.half) / self.sh.max(0.01))
        }

        /// The same with its shoulders `k` × longer, carried on smoothly under the edge past its
        /// foot (os/edge.js, round 37 p and q): what the liquid edge joins.
        pub fn profile(&self, a: f32, k: f32) -> f32 {
            if self.o < 0.3 {
                return -1e3;
            }
            let (r, sh) = ((a - self.cy).abs() - self.half, self.sh * k);
            if r < sh {
                return Outline { sh, ..*self }.at(a);
            }
            let e = r - sh;
            if e < 20.0 { -0.015 * e * e } else { -6.0 - 0.6 * (e - 20.0) }
        }
    }

    /// (Copied as it was printed: Display gives back what that print covered as it moves.)
    #[derive(Clone, Copy)]
    pub struct Droplet {
        pub phase: u8,
        /// At the top edge (round 33) rather than beside the power key.
        top: bool,
        out: Spr,
        plateau: Spr,
        cy: Spr,
        wobble: Spr,
        /// The pour: its progress on the cover spring, and the shape it started from (out,
        /// plateau's half, middle, shoulder).
        pour: Spr,
        from: (f32, f32, f32, f32),
        alpha: f32,
        /// The agent's page is in front (it fades in once the pour has passed SEEN_FROM); in
        /// FADE, how long it has faded and whether by time (the page came late) or by the pour.
        arrived: bool,
        fade_t: f32,
        late: bool,
        /// Closing: how long it has run, and whether the liquid goes into the edge with it (the
        /// agent goes) or stays (round 34); `waiting`: held whole until the app under it has
        /// handed over a frame (Display lets it go).
        close_t: f32,
        going: bool,
        waiting: bool,
        /// Where the closing runs from (1: the whole screen; less: let go by a finger that had
        /// drawn it in) and its tau (CLOSE_TAU, shorter for a hand faster than the curve).
        close_p: f32,
        close_tau: f32,
        /// Held from the bottom edge: the p the finger's way counts from (1, or where a screen
        /// going back to 1 was caught). The p itself is `pour.x` (TRACK, BACK).
        lip_base: f32,
        /// Going back to 1 while the surface still holds the app under it: the page is not
        /// seen through the outline until it is in the surface (`page_in`).
        page_wait: bool,
        /// Leaving into the edge (the agent went with its page closed): on the closing curve,
        /// from (out, plateau) as they stood, on `leave_tau` (shorter if pushed away faster).
        leaving: bool,
        leave_t: f32,
        leave_tau: f32,
        leave_from: (f32, f32),
        /// The answered swell (agent.js `grow2`), and whether the agent had answered.
        hint: Spr,
        answered: bool,
        /// The finger, in the edge's terms (along it, in from it): where it came down, how far
        /// in it has pulled, how far it has moved at most, its speed in.
        start: (f32, f32),
        held_cy: f32,
        pull: f32,
        moved: f32,
        last: (f32, f32),
        speed: f32,
        t: f32,
        beckon_in: f32,
        /// The tone of the agent's screen, which the droplet's black gives way to as it pours.
        pub tone: u32,
        /// The liquid edge is its form (it pours out of it, or is out): it does not beckon, and it
        /// comes out and settles on the critically damped CALM spring, at its own length, never
        /// past its place and back (interactions `drop.calm`, os/agent.js `show`: `out.to(G().out,
        /// { spring: N.calm })`).
        pub calm: bool,
        /// Its three dots' ink: the accent, or white in Studio (os/looks.css `[data-form="studio"]
        /// .os-drop circle { fill: #ffffff }`).
        pub dots_ink: u32,
    }

    /// One shoulder's curve at parameter `u` (0 at the edge, 1 at the plateau): how far out it
    /// stands (a share of `out`) and how far along it is (a share of the shoulder).
    const fn cubic(u: f32) -> (f32, f32) {
        let (a, b) = (1.0 - u, u);
        let out = 3.0 * a * b * b + b * b * b;
        let along = 3.0 * a * a * b * EASE.0 + 3.0 * a * b * b * (1.0 - (1.0 - EASE.1)) + b * b * b;
        (out, along)
    }

    /// How far out the shoulder stands at `along` (0 to 1 of its length from the edge), a share
    /// of the droplet's out: the curve's parameter found by halving (it rises with `along`).
    fn shoulder_at(along: f32) -> f32 {
        if along <= 0.0 {
            return 0.0;
        }
        if along >= 1.0 {
            return 1.0;
        }
        // (from the table: a print asks at every row, and the halving was most of its time)
        let f = along * SHOULDER_STEPS as f32;
        let i = (f as usize).min(SHOULDER_STEPS - 1);
        let (a, b) = (SHOULDER[i], SHOULDER[i + 1]);
        a + (b - a) * (f - i as f32)
    }

    /// The same by halving, exact (the table is made from it at compile time).
    const fn shoulder_halved(along: f32) -> f32 {
        if along <= 0.0 {
            return 0.0;
        }
        if along >= 1.0 {
            return 1.0;
        }
        let (mut lo, mut hi) = (0.0f32, 1.0f32);
        let mut k = 0;
        while k < 24 {
            let mid = (lo + hi) * 0.5;
            if cubic(mid).1 < along { lo = mid } else { hi = mid }
            k += 1;
        }
        cubic((lo + hi) * 0.5).0
    }

    const SHOULDER_STEPS: usize = 256;
    /// `shoulder_halved` at every 256th of the shoulder: read between two by a straight line, it
    /// is within 1/10 000 of the curve (a tenth of a device px at the whole screen's 840).
    static SHOULDER: [f32; SHOULDER_STEPS + 1] = {
        let mut t = [0.0f32; SHOULDER_STEPS + 1];
        let mut i = 0;
        while i <= SHOULDER_STEPS {
            t[i] = shoulder_halved(i as f32 / SHOULDER_STEPS as f32);
            i += 1;
        }
        t
    };

    /// How much of the agent's page is seen through the outline at `p` (agent.js
    /// `app.style.opacity`: from SEEN_FROM, whole at WHOLE_AT).
    fn seen(p: f32) -> f32 {
        ((p - SEEN_FROM) / (WHOLE_AT - SEEN_FROM)).clamp(0.0, 1.0)
    }

    impl Droplet {
        pub const fn new() -> Self {
            Droplet {
                phase: HIDDEN, top: false, out: Spr::at(0.0), plateau: Spr::at(SIDE.plateau), cy: Spr::at(KEY_Y), wobble: Spr::at(0.0),
                pour: Spr::at(0.0), from: (0.0, 0.0, KEY_Y, SIDE.shoulder), alpha: 1.0, arrived: false, fade_t: 0.0, late: false,
                close_t: 0.0, going: false, waiting: false, close_p: 1.0, close_tau: CLOSE_TAU, lip_base: 1.0, page_wait: false, leaving: false, leave_t: 0.0, leave_tau: CLOSE_TAU, leave_from: (0.0, 0.0),
                hint: Spr::at(0.0), answered: false, start: (0.0, 0.0), held_cy: KEY_Y,
                pull: 0.0, moved: 0.0, last: (0.0, 0.0), speed: 0.0, t: 0.0, beckon_in: BECKON_EVERY, tone: 0xff00_0000, calm: false, dots_ink: super::DOTS_ACCENT,
            }
        }

        fn g(&self) -> Shape {
            if self.top { TOP } else { SIDE }
        }
        /// The edge's length and the screen's depth from it (logical px).
        fn along(&self) -> f32 {
            if self.top { W } else { H }
        }
        fn depth(&self) -> f32 {
            if self.top { H } else { W }
        }
        /// A logical point in the edge's terms: (along it, in from it).
        fn edge_xy(&self, x: f32, y: f32) -> (f32, f32) {
            if self.top { (x, y) } else { (y, W - x) }
        }

        /// A new droplet that keeps what is not its own movement: the tone, the edge it is on,
        /// its clock and whether the agent had answered.
        fn fresh(&self) -> Droplet {
            let mut d = Droplet::new();
            (d.tone, d.top, d.t, d.answered, d.calm, d.dots_ink) = (self.tone, self.top, self.t, self.answered, self.calm, self.dots_ink);
            d
        }

        /// At the top edge or beside the power key (`agentDrop`): taken at once, unless it is
        /// pouring, closing, leaving or held (then when it is next at rest).
        pub fn set_top(&mut self, top: bool) {
            if top == self.top || self.leaving || matches!(self.phase, HELD | LAUNCH | FADE | CLOSING | TRACK | BACK) {
                return;
            }
            let phase = self.phase;
            *self = self.fresh();
            self.top = top;
            let g = self.g();
            self.cy = Spr::at(g.mid);
            self.held_cy = g.mid;
            self.plateau = Spr::at(g.plateau);
            if phase != HIDDEN {
                self.phase = SHOWN;
                self.out = Spr { x: 0.0, v: 0.0, to: g.out };
            }
        }

        pub fn top(&self) -> bool {
            self.top
        }

        /// It comes out of the edge (the agent has come): a wide, shallow bulge that gathers
        /// into its shape on its own spring. Called back while it is still leaving, it turns
        /// round from where it is at the speed it has (agent.js `out.to(G().out)` keeps the
        /// spring's place and speed).
        pub fn show(&mut self) {
            if self.phase != HIDDEN {
                return;
            }
            let g = self.g();
            if self.visible() {
                self.leaving = false;
                self.phase = SHOWN;
                self.out.to = g.out;
                self.plateau.to = g.plateau;
                self.cy.to = g.mid;
                self.beckon_in = FIRST_BECKON;
                return;
            }
            *self = self.fresh();
            self.phase = SHOWN;
            self.cy = Spr::at(g.mid);
            self.held_cy = g.mid;
            // (9 Dec, the owner: "when it goes down from inactive to active ... at the end it just
            // goes back into the edge, not smoothly") with the liquid edge it comes out at its own
            // length on the calm spring: no bulge gathering in, no going past its place and back
            self.plateau = if self.calm { Spr::at(g.plateau) } else { Spr { x: g.plateau * 1.7, v: 0.0, to: g.plateau } };
            self.out.to = g.out;
            self.beckon_in = FIRST_BECKON;
        }

        /// It goes back into the edge: on the closing curve, at full speed from the first
        /// frame, without a wobble (agent.js `hide`: `bump.set(0); glideTo(out, 0, { kind:
        /// 'close', tau: closeTau })`).
        pub fn hide(&mut self) {
            if matches!(self.phase, SHOWN | HELD) {
                self.leave(0.0);
            }
        }

        /// Into the edge from where it stands: what shows of the wobble, the breath and the
        /// answered swell is folded into the start, so nothing jumps. `push`: the finger's
        /// speed toward the edge (px/s of `out`); faster than the curve begins, tau is
        /// shortened to it, never below LEAST_TAU (spring.js `glideTo`).
        fn leave(&mut self, push: f32) {
            let o0 = self.shape().0.max(0.0);
            let tau = if push > 0.0 && o0 > 0.0 { (o0 / push).clamp(LEAST_TAU, CLOSE_TAU) } else { CLOSE_TAU };
            let p0 = self.plateau.x + self.hint.x;
            self.phase = HIDDEN;
            self.wobble = Spr::at(0.0);
            self.hint = Spr::at(0.0);
            self.leaving = o0 > 0.3;
            self.leave_t = 0.0;
            self.leave_tau = tau;
            self.leave_from = (o0, p0);
            self.out = if self.leaving { Spr { x: o0, v: -o0 / tau, to: 0.0 } } else { Spr::at(0.0) };
            self.plateau = Spr { x: p0, v: 0.0, to: self.g().plateau * 0.6 };
        }

        /// The agent's screen has left: it runs back into the liquid on the closing curve
        /// (rounds 33 and 34), from filling the screen to the liquid at rest; `going` (the agent
        /// has gone too) and the liquid runs back into the edge on the same curve from the same
        /// moment, so everything goes into the edge without a stop on the way.
        pub fn close(&mut self, going: bool) {
            self.close_from(going, 1.0, 0.0);
        }

        /// The closing from `p` of the way (the outline a finger had drawn in, or 1), let go at
        /// `v` (p a second, toward 0 negative): agent.js `shrink(v)`, glideTo's close. A hand
        /// faster than the curve begins shortens its tau until the curve begins at the hand's
        /// speed, never below LEAST_TAU (spring.js `glideTo`): it never jumps or overshoots.
        pub fn close_from(&mut self, going: bool, p: f32, v: f32) {
            *self = self.fresh();
            let g = self.g();
            let p = p.clamp(0.0, LIP_MOST);
            self.phase = CLOSING;
            self.going = going;
            self.close_t = 0.0;
            self.close_p = p;
            self.close_tau = if p > 0.0 && -v > 0.0 { (p / -v).clamp(LEAST_TAU, CLOSE_TAU) } else { CLOSE_TAU };
            self.out = Spr::at(g.out);
            self.plateau = Spr::at(g.plateau);
            self.cy = Spr::at(g.mid);
            self.held_cy = g.mid;
        }

        /// The agent's screen held by a finger from the bottom edge (os/agent.js `lip`, round
        /// 35): while it drags, the screen IS the liquid's outline at p = 1 + `way` (the
        /// finger's way since the drag began, a share of the span; up is negative), between
        /// LIP_LEAST and LIP_MOST. Caught while it goes back to 1, the way counts from where it
        /// stands, so nothing jumps. `going`: the agent has gone (the liquid at rest is itself
        /// in the edge). The p drawn.
        pub fn track(&mut self, way: f32, going: bool) -> f32 {
            if self.phase != TRACK {
                let base = if self.phase == BACK { self.pour.x } else { 1.0 };
                let was_going = self.phase == BACK && self.going;
                // (caught on its way back before the page was in the surface: the app under it is
                // there still, never seen through the outline)
                let page_wait = self.phase == BACK && self.page_wait;
                *self = self.fresh();
                let g = self.g();
                self.phase = TRACK;
                self.going = going || was_going;
                self.lip_base = base;
                self.page_wait = page_wait;
                self.out = Spr::at(g.out);
                self.plateau = Spr::at(g.plateau);
                self.cy = Spr::at(g.mid);
                self.held_cy = g.mid;
            }
            let p = (self.lip_base + way).clamp(LIP_LEAST, LIP_MOST);
            self.pour = Spr::at(p);
            self.alpha = if self.page_wait { 1.0 } else { 1.0 - seen(p) };
            p
        }

        /// Held from the bottom edge or going back to 1: the p it stands at and its speed.
        pub fn tracked(&self) -> Option<(f32, f32)> {
            matches!(self.phase, TRACK | BACK).then_some((self.pour.x, self.pour.v))
        }

        /// Let go short of closing (agent.js: `p.to(1, { velocity })`): back to the whole
        /// screen on the sheet spring at the hand's speed `v` (p a second), the agent's page
        /// seen again from SEEN_FROM on the way. `page`: the surface holds the page already;
        /// else (the app under it is seen round the outline) the page is not seen through the
        /// outline until it is (`page_in`).
        pub fn track_back(&mut self, v: f32, page: bool) {
            if self.phase == TRACK {
                self.phase = BACK;
                self.pour.v = v.clamp(-40.0, 40.0);
                self.pour.to = 1.0;
                self.page_wait = !page;
            }
        }

        /// The surface holds the agent's page again (a frame was handed over while it goes back).
        /// Come after the way had passed where the page is first seen, it comes in on its own
        /// short ease (QUICK), as a page late for the opening does, never cut in at the way's
        /// place.
        pub fn page_in(&mut self) {
            if !self.page_wait {
                return;
            }
            self.page_wait = false;
            if self.phase == BACK && self.pour.x >= SEEN_FROM {
                self.late = true;
                self.fade_t = 0.0;
            }
        }

        /// Let go to close (agent.js `shrink(v)`): the closing from where the outline stands, at
        /// the hand's speed `v` (p a second).
        pub fn track_close(&mut self, v: f32) {
            if let Some((p, _)) = self.tracked() {
                let going = self.going;
                self.close_from(going, p, v);
            }
        }

        /// Held whole, the closing not begun, until `go`: Display waits for the app under it to
        /// hand over a frame, so the screen never runs back over the agent's last one.
        pub fn hold(&mut self) {
            if self.phase == CLOSING {
                self.waiting = true;
            }
        }

        pub fn go(&mut self) {
            self.waiting = false;
        }

        pub fn waiting(&self) -> bool {
            self.phase == CLOSING && self.waiting
        }

        /// The agent has gone while its screen runs back: the liquid goes with it.
        pub fn go_too(&mut self) {
            if self.phase == CLOSING {
                self.going = true;
            }
        }

        /// Whether the agent has answered. When it has, with its page closed, the liquid swells
        /// once by HINT_BY and back and beckons (agent.js `hint`).
        pub fn set_answered(&mut self, on: bool) {
            if on && !self.answered && matches!(self.phase, SHOWN | HELD) {
                self.hint = Spr { x: self.hint.x, v: self.hint.v, to: HINT_BY };
                self.wobble.v += BECKON;
            }
            self.answered = on;
        }

        /// How much of the screen the closing still fills (1 to 0).
        fn closing(&self) -> f32 {
            self.close_p * expf(-self.close_t / self.close_tau)
        }

        /// How far the screen stands poured out of the liquid now, while it runs back into it or
        /// a finger holds it (None: neither).
        pub fn lip_p(&self) -> Option<f32> {
            match self.phase {
                CLOSING => Some(self.closing()),
                TRACK | BACK => Some(self.pour.x),
                _ => None,
            }
        }

        /// The shape now in the edge's terms: out, the plateau's half, its middle along the
        /// edge, the shoulder (logical px).
        fn shape(&self) -> (f32, f32, f32, f32) {
            let lerp = |a: f32, b: f32, k: f32| a + (b - a) * k;
            // The lip switches surfaces at the same progress on either edge.
            // Scale its overscan with depth so even the bottom corners are
            // hidden at 0.865. Opening keeps its own original sweep.
            let sweep = if self.top && self.lip_p().is_some() { SWEEP * (H / W) } else { SWEEP };
            let pour = |(o, half, cy, sh): (f32, f32, f32, f32), p: f32| {
                (
                    lerp(o, self.depth() + sweep, p),
                    lerp(half, self.along() / 2.0 + SWEEP, (1.2 * p).min(1.0)),
                    lerp(cy, self.along() / 2.0, p),
                    sh + WAVE * sinf(core::f32::consts::PI * p.min(1.0)),
                )
            };
            if matches!(self.phase, LAUNCH | FADE) {
                return pour(self.from, self.pour.x.clamp(0.0, 1.05));
            }
            let g = self.g();
            let breath = BREATH * sinf(self.t * BREATH_RATE);
            if let Some(p) = self.lip_p() {
                // the outline of opening, run back from the whole screen to the liquid at rest,
                // breathing as it will at rest (agent.js keeps `idle` while it closes: the liquid
                // it ends in is the one that goes on, no step); going, from a liquid that is
                // itself running back into the edge. Held from the bottom edge, the same outline
                // at the finger's p (agent.js: one `p` for both)
                let o = if self.going { g.out * p } else { g.out + breath };
                return pour((o, g.plateau / 2.0, g.mid, g.shoulder + g.grows * o), p);
            }
            let alive = if self.phase == SHOWN && self.out.x > 0.5 { breath } else { 0.0 };
            let o = (self.out.x + self.wobble.x + alive).max(0.0);
            (o, (self.plateau.x + self.hint.x) / 2.0, self.cy.x, g.shoulder + g.grows * o)
        }

        /// How far in from its edge the droplet reaches at `a` along it (logical px; 0: not
        /// there): rows down the right edge beside the power key, columns across the top.
        pub fn reach_at(&self, a: f32) -> f32 {
            self.outline().at(a)
        }

        /// Its outline as it stands now, worked out once (a print asks how far it reaches at every
        /// row: the shape, its breath's sine with it, is the same for all of them).
        pub fn outline(&self) -> Outline {
            let (o, half, cy, sh) = self.shape();
            Outline { o, half, cy, sh }
        }

        /// The colour it is drawn in now: black, giving way to the agent's screen's tone over
        /// the first quarter of the pour (and back to black over the last of the closing).
        pub fn colour(&self) -> u32 {
            let p = match self.phase {
                LAUNCH | FADE => self.pour.x,
                CLOSING | TRACK | BACK => self.lip_p().unwrap_or(0.0),
                _ => return 0xff00_0000,
            };
            let k = (p / MELTS).clamp(0.0, 1.0);
            let ch = |s: u32| (((self.tone >> s) & 255) as f32 * k) as u32;
            0xff00_0000 | ch(16) << 16 | ch(8) << 8 | ch(0)
        }

        /// A finger lands at (x, y), logical px, at `t` s: true if it takes the droplet.
        pub fn press(&mut self, x: f32, y: f32, t: f32) -> bool {
            if self.phase != SHOWN {
                return false;
            }
            let (a, d) = self.edge_xy(x, y);
            let (o, half, cy, sh) = self.shape();
            if d > o + 30.0 || (a - cy).abs() > half + sh * 0.5 + 24.0 {
                return false;
            }
            self.phase = HELD;
            self.start = (a, d);
            self.held_cy = self.cy.x;
            self.pull = 0.0;
            self.moved = 0.0;
            self.last = (d, t);
            self.speed = 0.0;
            // (as agent.js onStart: `bump.set(0)`, and held it does not breathe)
            self.wobble = Spr::at(0.0);
            true
        }

        /// The finger's speed is forgotten once it has stopped: Touch reports changes only, so
        /// a finger held still says nothing, and its last moving speed must not outlive it.
        fn forget(&mut self, t: f32) {
            let idle = t - self.last.1 - IDLE_GRACE;
            if idle > 0.0 {
                self.speed *= expf(-idle / IDLE_TAU);
            }
        }

        /// The finger moved: the droplet follows it in, one to one (pushed back toward the edge
        /// it gives half as much and keeps 3, agent.js onMove); its middle follows it along the
        /// edge by half, and its plateau grows by a quarter of the pull.
        pub fn drag(&mut self, x: f32, y: f32, t: f32) {
            if self.phase != HELD {
                return;
            }
            let g = self.g();
            let (a, d) = self.edge_xy(x, y);
            self.pull = d - self.start.1;
            self.moved = self.moved.max((a - self.start.0).abs()).max(self.pull.abs());
            self.forget(t);
            let dt = t - self.last.1;
            if dt > 0.004 {
                let v = (d - self.last.0) / dt;
                self.speed = self.speed * 0.4 + v * 0.6;
                self.last = (d, t);
            }
            let follow = (a - self.start.0).clamp(-70.0, 70.0) * FOLLOWS;
            let out = if self.pull >= 0.0 { g.out + self.pull } else { (g.out + self.pull * 0.5).max(3.0) };
            for (s, to) in [(&mut self.out, out), (&mut self.plateau, g.plateau + self.pull.max(0.0) / 4.0), (&mut self.cy, self.held_cy + follow)] {
                s.to = to;
                s.x = to;
                s.v = 0.0;
            }
        }

        /// The finger lifted at `t` s: OPEN if the agent's page is to open, AWAY if it was
        /// pushed back into the edge, else NOTHING (it returns on its own spring with the
        /// finger's speed; a tap kicks it in).
        pub fn release(&mut self, t: f32) -> u8 {
            if self.phase != HELD {
                return NOTHING;
            }
            let g = self.g();
            self.forget(t);
            // (os/agent.js: pulled `commit − out` from where it stands, or flicked in)
            // (a tap opens it too, os/agent.js: the dots say it can be opened)
            if self.pull >= COMMIT - g.out || self.speed >= FLICK || self.moved < TAP_SLOP {
                self.launch();
                return OPEN;
            }
            if self.pull <= -PUSH_AWAY + 0.5 {
                // into the edge at the speed it was pushed (it moved at half the finger's)
                self.leave((-self.speed * 0.5).max(0.0));
                return AWAY;
            }
            self.phase = SHOWN;
            self.out.to = g.out;
            self.out.v = (if self.pull < 0.0 { self.speed * 0.5 } else { self.speed }).clamp(-2000.0, 2000.0);
            self.plateau.to = g.plateau;
            self.cy.to = g.mid;
            self.beckon_in = BECKON_EVERY;
            NOTHING
        }

        /// The agent's screen pours out of it (round 32): cut by the same outline as it grows
        /// on Apple's cover spring. Thrown open, the pour keeps the finger's speed (agent.js
        /// `grow(v / depth())`), in progress a second over the way the outline runs; never more
        /// than the spring's own w, so the critically damped pour cannot pass 1 (nothing under
        /// it is given back while it pours).
        fn launch(&mut self) {
            self.from = self.shape();
            self.phase = LAUNCH;
            let way = (self.depth() + SWEEP - self.from.0).max(1.0);
            let w = core::f32::consts::TAU / OPEN_RESPONSE;
            self.pour = Spr { x: 0.0, v: (self.speed.max(0.0) / way).min(w), to: 1.0 };
        }

        /// The agent's page is in front: it is seen from SEEN_FROM of the pour and whole at
        /// WHOLE_AT (agent.js `app.style.opacity`), and what filled the screen goes.
        pub fn fade(&mut self) {
            if self.phase == LAUNCH && !self.arrived {
                self.arrived = true;
                // (it came after the pour had passed where it is first seen: it comes in on its
                // own short ease, not cut in at the pour's place)
                self.late = self.pour.x >= SEEN_FROM;
            }
        }

        /// One frame; true while anything moves.
        pub fn step(&mut self, dt: f32) -> bool {
            let dt = dt.clamp(0.0, 0.05);
            self.t += dt;
            if self.phase == CLOSING {
                if self.waiting {
                    // held whole: nothing moves, nothing to print again until it goes
                    return false;
                }
                self.close_t += dt;
                // (ended where what is left of the way, 0.0005 of 405, is a fifth of a point:
                // the liquid at rest it hands over to shows no step)
                if self.closing() < 0.0005 {
                    let going = self.going;
                    *self = self.fresh();
                    if !going {
                        // the liquid at rest, and still (round 34: no wobble after it)
                        let g = self.g();
                        self.phase = SHOWN;
                        self.out = Spr::at(g.out);
                        self.plateau = Spr::at(g.plateau);
                        self.cy = Spr::at(g.mid);
                        self.held_cy = g.mid;
                    }
                }
                return true;
            }
            if self.phase == TRACK {
                // the finger holds it: it moves only as the finger does (printed at each move)
                return false;
            }
            if self.phase == BACK {
                if self.page_wait && !self.pour.moving() {
                    // back at 1 before the page is in the surface: the tone over all of it (never
                    // the app under it bare) until the page comes (`page_in`), nothing to print
                    return false;
                }
                self.pour.step(dt, SHEET, UNIT);
                self.alpha = if self.page_wait {
                    1.0
                } else if self.late {
                    self.fade_t += dt;
                    1.0 - super::ease_out(self.fade_t / QUICK)
                } else {
                    1.0 - seen(self.pour.x)
                };
                if !self.pour.moving() && self.alpha <= 0.0 {
                    // whole again: the agent's page alone, nothing over it
                    *self = self.fresh();
                }
                return true;
            }
            if self.leaving {
                // x = x0 · e^(−t / tau): the closing's own curve, at full speed from the first frame
                self.leave_t += dt;
                let k = expf(-self.leave_t / self.leave_tau);
                let ((o0, p0), tau, p_to) = (self.leave_from, self.leave_tau, self.g().plateau * 0.6);
                self.out = Spr { x: o0 * k, v: -o0 * k / tau, to: 0.0 };
                self.plateau = Spr { x: p_to + (p0 - p_to) * k, v: -(p0 - p_to) * k / tau, to: p_to };
                self.cy.step(dt, SHAPE, PX);
                if self.out.x < 0.3 {
                    self.leaving = false;
                    self.out = Spr::at(0.0);
                    self.plateau = Spr::at(p_to);
                }
                return true;
            }
            let mut moving = false;
            if matches!(self.phase, LAUNCH | FADE) {
                moving |= self.pour.step(dt, (OPEN_RESPONSE, 1.0), UNIT);
                if self.phase == LAUNCH && self.arrived && self.pour.x >= SEEN_FROM {
                    // seen from here on the pour's own progress (or, `late`, on its own ease):
                    // decided when the page came, never by how far one frame's step went past
                    self.phase = FADE;
                    self.fade_t = 0.0;
                }
            } else {
                let shape = if self.calm { CALM } else { SHAPE };
                moving |= self.out.step(dt, shape, PX);
                moving |= self.plateau.step(dt, shape, PX);
                moving |= self.cy.step(dt, SHAPE, PX);
                moving |= self.wobble.step(dt, WOBBLE, PX);
                moving |= self.hint.step(dt, HINT, PX);
                if self.hint.to > 0.0 && !self.hint.moving() {
                    // swelled: and back (agent.js `grow2.to(hintBy).then(() => grow2.to(0))`)
                    self.hint.to = 0.0;
                    moving = true;
                }
                if self.phase == SHOWN {
                    // it says it can be pulled: once every few seconds it bulges in
                    self.beckon_in -= dt;
                    if self.beckon_in <= 0.0 && !self.calm {
                        self.beckon_in = BECKON_EVERY;
                        self.wobble.v += BECKON;
                    }
                }
            }
            if self.phase == FADE {
                self.fade_t += dt;
                self.alpha = if self.late {
                    1.0 - super::ease_out(self.fade_t / QUICK)
                } else {
                    1.0 - ((self.pour.x - SEEN_FROM) / (WHOLE_AT - SEEN_FROM)).clamp(0.0, 1.0)
                };
                if self.alpha <= 0.0 {
                    *self = self.fresh();
                    return true;
                }
                moving = true;
            }
            // it breathes while it is out: always a frame to draw
            moving || self.phase == HELD || self.phase == SHOWN
        }

        /// It moves on its own (a frame would print it differently): out and breathing, pouring,
        /// fading, closing, going back to 1 or leaving; not while a finger holds the screen still,
        /// a closing waits for the app under it, or it waits at 1 for the agent's page.
        pub fn animates(&self) -> bool {
            self.visible()
                && self.phase != TRACK
                && !self.waiting()
                && !(self.phase == BACK && self.page_wait && !self.pour.moving())
        }

        /// Shown at all (or on its way in or out).
        pub fn visible(&self) -> bool {
            self.phase != HIDDEN || self.out.x > 0.3 || self.out.moving()
        }

        /// Filling the screen: Display holds the app's frames back.
        pub fn covers(&self) -> bool {
            matches!(self.phase, LAUNCH | FADE)
        }

        /// Logical (along, in) ranges to device (x0, y0, x1, y1).
        fn device(&self, a0: f32, a1: f32, d: f32) -> (u32, u32, u32, u32) {
            let (a0, a1) = (a0.max(0.0), a1.min(self.along()));
            let d = d.min(self.depth());
            if self.top {
                ((a0 * SCALE) as u32, 0, (a1 * SCALE) as u32, (d * SCALE) as u32)
            } else {
                (((W - d) * SCALE) as u32, (a0 * SCALE) as u32, (W * SCALE) as u32, (a1 * SCALE) as u32)
            }
        }

        /// The device rows and columns it can reach this frame (x0, y0, x1, y1).
        pub fn bounds(&self) -> (u32, u32, u32, u32) {
            let (o, half, cy, sh) = self.shape();
            let (x0, y0, x1, y1) = self.device(cy - half - sh - 1.0, cy + half + sh + 1.0, o + BREATH + 2.0);
            (x0, y0, x1.max(x0), y1.max(y0))
        }

        /// The hit area for a finger, device px (x0, y0, x1, y1), while it can be taken.
        pub fn hit(&self) -> Option<(u32, u32, u32, u32)> {
            if self.phase != SHOWN {
                return None;
            }
            let (o, half, cy, sh) = self.shape();
            let half = half + sh * 0.5 + 24.0;
            Some(self.device(cy - half, cy + half, o + 30.0))
        }

        /// How much of the device pixel (px, py) the droplet covers, 0 to 1.
        pub fn cover(&self, px: u32, py: u32) -> f32 {
            let (a, d) = if self.top { (px, py) } else { (py, (W * SCALE) as u32 - 1 - px) };
            let reach = self.reach_at((a as f32 + 0.5) / SCALE) * SCALE;
            ((reach - d as f32).clamp(0.0, 1.0)) * self.alpha
        }

        pub fn alpha(&self) -> f32 {
            self.alpha
        }

        /// Its middle along the edge now (logical px).
        pub fn middle(&self) -> f32 {
            self.shape().2
        }

        /// The three loading dots (round 33), device px: their middles and radii, while it has
        /// not been pulled.
        pub fn dots(&self, mut f: impl FnMut(f32, f32, f32)) {
            // poured out they go with the screen, and they come back as it runs in: gone past a
            // twelfth of the way (agent.js `clamp(1 − p · 12)`), so they never pop in at the end
            // of a closing. Where they stand is the liquid's own place, not the pour's outline
            let g = self.g();
            let (p, (o, cy), going) = match self.phase {
                SHOWN | HELD => {
                    let (o, _, cy, _) = self.shape();
                    (0.0, (o, cy), 1.0)
                }
                LAUNCH | FADE => (self.pour.x, (self.from.0, self.from.2), 1.0),
                CLOSING | TRACK | BACK => {
                    let p = self.lip_p().unwrap_or(0.0);
                    if self.going { (p, (g.out * p, g.mid), p) } else { (p, (g.out + BREATH * sinf(self.t * BREATH_RATE), g.mid), 1.0) }
                }
                _ => return,
            };
            let seen = (1.0 - self.pull.max(0.0) / DOT_GONE_AT).clamp(0.0, 1.0) * (1.0 - p * 12.0).clamp(0.0, 1.0) * (self.out.x / g.out).clamp(0.0, 1.0) * going;
            if seen < 0.02 {
                return;
            }
            // half way out beside the key; under the camera at the top
            let d = if self.top { TOP_DOTS_AT + (o - g.out) } else { (o / 2.0 + 0.5).max(5.0) };
            for i in 0..3 {
                let a = cy + (i as f32 - 1.0) * DOT_GAP;
                let u = 0.5 + 0.5 * sinf((self.t / DOT_PERIOD - i as f32 * 0.18) * core::f32::consts::TAU);
                let r = DOT_R * (DOT_LOW + (1.0 - DOT_LOW) * u) * seen;
                let (x, y) = if self.top { (a, d) } else { (W - d, a) };
                f(x * SCALE, y * SCALE, r * SCALE);
            }
        }
    }
}

/// How far the top droplet reaches down at each column (device px), for a print to fill once:
/// a row composed at a time then reads it rather than working the curve out at every pixel.
pub fn reach_columns(d: &droplet::Droplet, out: &mut [f32]) {
    let o = d.outline();
    for (x, r) in out.iter_mut().enumerate() {
        *r = if d.visible() { o.at((x as f32 + 0.5) / 2.0) * 2.0 } else { 0.0 };
    }
}

/// `a` with `b` laid over it by `w` of 256 (the whole-cover pixels of a translucent print share
/// one weight, worked out once).
fn mix_w(a: u32, b: u32, w: u32) -> u32 {
    source_over_256(a, b, w)
}

/// The side outline alone over transparent scanout, identical to paint_droplet.
pub fn side_mask(row: &mut [u32], x: u32, y: u32, d: &droplet::Droplet, o: &droplet::Outline) {
    let edge = W as f32 - o.at((y as f32 + 0.5) / 2.0) * 2.0;
    let i = (edge as u32).saturating_sub(x).min(row.len() as u32) as usize;
    row[..i].fill(0);
    if i < row.len() {
        let rgb = d.colour() & 0x00ff_ffff;
        let alpha = d.alpha();
        row[i..].fill(mix_w(0, rgb, (alpha * 256.0) as u32));
        let cover = (x + i as u32 + 1) as f32 - edge;
        if cover < 1.0 {
            row[i] = mix(0, rgb, cover * alpha);
        }
    }
}

/// The droplet over what is under it, inside its bounds and the pen's clip: beside the power key
/// each row a span from the edge, its inner end the only pixel mixed by its cover; at the top each
/// column one (`cols`: its reach, `reach_columns`); then its three dots in the accent. Translucent
/// (the page seen through it), every pixel is mixed by one integer weight.
/// `body`: false while the liquid edge holds it (one outline, drawn by the edge: os/edge.js
/// `data-holds`, the droplet keeps only its dots).
pub fn paint_droplet(p: &mut Pen<impl Hardware>, d: &droplet::Droplet, o: &droplet::Outline, cols: Option<&[f32]>, dots: bool, body: bool) {
    let (x0, y0, x1, y1) = d.bounds();
    let y1 = if body { y1 } else { y0 };
    let colour = d.colour() & 0x00ff_ffff;
    let alpha = d.alpha();
    if alpha <= 0.0 || !d.visible() {
        // (the agent's page whole under a finger at the bottom edge: nothing of it over the page,
        // and no dots, which are gone past a twelfth of the pour)
        return;
    }
    let solid = 0xff00_0000 | colour;
    let weight = (alpha.clamp(0.0, 1.0) * 256.0) as u32;
    let clip = p.clip;
    for py in y0.max(clip.y0)..y1.min(super::H).min(clip.y1) {
        if d.top() {
            let Some((first, row)) = p.span(py, x0, x1) else { continue };
            for (i, px) in row.iter_mut().enumerate() {
                let x = first as usize + i;
                let reach = match cols {
                    Some(c) => c.get(x).copied().unwrap_or(0.0),
                    None => o.at((x as f32 + 0.5) / 2.0) * 2.0,
                };
                let cover = (reach - py as f32).clamp(0.0, 1.0);
                if cover >= 1.0 {
                    *px = if alpha >= 1.0 { solid } else { mix_w(*px, colour, weight) };
                } else if cover > 0.0 {
                    *px = mix(*px, colour, cover * alpha);
                }
            }
        } else {
            let reach = o.at((py as f32 + 0.5) / 2.0) * 2.0;
            if reach <= 0.0 {
                continue;
            }
            let edge = W as f32 - reach;
            let Some((first, row)) = p.span(py, floor(edge).max(0) as u32, x1) else { continue };
            for (i, px) in row.iter_mut().enumerate() {
                let cover = ((first + i as u32) as f32 + 1.0 - edge).clamp(0.0, 1.0);
                if cover >= 1.0 {
                    *px = if alpha >= 1.0 { solid } else { mix_w(*px, colour, weight) };
                } else if cover > 0.0 {
                    *px = mix(*px, colour, cover * alpha);
                }
            }
        }
    }
    if dots {
        let ink = d.dots_ink & 0x00ff_ffff;
        d.dots(|cx, cy, r| disc_rows(p, cx, cy, r, ink, 1.0, super::H as i32));
    }
}

/// Where the droplet stands over row `y` (device px), as one print sees it: the columns it
/// covers at all (x0..x1, its inner edge's pixel mixed). None: not on this row. `o`: its outline
/// (`Droplet::outline`), `cols`: the top one's reach a column.
pub fn droplet_row(d: &droplet::Droplet, o: &droplet::Outline, y: u32, cols: Option<&[f32]>) -> Option<(u32, u32)> {
    if !d.visible() || d.alpha() <= 0.0 {
        return None;
    }
    let (x0, y0, x1, y1) = d.bounds();
    if y < y0 || y >= y1 {
        return None;
    }
    if d.top() {
        let c = cols?;
        let (mut a, mut b) = (x1, x0);
        // (the reach rises to the middle and falls after it: the first and last columns over y)
        for x in x0..x1.min(c.len() as u32) {
            if c[x as usize] > y as f32 {
                a = x;
                break;
            }
        }
        for x in (x0..x1.min(c.len() as u32)).rev() {
            if c[x as usize] > y as f32 {
                b = x + 1;
                break;
            }
        }
        (a < b).then_some((a, b))
    } else {
        let reach = o.at((y as f32 + 0.5) / 2.0) * 2.0;
        (reach > 0.0).then(|| ((floor(W as f32 - reach).max(0) as u32), W))
    }
}

/// The box (x0, y0, x1, y1) the droplet's three loading dots stand in, if they show.
pub fn dots_box(d: &droplet::Droplet) -> Option<(u32, u32, u32, u32)> {
    if !d.visible() || d.alpha() <= 0.0 {
        return None;
    }
    let mut b = (W, super::H, 0, 0);
    d.dots(|cx, cy, r| {
        b = (
            b.0.min(floor(cx - r - 1.0).max(0) as u32),
            b.1.min(floor(cy - r - 1.0).max(0) as u32),
            b.2.max((ceil(cx + r + 1.0).max(0) as u32 + 1).min(W)),
            b.3.max((ceil(cy + r + 1.0).max(0) as u32 + 1).min(super::H)),
        );
    });
    (b.0 < b.2 && b.1 < b.3).then_some(b)
}

/// The pour's colour on a pixel it covers by `cover` now, that it covered by `old` in the colour
/// `was` when that was printed, the pixel holding `cur` (what scanout shows): what lay under it
/// is worked back out of `cur`, so a pour that only grows is painted over scanout (nothing of the
/// app's surface: it may hold the agent's page by now) without its edge darkening frame by frame.
pub fn regrow(cur: u32, was: u32, old: f32, colour: u32, cover: f32) -> u32 {
    if cover >= 1.0 {
        return 0xff00_0000 | colour;
    }
    let old = old.clamp(0.0, 0.98);
    let ch = |s: u32| {
        let (c, w) = (((cur >> s) & 255) as f32, ((was >> s) & 255) as f32);
        let under = ((c - w * old) / (1.0 - old)).clamp(0.0, 255.0);
        let n = under + (((colour >> s) & 255) as f32 - under) * cover.clamp(0.0, 1.0);
        ((n + 0.5) as u32).min(255) << s
    };
    0xff00_0000 | ch(16) | ch(8) | ch(0)
}
