//! Immediate-mode declarative auto-layout UI for VioletOS Rust apps.
//!
//! Handles the 720x1600 screen, shared header + `< Home` button, automatic
//! vertical/row layout with >= 120px touch targets, non-clipping text sizing,
//! and headless `VIOLET_FAKE=1` testing on macOS without changing app code.
use std::fs::OpenOptions;
use std::io::Write;
use std::time::Duration;

use crate::canvas::{Canvas, Color, Rect};
use crate::colors;
use crate::device::{self, Screen, W};
use crate::paper;
use crate::text::Fonts;

#[derive(Clone)]
struct RecordedButton {
    label: String,
    rect: Rect,
}

#[derive(Clone)]
struct RecordedText {
    text: String,
    x: i32,
    y: i32,
    w: i32,
}

/// Immediate-mode UI layout cursor for a single frame.
pub struct Ui<'a> {
    canvas: Option<&'a mut Canvas>,
    fonts: Option<&'a Fonts>,
    y: i32,
    x: i32,
    w: i32,
    tap: Option<(i32, i32)>,
    tap_label: Option<String>,
    buttons: Vec<RecordedButton>,
    texts: Vec<RecordedText>,
    /// True if a button was clicked on this frame (triggers immediate redraw).
    pub mutated: bool,
}

impl<'a> Ui<'a> {
    fn new(canvas: Option<&'a mut Canvas>, fonts: Option<&'a Fonts>, tap: Option<(i32, i32)>, tap_label: Option<String>) -> Self {
        Self {
            canvas,
            fonts,
            y: 256,
            x: 40,
            w: (W as i32) - 80,
            tap,
            tap_label,
            buttons: Vec::new(),
            texts: Vec::new(),
            mutated: false,
        }
    }

    fn fit_size(&self, text: &str, max_w: i32, preferred: f32) -> f32 {
        if let Some(fonts) = self.fonts {
            for &sz in &[preferred, 88.0, 64.0, 48.0, 40.0, 32.0, 24.0] {
                if sz <= preferred && fonts.bold(sz).width(text) <= max_w {
                    return sz;
                }
            }
            24.0
        } else {
            let est = (text.len() as f32) * preferred * 0.52;
            if est <= max_w as f32 { preferred } else { 32.0 }
        }
    }

    fn text_width(&self, text: &str, sz: f32) -> i32 {
        if let Some(fonts) = self.fonts {
            fonts.bold(sz).width(text)
        } else {
            ((text.len() as f32) * sz * 0.52) as i32
        }
    }

    /// Draw a rounded stat card with a muted label and a large centered value/status.
    pub fn card_stat(&mut self, label: &str, value: &str) {
        let h = 230;
        let r = Rect::new(self.x, self.y, self.x + self.w, self.y + h);
        let vsz = self.fit_size(value, self.w - 48, 72.0);
        let lsz = self.fit_size(label, self.w - 48, 36.0);
        if let (Some(c), Some(fonts)) = (self.canvas.as_deref_mut(), self.fonts) {
            paper::slab(c, r, 28.0, colors::PANEL);
            fonts.regular(lsz).centered(c, label, r.x0 + 24, r.x1 - 24, r.y0 + 72, colors::MUTED);
            fonts.bold(vsz).centered(c, value, r.x0 + 24, r.x1 - 24, r.y0 + 168, colors::INK);
        }
        let lw = self.text_width(label, lsz);
        let vw = self.text_width(value, vsz);
        self.texts.push(RecordedText { text: label.to_string(), x: r.x0 + (r.width() - lw) / 2, y: r.y0 + 36, w: lw });
        self.texts.push(RecordedText { text: value.to_string(), x: r.x0 + (r.width() - vw) / 2, y: r.y0 + 100, w: vw });
        self.y += h + 24;
    }

    /// Draw a single centered status line.
    pub fn status(&mut self, text: &str) {
        let sz = self.fit_size(text, self.w, 42.0);
        let tw = self.text_width(text, sz);
        if let (Some(c), Some(fonts)) = (self.canvas.as_deref_mut(), self.fonts) {
            fonts.bold(sz).centered(c, text, self.x, self.x + self.w, self.y + 44, colors::INK);
        }
        self.texts.push(RecordedText { text: text.to_string(), x: self.x + (self.w - tw) / 2, y: self.y + 8, w: tw });
        self.y += 68;
    }

    /// Reserve a custom drawing area (for games, boards, or sketchpads).
    pub fn canvas<F: FnOnce(&mut Canvas, Rect)>(&mut self, height: i32, draw: F) {
        let r = Rect::new(self.x, self.y, self.x + self.w, self.y + height);
        if let Some(c) = self.canvas.as_deref_mut() {
            paper::slab(c, r, 24.0, colors::PANEL);
            draw(c, r);
        }
        self.y += height + 24;
    }

    /// Add vertical space.
    pub fn spacer(&mut self, px: i32) {
        self.y += px;
    }

    fn draw_button_rect(&mut self, r: Rect, label: &str, bg: Color, ink: Color) -> bool {
        let sz = self.fit_size(label, r.width() - 24, 40.0);
        let tw = self.text_width(label, sz);
        if let (Some(c), Some(fonts)) = (self.canvas.as_deref_mut(), self.fonts) {
            crate::button(c, &fonts.bold(sz), r, label, bg, ink);
        }
        self.buttons.push(RecordedButton { label: label.to_string(), rect: r });
        self.texts.push(RecordedText {
            text: label.to_string(),
            x: r.x0 + (r.width() - tw) / 2,
            y: r.y0 + (r.height() - sz as i32) / 2,
            w: tw,
        });
        let hit = self.tap_label.as_deref() == Some(label)
            || self.tap.map_or(false, |(tx, ty)| r.contains(tx, ty));
        if hit {
            self.mutated = true;
        }
        hit
    }

    /// Full-width standard button (130px tall). Returns true when tapped.
    pub fn button(&mut self, label: &str) -> bool {
        let r = Rect::new(self.x, self.y, self.x + self.w, self.y + 130);
        self.y += 130 + 20;
        self.draw_button_rect(r, label, colors::PANEL, colors::INK)
    }

    /// Full-width accented primary button (130px tall). Returns true when tapped.
    pub fn primary_button(&mut self, label: &str) -> bool {
        let r = Rect::new(self.x, self.y, self.x + self.w, self.y + 130);
        self.y += 130 + 20;
        self.draw_button_rect(r, label, colors::ACCENT, colors::BACKGROUND)
    }

    /// Horizontal row of equal-width buttons (130px tall). Returns index of tapped button if any.
    pub fn button_row(&mut self, labels: &[(&str, bool)]) -> Option<usize> {
        let n = labels.len().max(1) as i32;
        let gap = 20;
        let bw = (self.w - gap * (n - 1)) / n;
        let y0 = self.y;
        self.y += 130 + 20;
        let mut clicked = None;
        for (i, &(label, primary)) in labels.iter().enumerate() {
            let bx = self.x + (i as i32) * (bw + gap);
            let r = Rect::new(bx, y0, bx + bw, y0 + 130);
            let (bg, ink) = if primary { (colors::ACCENT, colors::BACKGROUND) } else { (colors::PANEL, colors::INK) };
            if self.draw_button_rect(r, label, bg, ink) {
                clicked = Some(i);
            }
        }
        clicked
    }

    fn write_trace_frame(&self, title: &str, path: &str) {
        let mut s = String::from("{\"texts\":[");
        let esc = |v: &str| v.replace('\\', "\\\\").replace('"', "\\\"");
        // Include header title and Home button
        s.push_str(&format!("{{\"t\":\"{}\",\"x\":40,\"y\":166,\"w\":200}},{{\"t\":\"‹ Home\",\"x\":28,\"y\":84,\"w\":160}}", esc(title)));
        for t in &self.texts {
            s.push_str(&format!(",{{\"t\":\"{}\",\"x\":{},\"y\":{},\"w\":{}}}", esc(&t.text), t.x, t.y, t.w));
        }
        s.push_str("],\"buttons\":{\"‹ Home\":[28,84,160,58]");
        for b in &self.buttons {
            s.push_str(&format!(",\"{}\":[{},{},{},{}]", esc(&b.label), b.rect.x0, b.rect.y0, b.rect.width(), b.rect.height()));
        }
        s.push_str("}}\n");
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
            let _ = f.write_all(s.as_bytes());
        }
    }
}

/// Declarative app runner.
pub struct App;

impl App {
    /// Run an app until exit (or until scripted `VIOLET_FAKE_EVENTS` finish in headless mode).
    pub fn run<S, F>(title: &str, state: S, view: F)
    where
        F: FnMut(&mut Ui, &mut S),
    {
        Self::run_with_tick(title, state, None, view);
    }

    /// Run an app with an optional periodic tick interval (in milliseconds).
    pub fn run_with_tick<S, F>(title: &str, mut state: S, tick_ms: Option<u64>, mut view: F)
    where
        F: FnMut(&mut Ui, &mut S),
    {
        if std::env::var("VIOLET_FAKE").as_deref() == Ok("1") {
            Self::run_fake(title, &mut state, &mut view);
            return;
        }
        let mut screen = Screen::open().expect("no screen");
        let events = device::events().expect("no events");
        let fonts = Fonts::load();
        let mut canvas = screen.canvas();

        let render = |c: &mut Canvas, s: &mut S, tap: Option<(i32, i32)>, v: &mut F| -> bool {
            c.fill(c.bounds(), colors::BACKGROUND);
            crate::header(c, &fonts, title);
            let mut ui = Ui::new(Some(c), Some(&fonts), tap, None);
            v(&mut ui, s);
            ui.mutated
        };

        render(&mut canvas, &mut state, None, &mut view);
        screen.show_all(&canvas);

        let timeout = tick_ms.map(Duration::from_millis).unwrap_or(Duration::from_secs(3600));
        loop {
            match events.recv_timeout(timeout) {
                Ok(e) if e.focus_gained() => {
                    render(&mut canvas, &mut state, None, &mut view);
                    screen.show_all(&canvas);
                }
                Ok(e) if e.kind == device::TOUCH_DOWN => {
                    if crate::HOME_BOX.contains(e.x, e.y) {
                        device::home();
                    } else if render(&mut canvas, &mut state, Some((e.x, e.y)), &mut view) {
                        // State mutated on tap: re-render cleanly with updated state.
                        render(&mut canvas, &mut state, None, &mut view);
                        screen.show_all(&canvas);
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) if tick_ms.is_some() => {
                    render(&mut canvas, &mut state, None, &mut view);
                    screen.show_all(&canvas);
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                _ => {}
            }
        }
    }

    fn run_fake<S, F>(title: &str, state: &mut S, view: &mut F)
    where
        F: FnMut(&mut Ui, &mut S),
    {
        let trace = std::env::var("VIOLET_FAKE_TRACE").ok();
        let mut step = |tap: Option<(i32, i32)>, label: Option<String>| {
            let mut ui = Ui::new(None, None, tap, label);
            view(&mut ui, state);
            if ui.mutated {
                let mut ui2 = Ui::new(None, None, None, None);
                view(&mut ui2, state);
                if let Some(ref p) = trace {
                    ui2.write_trace_frame(title, p);
                }
            } else if let Some(ref p) = trace {
                ui.write_trace_frame(title, p);
            }
        };
        // Initial / focus frame
        step(None, None);
        let spec = std::env::var("VIOLET_FAKE_EVENTS").unwrap_or_default();
        for tok in spec.split(';').filter(|s| !s.is_empty()) {
            if let Some(lbl) = tok.strip_prefix("tap:") {
                step(None, Some(lbl.to_string()));
            } else if let Some((xs, ys)) = tok.split_once(',') {
                if let (Ok(x), Ok(y)) = (xs.parse::<i32>(), ys.parse::<i32>()) {
                    step(Some((x, y)), None);
                }
            }
        }
    }
}
