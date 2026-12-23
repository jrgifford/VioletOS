//! Streamlined Faceplate Round 5 UI for VioletOS Missions:
//! - Clean single-feed home: compact Top 3 Leaderboard card with "See all" link at the top,
//!   followed by decluttered mission rows (title + one-line hook, no tab bar or badge clutter)
//! - Full Leaderboard pane (slide-in with left-edge swipe back + tap any builder for Profile)
//! - Clean Mission Detail screen (goal, criteria, hints, pinned orange Start Mission key)
//! - Step 2 "Add Instructions" Launch screen (native keyboard + optional notes + Send to Agent)
//! - Contributor Profile screen (5x5 dot-matrix avatar, stats, Passport stamps, recent shipped)
use crate::icons;
use crate::model::{self, Category, Contributor, Mission};
use std::collections::BTreeSet;
use std::time::{Duration, Instant};
use violet::{
    device::{TOUCH_DOWN, TOUCH_MOVE, TOUCH_UP},
    faceplate::{
        self as fp, interactions,
        parts::{self, Tone, FULL, H, W},
        spring::{self as springs, Glide, Tracker},
        tokens::{self, gesture, layout, size, space},
        Style, Typography,
    },
    keyboard::{self, Key, Keyboard},
    Canvas, Color, Fonts,
};

/// Which top-level view is currently interactive.
#[cfg(test)]
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ScreenKind {
    Feed,
    Board,
    Detail(u64),
    Launch(u64),
    Profile(String),
}

/// Shared application state drawn by `Face`.
#[derive(Clone, Debug, Default)]
pub struct AppState {
    pub missions: Vec<Mission>,
    pub started: BTreeSet<u64>,
    pub loading: bool,
    pub error: Option<String>,
    pub contributors: Vec<Contributor>,
    pub board_loading: bool,
    pub board_error: Option<String>,
    pub notice: Option<String>,
}

/// Side-effect requested by user interaction.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Action {
    Refresh,
    RefreshBoard,
    SendToAgent { number: u64, prompt: String },
}

// ---------------------------------------------------------------- layout constants

const TOP3_ROW_H: f32 = 52.0;
const SEE_ALL_W: f32 = 120.0;
const BOARD_ROW_H: f32 = 68.0;
const ROW_GAP: f32 = 6.0;
const SECTION_H: f32 = 24.0;
const MISSION_TITLE_LINES: usize = 2;
const LIST_FOOT: f32 = 28.0;
const DETAIL_DECK_H: f32 = size::CONTROL_LG;
const MAX_NOTES_BYTES: usize = 600;
const MAX_QUERY_BYTES: usize = 64;
const SPIN_TRACK: f32 = 0.2;
const SPIN_ARC: f32 = 0.25;

fn screen_profile() -> &'static tokens::Profile {
    &tokens::device::HANDSET
}

fn search_top(category: Option<Category>) -> f32 {
    parts::head_follows(category.is_some())
}

fn search_key_frame(category: Option<Category>) -> (f32, f32, f32) {
    let side = size::CONTROL_SM;
    let x = W - layout::MARGIN - side;
    let y = parts::title_top(category.is_some()) + (fp::t().readout_md.line - side) / 2.0;
    (x, y, side)
}

fn detail_deck_top() -> f32 {
    H - screen_profile().safe_bottom - DETAIL_DECK_H
}

fn detail_window() -> (f32, f32) {
    (parts::page_top(), detail_deck_top() - space::S8)
}

fn board_window() -> (f32, f32) {
    (parts::page_top(), H - screen_profile().safe_bottom - space::S8)
}

fn profile_window() -> (f32, f32) {
    (parts::page_top(), H - screen_profile().safe_bottom - space::S8)
}

#[derive(Clone, Copy, Debug)]
struct RectF {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl RectF {
    fn contains(self, px: f32, py: f32) -> bool {
        px >= self.x && px < self.x + self.w && py >= self.y && py < self.y + self.h
    }
}

// ---------------------------------------------------------------- text & formatting helpers

pub fn format_points(points: u32) -> String {
    format!("{} pt", model::format_points(points))
}

fn mission_hook(m: &Mission) -> &str {
    if !m.summary.trim().is_empty() {
        m.summary.trim()
    } else if !m.goal.trim().is_empty() {
        m.goal.trim().lines().next().unwrap_or("").trim()
    } else {
        "Open mission on VioletOS"
    }
}

fn mission_goal_text(m: &Mission) -> &str {
    if !m.goal.trim().is_empty() {
        m.goal.trim()
    } else {
        mission_hook(m)
    }
}

fn mission_matches(m: &Mission, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    let clean = needle.trim_start_matches('#');
    if !clean.is_empty() && m.number.to_string().contains(clean) {
        return true;
    }
    m.title.to_ascii_lowercase().contains(needle)
        || m.summary.to_ascii_lowercase().contains(needle)
        || m.goal.to_ascii_lowercase().contains(needle)
        || m.category.label().to_ascii_lowercase().contains(needle)
        || m.tier.label().to_ascii_lowercase().contains(needle)
}

/// Wrap text cleanly within `max_w`, breaking overly long tokens (e.g. file paths or URLs)
/// at `/`, `-`, `_`, or character boundaries so nothing ever clips horizontally.
pub fn wrap_safe(f: &Typography, style: Style, text: &str, max_w: f32) -> Vec<String> {
    let mut out = Vec::new();
    let max_w = max_w.max(24.0);
    for paragraph in text.split('\n') {
        let trimmed = paragraph.trim();
        if trimmed.is_empty() {
            if !out.is_empty() {
                out.push(String::new());
            }
            continue;
        }
        let mut line = String::new();
        for word in trimmed.split_whitespace() {
            let trial = if line.is_empty() {
                word.to_string()
            } else {
                format!("{line} {word}")
            };
            if f.width(style, &trial) <= max_w {
                line = trial;
                continue;
            }
            if !line.is_empty() {
                out.push(std::mem::take(&mut line));
            }
            if f.width(style, word) <= max_w {
                line = word.to_string();
            } else {
                let mut rest = word;
                while !rest.is_empty() && f.width(style, rest) > max_w {
                    let sep = rest
                        .char_indices()
                        .filter(|&(_, c)| matches!(c, '/' | '-' | '_' | '.'))
                        .map(|(i, c)| i + c.len_utf8())
                        .filter(|&end| end < rest.len() && f.width(style, &rest[..end]) <= max_w)
                        .last();
                    let split_at = sep.unwrap_or_else(|| {
                        let mut end = 0;
                        for (i, c) in rest.char_indices() {
                            let next = i + c.len_utf8();
                            if f.width(style, &rest[..next]) > max_w {
                                break;
                            }
                            end = next;
                        }
                        if end == 0 {
                            rest.chars().next().map_or(0, char::len_utf8)
                        } else {
                            end
                        }
                    });
                    if split_at == 0 || split_at >= rest.len() {
                        break;
                    }
                    out.push(rest[..split_at].to_string());
                    rest = &rest[split_at..];
                }
                line = rest.to_string();
            }
        }
        if !line.is_empty() {
            out.push(line);
        }
    }
    if out.is_empty() {
        out.push(String::new());
    }
    out
}

/// Wrap text into at most `max_lines` lines, ellipsizing the last line if truncated.
fn wrap_clamped(f: &Typography, style: Style, text: &str, max_w: f32, max_lines: usize) -> Vec<String> {
    let mut lines = wrap_safe(f, style, text, max_w);
    lines.retain(|l| !l.is_empty());
    if lines.is_empty() {
        return vec![String::new()];
    }
    if lines.len() > max_lines {
        let mut tail = lines[max_lines - 1].clone();
        tail.push('…');
        lines.truncate(max_lines);
        lines[max_lines - 1] = f.fit(style, &tail, max_w);
    }
    lines
}

/// Faceplate ring spinner (matching `store/src/main.rs`).
fn draw_spinner(cv: &mut Canvas, cx: f32, cy: f32, side: f32, turn: f32, ink: Color, under: Color) {
    let (r, w) = (side * 9.0 / 24.0 * fp::SCALE, size::STROKE_MARK * fp::SCALE);
    let (cx, cy) = (cx * fp::SCALE, cy * fp::SCALE);
    cv.ring(cx, cy, r, w, violet::mix(under, ink, SPIN_TRACK));
    let steps = 12;
    let point = |i: usize| {
        let a = (turn + SPIN_ARC * i as f32 / steps as f32) * std::f32::consts::TAU;
        (cx + r * a.cos(), cy + r * a.sin())
    };
    for i in 0..steps {
        let (a, b) = (point(i), point(i + 1));
        cv.line(a.0, a.1, b.0, b.1, w, ink);
    }
}

/// Vertical hairline divider used in the 3-column metadata strips.
fn v_hairline(cv: &mut Canvas, x: f32, y: f32, h: f32, tone: Color) {
    let alpha = ((tone >> 24) & 0xff) as f32 / 255.0;
    cv.round_rect_alpha(fp::bounds(x, y, size::STROKE_HAIR, h), 0.0, tone, alpha);
}

/// Draw a Faceplate pill badge with optional leading status dot.
#[allow(clippy::too_many_arguments)]
fn draw_pill(
    cv: &mut Canvas,
    f: &Typography,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    fill: Color,
    dot: Option<Color>,
    text: &str,
    style: Style,
    ink: Color,
) {
    cv.round_rect(fp::bounds(x, y, w, h), (h / 2.0) * fp::SCALE, fill);
    let text_y = y + (h - style.line) / 2.0;
    if let Some(dot_color) = dot {
        let r = 2.5;
        let tw = f.width(style, text);
        let total = 2.0 * r + 5.0 + tw;
        let start = x + (w - total) / 2.0;
        cv.circle(
            (start + r) * fp::SCALE,
            (y + h / 2.0) * fp::SCALE,
            r * fp::SCALE,
            dot_color,
        );
        f.label(cv, style, text, start + 2.0 * r + 5.0, text_y, ink);
    } else {
        f.label_mid(cv, style, text, x, x + w, text_y, ink);
    }
}

// ---------------------------------------------------------------- feed layout engine (O(1) indexed)

enum FeedBlock {
    BoardHeader { see_all: RectF },
    TopBoardCard { count: usize, rect: RectF },
    Section { title: String, category: Option<Category>, see_all: Option<RectF>, y: f32 },
    MissionRow { index: usize, number: u64, rect: RectF },
    LoadingCard { title: String, subtitle: String, rect: RectF },
    OfflineCard { title: String, message: String, card: RectF, retry: RectF },
    EmptyCard { title: String, subtitle: String, rect: RectF },
    FootNote { text: String, y: f32 },
}

struct FeedLayout {
    blocks: Vec<FeedBlock>,
    total_h: f32,
}

fn draw_github_avatar(cv: &mut Canvas, handle: &str, x: f32, y: f32, side: f32) -> bool {
    const SIDE: usize = 60;
    let avatar: &[u8; SIDE * SIDE * 4] = match handle.to_ascii_lowercase().as_str() {
        "nskpaun" => include_bytes!("../assets/nskpaun.rgba"),
        "wonderdawg" => include_bytes!("../assets/wonderdawg.rgba"),
        "leanderlorenzo" => include_bytes!("../assets/leanderlorenzo.rgba"),
        _ => return false,
    };
    let tile = fp::bounds(x, y, side, side);
    for py in 0..tile.height() {
        let row = py as usize * SIDE / tile.height() as usize;
        for px in 0..tile.width() {
            let col = px as usize * SIDE / tile.width() as usize;
            let offset = (row * SIDE + col) * 4;
            let [r, g, b, alpha] = [avatar[offset], avatar[offset + 1], avatar[offset + 2], avatar[offset + 3]];
            let rgb = 0xff00_0000 | (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b);
            cv.blend8(tile.x0 + px, tile.y0 + py, rgb, alpha);
        }
    }
    true
}

fn mission_row_text_width(started: bool) -> f32 {
    let right_reserve = if started { 14.0 + 18.0 } else { 14.0 + 8.0 };
    (FULL - 2.0 * space::S12 - right_reserve).max(80.0)
}

fn mission_topic(m: &Mission) -> &str {
    match m.number {
        178 | 179 => "Utilities",
        180 => "Battery",
        181 => "Keyboard",
        182 => "File Access",
        183 => "App Permissions",
        188..=192 => "Creative",
        193..=195 => "Audio",
        196 | 197 => "Outdoors",
        198..=202 => "Interface",
        203 => "Diagnostics",
        204 | 205 => "Input Safety",
        206 | 207 => "Privacy",
        _ => m.category.label(),
    }
}

fn mission_row_height() -> f32 {
    let t = fp::t();
    space::S12 + MISSION_TITLE_LINES as f32 * t.heading.line + space::S4
        + t.caption.line + space::S4 + space::S12 - 5.0 / fp::SCALE
}

fn build_feed_layout(query: &str, category: Option<Category>, state: &AppState) -> FeedLayout {
    let row_height = mission_row_height();
    let mut blocks = Vec::new();
    let x = layout::MARGIN;
    let mut y = 0.0f32;
    let needle = query.trim().to_ascii_lowercase();
    let searching = !needle.is_empty();

    // Compact Top 3 Leaderboard at the top of the home feed (hidden while searching)
    if !searching && category.is_none() && !state.contributors.is_empty() {
        let see_all = RectF {
            x: x + FULL - SEE_ALL_W,
            y,
            w: SEE_ALL_W,
            h: SECTION_H + space::S12,
        };
        blocks.push(FeedBlock::BoardHeader { see_all });
        y += see_all.h;

        let count = state.contributors.len().min(3);
        let card_h = count as f32 * TOP3_ROW_H;
        blocks.push(FeedBlock::TopBoardCard {
            count,
            rect: RectF { x, y, w: FULL, h: card_h },
        });
        y += card_h + layout::STACK_MD;
    }

    // Missions: Loading / Offline / Empty
    if state.missions.is_empty() {
        if state.loading {
            blocks.push(FeedBlock::LoadingCard {
                title: "Loading missions…".into(),
                subtitle: "Connecting to GitHub".into(),
                rect: RectF { x, y: y + 8.0, w: FULL, h: 180.0 },
            });
            y += 196.0;
        } else if let Some(err) = &state.error {
            let card = RectF { x, y: y + 8.0, w: FULL, h: 244.0 };
            let retry = RectF {
                x: x + layout::PAD_LG,
                y: card.y + card.h - layout::PAD_LG - 48.0,
                w: FULL - 2.0 * layout::PAD_LG,
                h: 48.0,
            };
            blocks.push(FeedBlock::OfflineCard {
                title: "Offline".into(),
                message: err.clone(),
                card,
                retry,
            });
            y = card.y + card.h + 16.0;
        } else {
            blocks.push(FeedBlock::EmptyCard {
                title: "No missions yet".into(),
                subtitle: "Check back soon for new VioletOS quests.".into(),
                rect: RectF { x, y: y + 8.0, w: FULL, h: 172.0 },
            });
            y += 188.0;
        }
        return FeedLayout { blocks, total_h: y + LIST_FOOT };
    }

    // Search results across all open missions
    if searching || category.is_some() {
        let matched: Vec<usize> = state
            .missions
            .iter()
            .enumerate()
            .filter(|(_, m)| category.is_none_or(|cat| !m.closed && m.category == cat) && mission_matches(m, &needle))
            .map(|(i, _)| i)
            .collect();

        if matched.is_empty() {
            blocks.push(FeedBlock::EmptyCard {
                title: "No matches".into(),
                subtitle: "Try another keyword or category.".into(),
                rect: RectF { x, y: y + 8.0, w: FULL, h: 172.0 },
            });
            return FeedLayout { blocks, total_h: y + 188.0 + LIST_FOOT };
        }

        blocks.push(FeedBlock::Section {
            title: if searching { format!("RESULTS · {}", matched.len()) } else { format!("{} MISSIONS", matched.len()) },
            category: None,
            see_all: None,
            y,
        });
        y += SECTION_H;
        for idx in matched {
            let m = &state.missions[idx];
            blocks.push(FeedBlock::MissionRow {
                index: idx,
                number: m.number,
                rect: RectF { x, y, w: FULL, h: row_height },
            });
            y += row_height + ROW_GAP;
        }
        return FeedLayout { blocks, total_h: y + LIST_FOOT };
    }

    // Clean grouped open missions (Apps, OS, Security) — zero featured banner or badge clutter
    let mut any_open = false;
    for cat in [Category::App, Category::Os, Category::Security] {
        let items: Vec<usize> = state
            .missions
            .iter()
            .enumerate()
            .filter(|(_, m)| !m.closed && m.category == cat)
            .map(|(i, _)| i)
            .collect();
        if items.is_empty() {
            continue;
        }
        any_open = true;
        blocks.push(FeedBlock::Section {
            title: cat.label().to_uppercase(),
            category: Some(cat),
            see_all: (items.len() > 2).then_some(RectF {
                x: x + FULL - SEE_ALL_W, y, w: SEE_ALL_W, h: SECTION_H,
            }),
            y,
        });
        y += SECTION_H;
        for idx in items.into_iter().take(2) {
            let m = &state.missions[idx];
            blocks.push(FeedBlock::MissionRow {
                index: idx,
                number: m.number,
                rect: RectF { x, y, w: FULL, h: row_height },
            });
            y += row_height + ROW_GAP;
        }
        y += space::S12;
    }

    if !any_open {
        blocks.push(FeedBlock::EmptyCard {
            title: "All missions completed".into(),
            subtitle: "New missions appear here automatically from GitHub.".into(),
            rect: RectF { x, y: y + 8.0, w: FULL, h: 172.0 },
        });
        y += 188.0;
    }

    if state.error.is_some() {
        y += 6.0;
        blocks.push(FeedBlock::FootNote {
            text: "Offline · showing cached missions".into(),
            y,
        });
        y += 20.0;
    }

    FeedLayout {
        blocks,
        total_h: y + LIST_FOOT,
    }
}

enum BoardBlock {
    Row { index: usize, handle: String, rect: RectF },
    YouSlot { rect: RectF },
    LoadingCard { title: String, subtitle: String, rect: RectF },
    OfflineCard { title: String, message: String, card: RectF, retry: RectF },
    EmptyCard { title: String, subtitle: String, rect: RectF },
    FootNote { text: String, y: f32 },
}

struct BoardLayout {
    blocks: Vec<BoardBlock>,
    total_h: f32,
}

fn build_board_layout(state: &AppState) -> BoardLayout {
    let mut blocks = Vec::new();
    let x = layout::MARGIN;
    let mut y = 0.0f32;

    if state.contributors.is_empty() {
        if state.board_loading {
            blocks.push(BoardBlock::LoadingCard {
                title: "Loading leaderboard…".into(),
                subtitle: "Fetching GitHub contributors".into(),
                rect: RectF { x, y: y + 12.0, w: FULL, h: 180.0 },
            });
            y += 200.0;
        } else if let Some(err) = &state.board_error {
            let card = RectF { x, y: y + 12.0, w: FULL, h: 244.0 };
            let retry = RectF {
                x: x + layout::PAD_LG,
                y: card.y + card.h - layout::PAD_LG - 48.0,
                w: FULL - 2.0 * layout::PAD_LG,
                h: 48.0,
            };
            blocks.push(BoardBlock::OfflineCard {
                title: "Offline".into(),
                message: err.clone(),
                card,
                retry,
            });
            y = card.y + card.h + 16.0;
        } else {
            blocks.push(BoardBlock::EmptyCard {
                title: "No contributors yet".into(),
                subtitle: "Ship a mission PR on GitHub to claim #1.".into(),
                rect: RectF { x, y: y + 12.0, w: FULL, h: 172.0 },
            });
            y += 192.0;
        }
        return BoardLayout { blocks, total_h: y + LIST_FOOT };
    }

    for (idx, c) in state.contributors.iter().enumerate() {
        blocks.push(BoardBlock::Row {
            index: idx,
            handle: c.handle.clone(),
            rect: RectF { x, y, w: FULL, h: BOARD_ROW_H },
        });
        y += BOARD_ROW_H + ROW_GAP;
    }

    y += 6.0;
    blocks.push(BoardBlock::YouSlot {
        rect: RectF { x, y, w: FULL, h: 72.0 },
    });
    y += 72.0;

    if state.board_error.is_some() {
        y += 10.0;
        blocks.push(BoardBlock::FootNote {
            text: "Offline · showing cached leaderboard".into(),
            y,
        });
        y += 20.0;
    }

    BoardLayout { blocks, total_h: y + LIST_FOOT }
}

// ---------------------------------------------------------------- sliding panes

struct BoardPane {
    at: Glide,
    leaving: bool,
    scroll: f32,
    scroller: fp::scroll::Scroller,
    content_h: f32,
}

impl BoardPane {
    fn open(from: f32) -> Self {
        let mut at = Glide::at(from);
        if from > 0.0 {
            at.to(0.0, true, 0.0, Instant::now());
        }
        Self {
            at,
            leaving: false,
            scroll: 0.0,
            scroller: fp::scroll::Scroller::new(1.0, 0.0),
            content_h: 0.0,
        }
    }

    fn send(&mut self, to: f32, velocity: f32) {
        self.at.to(to, to <= 0.0, velocity, Instant::now());
    }
}

struct DetailPane {
    number: u64,
    at: Glide,
    leaving: bool,
    scroll: f32,
    scroller: fp::scroll::Scroller,
    content_h: f32,
}

impl DetailPane {
    fn open(number: u64, from: f32) -> Self {
        let mut at = Glide::at(from);
        if from > 0.0 {
            at.to(0.0, true, 0.0, Instant::now());
        }
        Self {
            number,
            at,
            leaving: false,
            scroll: 0.0,
            scroller: fp::scroll::Scroller::new(1.0, 0.0),
            content_h: 0.0,
        }
    }

    fn send(&mut self, to: f32, velocity: f32) {
        self.at.to(to, to <= 0.0, velocity, Instant::now());
    }
}

struct LaunchPane {
    number: u64,
    at: Glide,
    leaving: bool,
    notes: String,
    typing: bool,
}

impl LaunchPane {
    fn open(number: u64, from: f32, notes: String, typing: bool) -> Self {
        let mut at = Glide::at(from);
        if from > 0.0 {
            at.to(0.0, true, 0.0, Instant::now());
        }
        Self {
            number,
            at,
            leaving: false,
            notes,
            typing,
        }
    }

    fn send(&mut self, to: f32, velocity: f32) {
        self.at.to(to, to <= 0.0, velocity, Instant::now());
    }
}

struct ProfilePane {
    handle: String,
    at: Glide,
    leaving: bool,
    scroll: f32,
    scroller: fp::scroll::Scroller,
    content_h: f32,
}

impl ProfilePane {
    fn open(handle: String, from: f32) -> Self {
        let mut at = Glide::at(from);
        if from > 0.0 {
            at.to(0.0, true, 0.0, Instant::now());
        }
        Self {
            handle,
            at,
            leaving: false,
            scroll: 0.0,
            scroller: fp::scroll::Scroller::new(1.0, 0.0),
            content_h: 0.0,
        }
    }

    fn send(&mut self, to: f32, velocity: f32) {
        self.at.to(to, to <= 0.0, velocity, Instant::now());
    }
}

// ---------------------------------------------------------------- touch targets

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
enum Target {
    Nothing,
    SearchToggle,
    SearchField,
    SearchClear,
    SeeAllBoard,
    SeeAllCategory(Category),
    CategoryBack,
    List,
    MissionRow(u64),
    BoardRow(String),
    YouSlot,
    Retry,
    BoardBack,
    BoardGrip,
    BoardBody,
    BoardRetry,
    DetailBack,
    DetailStart,
    DetailGrip,
    DetailBody,
    LaunchBack,
    LaunchCard,
    LaunchField,
    LaunchClear,
    LaunchSend,
    LaunchGrip,
    ProfileBack,
    ProfileGrip,
    ProfileBody,
}

fn target_feel(t: &Target) -> Option<&'static str> {
    match t {
        Target::SearchToggle
        | Target::SearchClear
        | Target::SeeAllBoard
        | Target::SeeAllCategory(_)
        | Target::CategoryBack
        | Target::Retry
        | Target::BoardRetry
        | Target::BoardBack
        | Target::DetailBack
        | Target::DetailStart
        | Target::LaunchBack
        | Target::LaunchClear
        | Target::LaunchSend
        | Target::ProfileBack => Some("press"),
        _ => None,
    }
}

struct Down {
    target: Target,
    x: f32,
    y: f32,
    pane_from: f32,
    dragged: bool,
    ox: f32,
    trail: Tracker,
}

// ---------------------------------------------------------------- Faceplate UI controller

pub struct Face {
    category: Option<Category>,
    overview_scroll: f32,
    search_open: bool,
    search_typing: bool,
    query: String,
    scroll: f32,
    scroller: fp::scroll::Scroller,
    feed_content_h: f32,
    board: Option<BoardPane>,
    detail: Option<DetailPane>,
    launch: Option<LaunchPane>,
    profile: Option<ProfilePane>,
    keyboard: Keyboard,
    kb_on: bool,
    on_keys: bool,
    down: Option<Down>,
    pressed: Option<Target>,
    presses: parts::Presses,
    spin_epoch: Instant,
    shot_board: Option<Canvas>,
    shot_detail: Option<Canvas>,
    shot_launch: Option<Canvas>,
    shot_profile: Option<Canvas>,
}

impl Default for Face {
    fn default() -> Self {
        Self::new()
    }
}

impl Face {
    pub fn new() -> Self {
        Self {
            category: None,
            overview_scroll: 0.0,
            search_open: false,
            search_typing: false,
            query: String::new(),
            scroll: 0.0,
            scroller: fp::scroll::Scroller::new(1.0, 0.0),
            feed_content_h: 0.0,
            board: None,
            detail: None,
            launch: None,
            profile: None,
            keyboard: Keyboard::with_action("done"),
            kb_on: false,
            on_keys: false,
            down: None,
            pressed: None,
            presses: parts::Presses::default(),
            spin_epoch: Instant::now(),
            shot_board: None,
            shot_detail: None,
            shot_launch: None,
            shot_profile: None,
        }
    }

    #[cfg(test)]
    pub fn query(&self) -> &str {
        &self.query
    }

    #[cfg(test)]
    pub fn search_open(&self) -> bool {
        self.search_open
    }

    #[cfg(test)]
    pub fn screen(&self) -> ScreenKind {
        if let Some(l) = self.launch.as_ref().filter(|p| !p.leaving) {
            return ScreenKind::Launch(l.number);
        }
        if let Some(p) = self.profile.as_ref().filter(|p| !p.leaving) {
            return ScreenKind::Profile(p.handle.clone());
        }
        if let Some(d) = self.detail.as_ref().filter(|p| !p.leaving) {
            return ScreenKind::Detail(d.number);
        }
        if self.board.as_ref().is_some_and(|p| !p.leaving) {
            return ScreenKind::Board;
        }
        ScreenKind::Feed
    }

    #[cfg(test)]
    pub fn notes(&self) -> &str {
        self.launch.as_ref().map_or("", |l| l.notes.as_str())
    }

    /// True whenever the native Faceplate keyboard should be visible (either Launch notes or Feed search).
    pub fn typing(&self) -> bool {
        if let Some(l) = self.launch.as_ref().filter(|p| !p.leaving) {
            return l.typing;
        }
        if self.detail.as_ref().is_some_and(|p| !p.leaving)
            || self.profile.as_ref().is_some_and(|p| !p.leaving)
            || self.board.as_ref().is_some_and(|p| !p.leaving)
        {
            return false;
        }
        self.search_open && self.search_typing
    }

    /// Open Full Leaderboard pane immediately at rest (ideal for host scenes and tests).
    #[cfg(any(test, target_os = "macos"))]
    pub fn open_board_immediate(&mut self) {
        self.search_typing = false;
        self.detail = None;
        self.launch = None;
        self.profile = None;
        self.board = Some(BoardPane::open(0.0));
    }

    /// Open Search immediately with an optional query (ideal for host scenes and tests).
    #[cfg(any(test, target_os = "macos"))]
    pub fn open_search_immediate(&mut self, query: &str, keyboard_up: bool) {
        self.board = None;
        self.detail = None;
        self.launch = None;
        self.profile = None;
        self.search_open = true;
        self.search_typing = keyboard_up;
        self.query = query.into();
        self.scroll = 0.0;
        if keyboard_up {
            self.keyboard.stand();
            self.kb_on = true;
        } else {
            self.keyboard.hide();
            self.kb_on = false;
        }
    }

    /// Open Mission Detail immediately at rest (ideal for host scenes and tests).
    #[cfg(any(test, target_os = "macos"))]
    pub fn open_detail_immediate(&mut self, number: u64) {
        self.launch = None;
        self.profile = None;
        self.board = None;
        self.search_typing = false;
        self.detail = Some(DetailPane::open(number, 0.0));
    }

    /// Open Step 2 Launch screen immediately at rest with optional notes & keyboard state.
    #[cfg(any(test, target_os = "macos"))]
    pub fn open_launch_immediate(&mut self, number: u64, notes: &str, keyboard_up: bool) {
        self.profile = None;
        self.board = None;
        self.search_typing = false;
        self.detail = Some(DetailPane::open(number, 0.0));
        self.launch = Some(LaunchPane::open(number, 0.0, notes.into(), keyboard_up));
        if keyboard_up {
            self.keyboard.stand();
            self.kb_on = true;
        } else {
            self.keyboard.hide();
            self.kb_on = false;
        }
    }

    /// Open Contributor Profile immediately at rest (ideal for host scenes and tests).
    #[cfg(any(test, target_os = "macos"))]
    pub fn open_profile_immediate(&mut self, handle: &str) {
        self.search_typing = false;
        self.detail = None;
        self.launch = None;
        self.profile = Some(ProfilePane::open(handle.into(), 0.0));
    }

    pub fn leave(&mut self) {
        self.down = None;
        self.pressed = None;
        self.presses.clear();
        self.on_keys = false;
        self.keyboard.cancel_emoji_touch();
    }

    fn spin_turn(&self) -> f32 {
        (self.spin_epoch.elapsed().as_secs_f32() / 0.85).fract()
    }

    fn travel(&self, key: &Target) -> f32 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        key.hash(&mut h);
        self.presses.travel(h.finish(), self.pressed.as_ref() == Some(key))
    }

    fn kb_up(&self) -> f32 {
        if self.typing() || self.keyboard.moving() {
            self.keyboard.up()
        } else {
            0.0
        }
    }

    fn list_window(&self) -> (f32, f32) {
        let top = if self.search_open {
            search_top(self.category) + size::CONTROL_MD + space::S12
        } else {
            parts::head_follows(self.category.is_some())
        };
        let up = if self.search_open && (self.search_typing || self.keyboard.moving()) {
            self.keyboard.up()
        } else {
            0.0
        };
        let foot = if up > 0.0 {
            H - keyboard::HEIGHT * up - space::S8
        } else {
            H - screen_profile().safe_bottom - space::S8
        };
        (top, foot)
    }

    /// Pinned orange "Send to Agent" key frame on the Launch screen: rides smoothly on top
    /// of the native keyboard (matching `store/src/main.rs` `add_key`).
    fn launch_send_frame(&self) -> (f32, f32) {
        let up = self.kb_up();
        let h = keyboard::key_height(DETAIL_DECK_H, up);
        let y = H - keyboard::HEIGHT * up - keyboard::foot(up) - h;
        (y, h)
    }

    /// Multi-line instructions text field frame on the Launch screen.
    fn launch_field_rect(&self) -> RectF {
        let (send_y, _) = self.launch_send_frame();
        let top = 192.0;
        let h = (send_y - space::S12 - top).clamp(124.0, 260.0);
        RectF {
            x: layout::MARGIN,
            y: top,
            w: FULL,
            h,
        }
    }

    fn launch_clear_rect(&self) -> RectF {
        let field = self.launch_field_rect();
        let side = 28.0;
        RectF {
            x: field.x + field.w - space::S8 - side,
            y: field.y + space::S8,
            w: side,
            h: side,
        }
    }

    fn feed_most_scroll(&self) -> f32 {
        let (top, foot) = self.list_window();
        (self.feed_content_h - (foot - top)).max(0.0)
    }

    fn detail_most_scroll(&self) -> f32 {
        let (top, foot) = detail_window();
        self.detail
            .as_ref()
            .map_or(0.0, |d| (d.content_h + layout::STACK_LG - (foot - top)).max(0.0))
    }

    fn board_most_scroll(&self) -> f32 {
        let (top, foot) = board_window();
        self.board
            .as_ref()
            .map_or(0.0, |b| (b.content_h + layout::STACK_LG - (foot - top)).max(0.0))
    }

    fn profile_most_scroll(&self) -> f32 {
        let (top, foot) = profile_window();
        self.profile
            .as_ref()
            .map_or(0.0, |p| (p.content_h + layout::STACK_LG - (foot - top)).max(0.0))
    }

    // ---------------------------------------------------------------- hit-testing

    fn hit(&self, x: f32, y: f32, state: &AppState) -> Target {
        if let Some(launch) = self.launch.as_ref().filter(|p| !p.leaving) {
            if parts::back_hit(x, y) {
                return Target::LaunchBack;
            }
            let (send_y, send_h) = self.launch_send_frame();
            if y >= send_y && y < send_y + send_h && x >= layout::MARGIN && x < layout::MARGIN + FULL {
                return Target::LaunchSend;
            }
            let field = self.launch_field_rect();
            if !launch.notes.is_empty() {
                let clr = self.launch_clear_rect();
                if x >= clr.x - 8.0 && x < field.x + field.w && y >= field.y && y < clr.y + clr.h + 8.0 {
                    return Target::LaunchClear;
                }
            }
            if field.contains(x, y) {
                return Target::LaunchField;
            }
            if x < fp::back::edge() {
                return Target::LaunchGrip;
            }
            return Target::LaunchCard;
        }

        if self.profile.as_ref().is_some_and(|p| !p.leaving) {
            if parts::back_hit(x, y) {
                return Target::ProfileBack;
            }
            if x < fp::back::edge() {
                return Target::ProfileGrip;
            }
            return Target::ProfileBody;
        }

        if let Some(detail) = self.detail.as_ref().filter(|p| !p.leaving) {
            if parts::back_hit(x, y) {
                return Target::DetailBack;
            }
            let can_start = state.missions.iter().any(|m| m.number == detail.number && !m.url.is_empty());
            let deck = detail_deck_top();
            if can_start && y >= deck && y < deck + DETAIL_DECK_H && x >= layout::MARGIN && x < layout::MARGIN + FULL {
                return Target::DetailStart;
            }
            if x < fp::back::edge() {
                return Target::DetailGrip;
            }
            return Target::DetailBody;
        }

        if let Some(board) = self.board.as_ref().filter(|p| !p.leaving) {
            if parts::back_hit(x, y) {
                return Target::BoardBack;
            }
            if x < fp::back::edge() {
                return Target::BoardGrip;
            }
            let (top, foot) = board_window();
            if y >= top && y < foot && x >= layout::MARGIN && x < layout::MARGIN + FULL {
                let local_y = y - top + fp::snap(board.scroll);
                let layout = build_board_layout(state);
                for block in layout.blocks {
                    match block {
                        BoardBlock::Row { handle, rect, .. } if rect.contains(x, local_y) => {
                            return Target::BoardRow(handle);
                        }
                        BoardBlock::YouSlot { rect } if rect.contains(x, local_y) => {
                            return Target::YouSlot;
                        }
                        BoardBlock::OfflineCard { retry, .. } if retry.contains(x, local_y) => {
                            return Target::BoardRetry;
                        }
                        _ => {}
                    }
                }
            }
            return Target::BoardBody;
        }

        if self.category.is_some() && parts::back_hit(x, y) {
            return Target::CategoryBack;
        }

        // Top bar right: single quiet Search toggle
        let (sx, sy, ss) = search_key_frame(self.category);
        if x >= sx - 8.0 && x <= sx + ss + 8.0 && y >= sy - 8.0 && y <= sy + ss + 8.0 {
            return Target::SearchToggle;
        }

        // Search field when open
        if self.search_open {
            let sy_field = search_top(self.category);
            if y >= sy_field && y < sy_field + size::CONTROL_MD && x >= layout::MARGIN && x < layout::MARGIN + FULL {
                if !self.query.is_empty() && parts::search_clear_hit(x, layout::MARGIN, FULL) {
                    return Target::SearchClear;
                }
                return Target::SearchField;
            }
        }

        // Scrollable list area
        let (top, foot) = self.list_window();
        if y < top || y >= foot || x < layout::MARGIN || x >= layout::MARGIN + FULL {
            return Target::Nothing;
        }
        let local_y = y - top + fp::snap(self.scroll);
        let layout = build_feed_layout(&self.query, self.category, state);
        for block in layout.blocks {
            match block {
                FeedBlock::BoardHeader { see_all } if see_all.contains(x, local_y) => {
                    return Target::SeeAllBoard;
                }
                FeedBlock::Section { category: Some(cat), see_all: Some(link), .. } if link.contains(x, local_y) => {
                    return Target::SeeAllCategory(cat);
                }
                FeedBlock::TopBoardCard { count, rect } if rect.contains(x, local_y) => {
                    let row_idx = ((local_y - rect.y) / TOP3_ROW_H).floor() as usize;
                    if row_idx < count {
                        if let Some(c) = state.contributors.get(row_idx) {
                            return Target::BoardRow(c.handle.clone());
                        }
                    }
                }
                FeedBlock::MissionRow { number, rect, .. } if rect.contains(x, local_y) => {
                    return Target::MissionRow(number);
                }
                FeedBlock::OfflineCard { retry, .. } if retry.contains(x, local_y) => {
                    return Target::Retry;
                }
                _ => {}
            }
        }
        Target::List
    }

    // ---------------------------------------------------------------- input & gestures

    pub fn input(&mut self, key: Key) -> bool {
        if self.keyboard.emoji_search_input(key) { return true; }
        if let Some(launch) = self.launch.as_mut().filter(|p| !p.leaving) {
            if matches!(key, Key::Go) {
                launch.typing = false;
                return true;
            }
            return self.keyboard.press(key, &mut launch.notes, MAX_NOTES_BYTES);
        }
        if self.search_open && self.search_typing {
            if matches!(key, Key::Go) {
                self.search_typing = false;
                return true;
            }
            let changed = self.keyboard.press(key, &mut self.query, MAX_QUERY_BYTES);
            if changed {
                self.scroll = 0.0;
                self.scroller = fp::scroll::Scroller::new(1.0, 0.0);
            }
            return changed;
        }
        false
    }

    pub fn tick(&mut self) -> bool {
        if !self.typing() {
            return false;
        }
        let (keys, redraw) = self.keyboard.tick();
        let mut typed = false;
        for key in keys {
            typed |= self.input(key);
        }
        typed || redraw
    }

    pub fn wait(&self) -> Option<Duration> {
        if !self.typing() {
            return None;
        }
        let now = Instant::now();
        self.keyboard.next_tick().map(|at| at.saturating_duration_since(now))
    }

    fn tap(&mut self, target: Target, state: &AppState) -> Option<Action> {
        match target {
            Target::SearchToggle => {
                if self.search_open {
                    self.search_open = false;
                    self.search_typing = false;
                    self.query.clear();
                    self.scroll = 0.0;
                } else {
                    self.search_open = true;
                    self.search_typing = true;
                    self.scroll = 0.0;
                }
                None
            }
            Target::SearchField => {
                self.search_typing = true;
                None
            }
            Target::SearchClear => {
                self.query.clear();
                self.scroll = 0.0;
                None
            }
            Target::Retry => Some(Action::Refresh),
            Target::BoardRetry => Some(Action::RefreshBoard),
            Target::SeeAllBoard => {
                self.search_typing = false;
                fp::feel::haptic("tick");
                self.board = Some(BoardPane::open(W));
                if state.contributors.is_empty() && !state.board_loading {
                    return Some(Action::RefreshBoard);
                }
                None
            }
            Target::SeeAllCategory(category) => {
                self.overview_scroll = self.scroll;
                self.category = Some(category);
                self.search_open = false;
                self.search_typing = false;
                self.query.clear();
                self.scroll = 0.0;
                self.scroller = fp::scroll::Scroller::new(1.0, 0.0);
                None
            }
            Target::CategoryBack => {
                self.category = None;
                self.search_open = false;
                self.search_typing = false;
                self.query.clear();
                self.scroll = self.overview_scroll;
                self.scroller = fp::scroll::Scroller::new(1.0, 0.0);
                None
            }
            Target::BoardBack => {
                if let Some(b) = self.board.as_mut() {
                    b.leaving = true;
                    b.send(W, 0.0);
                }
                None
            }
            Target::List => {
                self.search_typing = false;
                None
            }
            Target::MissionRow(number) => {
                self.search_typing = false;
                fp::feel::haptic("tick");
                self.detail = Some(DetailPane::open(number, W));
                None
            }
            Target::BoardRow(handle) => {
                self.search_typing = false;
                fp::feel::haptic("tick");
                self.profile = Some(ProfilePane::open(handle, W));
                None
            }
            Target::YouSlot => {
                self.search_typing = false;
                fp::feel::haptic("tick");
                if let Some(b) = self.board.as_mut() {
                    b.leaving = true;
                    b.send(W, 0.0);
                }
                None
            }
            Target::DetailBack => {
                if let Some(d) = self.detail.as_mut() {
                    d.leaving = true;
                    d.send(W, 0.0);
                }
                None
            }
            Target::DetailStart => {
                if let Some(number) = self.detail.as_ref().map(|d| d.number) {
                    self.launch = Some(LaunchPane::open(number, W, String::new(), true));
                }
                None
            }
            Target::LaunchBack => {
                if let Some(l) = self.launch.as_mut() {
                    l.typing = false;
                    l.leaving = true;
                    l.send(W, 0.0);
                }
                None
            }
            Target::LaunchField => {
                if let Some(l) = self.launch.as_mut() {
                    l.typing = true;
                }
                None
            }
            Target::LaunchCard => {
                if let Some(l) = self.launch.as_mut() {
                    l.typing = false;
                }
                None
            }
            Target::LaunchClear => {
                if let Some(l) = self.launch.as_mut() {
                    l.notes.clear();
                }
                None
            }
            Target::LaunchSend => {
                let (number, notes) = self
                    .launch
                    .as_ref()
                    .map(|l| (l.number, l.notes.clone()))?;
                let mission = state.missions.iter().find(|m| m.number == number)?;
                let prompt = model::compose_agent_prompt(mission, &notes);
                if let Some(l) = self.launch.as_mut() {
                    l.typing = false;
                    l.leaving = true;
                    l.send(W, 0.0);
                }
                fp::feel::haptic("commit");
                Some(Action::SendToAgent { number, prompt })
            }
            Target::ProfileBack => {
                if let Some(p) = self.profile.as_mut() {
                    p.leaving = true;
                    p.send(W, 0.0);
                }
                None
            }
            _ => None,
        }
    }

    pub fn touch(
        &mut self,
        kind: u16,
        x_px: i32,
        y_px: i32,
        stamp: u64,
        state: &AppState,
    ) -> (bool, Option<Action>) {
        // Native keyboard owns touches in the tray while typing (Launch notes OR Feed search).
        if self.typing() && (self.on_keys || (kind == TOUCH_DOWN && y_px >= keyboard::TOP)) {
            if kind == TOUCH_DOWN {
                self.on_keys = true;
                self.down = None;
                self.pressed = None;
            } else if kind == TOUCH_UP {
                self.on_keys = false;
            }
            let ctx = if let Some(l) = self.launch.as_ref().filter(|p| !p.leaving) {
                l.notes.clone()
            } else {
                self.query.clone()
            };
            let keys = self.keyboard.touch(kind, x_px, y_px, &ctx);
            for key in keys {
                self.input(key);
            }
            return (true, None);
        }

        let (x, y) = (x_px as f32 / fp::SCALE, y_px as f32 / fp::SCALE);
        let now = Instant::now();
        let t_us = fp::scroll::stamp(stamp, now);

        match kind {
            TOUCH_DOWN => {
                let target = self.hit(x, y, state);
                if let Some(h) = target_feel(&target) {
                    fp::feel::haptic(h);
                }
                self.pressed = Some(target.clone());
                let pane_from = match target {
                    Target::LaunchGrip => self.launch.as_ref().map_or(0.0, |p| p.at.value),
                    Target::ProfileGrip => self.profile.as_ref().map_or(0.0, |p| p.at.value),
                    Target::DetailGrip => self.detail.as_ref().map_or(0.0, |p| p.at.value),
                    Target::BoardGrip => self.board.as_ref().map_or(0.0, |p| p.at.value),
                    _ => 0.0,
                };
                match target {
                    Target::List | Target::MissionRow(_) => {
                        let (top, foot) = self.list_window();
                        self.scroller.resize(foot - top, self.feed_most_scroll());
                        self.scroller.down(y, t_us, now);
                    }
                    Target::BoardRow(_) if self.board.as_ref().is_none_or(|b| b.leaving) => {
                        let (top, foot) = self.list_window();
                        self.scroller.resize(foot - top, self.feed_most_scroll());
                        self.scroller.down(y, t_us, now);
                    }
                    Target::BoardBody | Target::BoardRow(_) | Target::YouSlot => {
                        let (top, foot) = board_window();
                        let most = self.board_most_scroll();
                        if let Some(b) = self.board.as_mut() {
                            b.scroller.resize(foot - top, most);
                            b.scroller.down(y, t_us, now);
                        }
                    }
                    Target::DetailBody => {
                        let (top, foot) = detail_window();
                        let most = self.detail_most_scroll();
                        if let Some(d) = self.detail.as_mut() {
                            d.scroller.resize(foot - top, most);
                            d.scroller.down(y, t_us, now);
                        }
                    }
                    Target::ProfileBody => {
                        let (top, foot) = profile_window();
                        let most = self.profile_most_scroll();
                        if let Some(p) = self.profile.as_mut() {
                            p.scroller.resize(foot - top, most);
                            p.scroller.down(y, t_us, now);
                        }
                    }
                    _ => {}
                }
                let mut trail = Tracker::default();
                trail.add(t_us, x, y);
                self.down = Some(Down {
                    target,
                    x,
                    y,
                    pane_from,
                    dragged: false,
                    ox: 0.0,
                    trail,
                });
                (true, None)
            }
            TOUCH_MOVE => {
                let Some(down) = self.down.as_mut() else {
                    return (false, None);
                };
                down.trail.add(t_us, x, y);
                let is_grip = matches!(
                    down.target,
                    Target::DetailGrip | Target::LaunchGrip | Target::ProfileGrip | Target::BoardGrip
                );
                let is_scroll = matches!(
                    down.target,
                    Target::List
                        | Target::MissionRow(_)
                        | Target::BoardRow(_)
                        | Target::YouSlot
                        | Target::BoardBody
                        | Target::DetailBody
                        | Target::ProfileBody
                );
                if !down.dragged {
                    let delta = if is_grip { x - down.x } else { y - down.y };
                    if (is_grip || is_scroll) && delta.abs() > gesture::SLOP {
                        down.dragged = true;
                        down.ox = delta.signum() * gesture::SLOP;
                        if is_scroll && self.search_typing {
                            self.search_typing = false;
                        }
                    }
                }
                let away = (x - down.x).hypot(y - down.y) > tokens::press::CANCEL_DISTANCE;
                let mut redraw = false;
                if (down.dragged || away) && self.pressed.take().is_some() {
                    redraw = true;
                }
                let board_up = self.board.as_ref().is_some_and(|b| !b.leaving);
                if !down.dragged {
                    match down.target {
                        Target::List | Target::MissionRow(_) => self.scroller.sample(y, t_us),
                        Target::BoardRow(_) if !board_up => self.scroller.sample(y, t_us),
                        Target::BoardBody | Target::BoardRow(_) | Target::YouSlot => {
                            if let Some(b) = self.board.as_mut() {
                                b.scroller.sample(y, t_us);
                            }
                        }
                        Target::DetailBody => {
                            if let Some(d) = self.detail.as_mut() {
                                d.scroller.sample(y, t_us);
                            }
                        }
                        Target::ProfileBody => {
                            if let Some(p) = self.profile.as_mut() {
                                p.scroller.sample(y, t_us);
                            }
                        }
                        _ => {}
                    }
                    return (redraw, None);
                }
                match down.target {
                    Target::List | Target::MissionRow(_) => {
                        self.scroller.moved(y, t_us);
                        self.scroll = self.scroller.offset();
                        (true, None)
                    }
                    Target::BoardRow(_) if !board_up => {
                        self.scroller.moved(y, t_us);
                        self.scroll = self.scroller.offset();
                        (true, None)
                    }
                    Target::BoardBody | Target::BoardRow(_) | Target::YouSlot => {
                        if let Some(b) = self.board.as_mut() {
                            b.scroller.moved(y, t_us);
                            b.scroll = b.scroller.offset();
                        }
                        (true, None)
                    }
                    Target::DetailBody => {
                        if let Some(d) = self.detail.as_mut() {
                            d.scroller.moved(y, t_us);
                            d.scroll = d.scroller.offset();
                        }
                        (true, None)
                    }
                    Target::ProfileBody => {
                        if let Some(p) = self.profile.as_mut() {
                            p.scroller.moved(y, t_us);
                            p.scroll = p.scroller.offset();
                        }
                        (true, None)
                    }
                    Target::BoardGrip => {
                        let to = down.pane_from + x - down.x - down.ox;
                        if let Some(b) = self.board.as_mut() {
                            b.at.set(if to < 0.0 { springs::rubberband(to, W) } else { to });
                        }
                        (true, None)
                    }
                    Target::DetailGrip => {
                        let to = down.pane_from + x - down.x - down.ox;
                        if let Some(d) = self.detail.as_mut() {
                            d.at.set(if to < 0.0 { springs::rubberband(to, W) } else { to });
                        }
                        (true, None)
                    }
                    Target::LaunchGrip => {
                        let to = down.pane_from + x - down.x - down.ox;
                        if let Some(l) = self.launch.as_mut() {
                            l.at.set(if to < 0.0 { springs::rubberband(to, W) } else { to });
                        }
                        (true, None)
                    }
                    Target::ProfileGrip => {
                        let to = down.pane_from + x - down.x - down.ox;
                        if let Some(p) = self.profile.as_mut() {
                            p.at.set(if to < 0.0 { springs::rubberband(to, W) } else { to });
                        }
                        (true, None)
                    }
                    _ => (redraw, None),
                }
            }
            TOUCH_UP => {
                let Some(mut down) = self.down.take() else {
                    return (false, None);
                };
                down.trail.add(t_us, x, y);
                self.pressed = None;
                let board_up = self.board.as_ref().is_some_and(|b| !b.leaving);
                match down.target {
                    Target::List | Target::MissionRow(_) => self.scroller.up(t_us, now),
                    Target::BoardRow(_) if !board_up => self.scroller.up(t_us, now),
                    Target::BoardBody | Target::BoardRow(_) | Target::YouSlot => {
                        if let Some(b) = self.board.as_mut() {
                            b.scroller.up(t_us, now);
                        }
                    }
                    Target::DetailBody => {
                        if let Some(d) = self.detail.as_mut() {
                            d.scroller.up(t_us, now);
                        }
                    }
                    Target::ProfileBody => {
                        if let Some(p) = self.profile.as_mut() {
                            p.scroller.up(t_us, now);
                        }
                    }
                    _ => {}
                }
                if !down.dragged {
                    if (x - down.x).hypot(y - down.y) <= gesture::SLOP {
                        let action = self.tap(down.target, state);
                        return (true, action);
                    }
                    return (true, None);
                }
                let vx = down.trail.velocity().0;
                match down.target {
                    Target::BoardGrip => {
                        // (9 Dec) iOS's rule (faceplate interactions.swipeBack, fp::back)
                        let (gone, thrown) = self.board.as_ref().map_or((false, vx), |p| fp::back::release(&down.trail, p.at.value / W, W));
                        if let Some(b) = self.board.as_mut() {
                            if gone {
                                fp::feel::haptic("tick");
                                b.leaving = true;
                                b.send(W, thrown);
                            } else {
                                b.send(0.0, vx);
                            }
                        }
                    }
                    Target::DetailGrip => {
                        // (9 Dec) iOS's rule (faceplate interactions.swipeBack, fp::back)
                        let (gone, thrown) = self.detail.as_ref().map_or((false, vx), |p| fp::back::release(&down.trail, p.at.value / W, W));
                        if let Some(d) = self.detail.as_mut() {
                            if gone {
                                fp::feel::haptic("tick");
                                d.leaving = true;
                                d.send(W, thrown);
                            } else {
                                d.send(0.0, vx);
                            }
                        }
                    }
                    Target::LaunchGrip => {
                        // (9 Dec) iOS's rule (faceplate interactions.swipeBack, fp::back)
                        let (gone, thrown) = self.launch.as_ref().map_or((false, vx), |p| fp::back::release(&down.trail, p.at.value / W, W));
                        if let Some(l) = self.launch.as_mut() {
                            if gone {
                                fp::feel::haptic("tick");
                                l.typing = false;
                                l.leaving = true;
                                l.send(W, thrown);
                            } else {
                                l.send(0.0, vx);
                            }
                        }
                    }
                    Target::ProfileGrip => {
                        // (9 Dec) iOS's rule (faceplate interactions.swipeBack, fp::back)
                        let (gone, thrown) = self.profile.as_ref().map_or((false, vx), |p| fp::back::release(&down.trail, p.at.value / W, W));
                        if let Some(p) = self.profile.as_mut() {
                            if gone {
                                fp::feel::haptic("tick");
                                p.leaving = true;
                                p.send(W, thrown);
                            } else {
                                p.send(0.0, vx);
                            }
                        }
                    }
                    _ => {}
                }
                (true, None)
            }
            _ => (false, None),
        }
    }

    // ---------------------------------------------------------------- motion step

    pub fn advance(&mut self, state: &AppState) -> bool {
        let now = violet::frame::time();
        let on = self.typing();
        if on != self.kb_on {
            if on {
                self.keyboard.show();
            } else {
                self.keyboard.hide();
            }
            self.kb_on = on;
        }
        self.keyboard.advance(now);

        let dragging = self.down.as_ref().is_some_and(|d| d.dragged);
        let (top, foot) = self.list_window();
        let layout = build_feed_layout(&self.query, self.category, state);
        self.feed_content_h = layout.total_h;
        self.scroller.resize(foot - top, self.feed_most_scroll());
        let mut moving = self.scroller.moving();
        if self.scroller.moving() {
            self.scroller.step(now);
            self.scroll = self.scroller.offset();
        } else if !dragging {
            self.scroll = self.scroll.clamp(0.0, self.feed_most_scroll());
        }

        let (b_top, b_foot) = board_window();
        let b_most = self.board_most_scroll();
        if let Some(b) = self.board.as_mut() {
            b.at.advance(now);
            b.scroller.resize(b_foot - b_top, b_most);
            if b.scroller.moving() {
                b.scroller.step(now);
                b.scroll = b.scroller.offset();
            } else if !dragging {
                b.scroll = b.scroll.clamp(0.0, b_most);
            }
            moving |= b.at.moving() || b.scroller.moving();
        }
        if self.board.as_ref().is_some_and(|b| b.leaving && !b.at.moving()) {
            self.board = None;
        }

        let (d_top, d_foot) = detail_window();
        let d_most = self.detail_most_scroll();
        if let Some(d) = self.detail.as_mut() {
            d.at.advance(now);
            d.scroller.resize(d_foot - d_top, d_most);
            if d.scroller.moving() {
                d.scroller.step(now);
                d.scroll = d.scroller.offset();
            } else if !dragging {
                d.scroll = d.scroll.clamp(0.0, d_most);
            }
            moving |= d.at.moving() || d.scroller.moving();
        }
        if self.detail.as_ref().is_some_and(|d| d.leaving && !d.at.moving()) {
            self.detail = None;
        }

        if let Some(l) = self.launch.as_mut() {
            l.at.advance(now);
            moving |= l.at.moving();
        }
        if self.launch.as_ref().is_some_and(|l| l.leaving && !l.at.moving()) {
            self.launch = None;
        }

        let (p_top, p_foot) = profile_window();
        let p_most = self.profile_most_scroll();
        if let Some(p) = self.profile.as_mut() {
            p.at.advance(now);
            p.scroller.resize(p_foot - p_top, p_most);
            if p.scroller.moving() {
                p.scroller.step(now);
                p.scroll = p.scroller.offset();
            } else if !dragging {
                p.scroll = p.scroll.clamp(0.0, p_most);
            }
            moving |= p.at.moving() || p.scroller.moving();
        }
        if self.profile.as_ref().is_some_and(|p| p.leaving && !p.at.moving()) {
            self.profile = None;
        }

        let spinning = state.loading || (self.board.is_some() && state.board_loading);
        moving
            || self.keyboard.moving()
            || self.presses.moving()
            || spinning
    }

    // ---------------------------------------------------------------- drawing

    pub fn draw(&mut self, cv: &mut Canvas, f: &Typography, old: &Fonts, state: &AppState) {
        if self.pressed.is_none() {
            self.presses.let_go();
        }

        // Topmost layer: Launch screen (slides over Detail)
        if let Some(launch_at) = self.launch.as_ref().map(|l| l.at.value) {
            let off = (fp::px(launch_at).max(0) as usize).min(cv.w);
            if off == 0 {
                self.draw_launch(cv, f, old, state);
                return;
            }
            self.draw_below_launch(cv, f, old, state);
            let mut shot = self
                .shot_launch
                .take()
                .unwrap_or_else(|| Canvas::new(violet::W, violet::H));
            self.draw_launch(&mut shot, f, old, state);
            composite_slide(cv, &shot, off);
            self.shot_launch = Some(shot);
            return;
        }

        // Contributor Profile layer (slides over Board or Feed)
        if let Some((handle, at, scroll)) = self
            .profile
            .as_ref()
            .map(|p| (p.handle.clone(), p.at.value, p.scroll))
        {
            if let Some(contrib) = state.contributors.iter().find(|c| c.handle == handle) {
                let off = (fp::px(at).max(0) as usize).min(cv.w);
                if off == 0 {
                    let reach = self.draw_profile(cv, f, contrib, scroll);
                    if let Some(p) = self.profile.as_mut() {
                        p.content_h = reach;
                    }
                    return;
                }
                self.draw_below_profile(cv, f, old, state);
                let mut shot = self
                    .shot_profile
                    .take()
                    .unwrap_or_else(|| Canvas::new(violet::W, violet::H));
                let reach = self.draw_profile(&mut shot, f, contrib, scroll);
                if let Some(p) = self.profile.as_mut() {
                    p.content_h = reach;
                }
                composite_slide(cv, &shot, off);
                self.shot_profile = Some(shot);
                return;
            }
        }

        self.draw_below_launch(cv, f, old, state);
    }

    fn draw_below_launch(&mut self, cv: &mut Canvas, f: &Typography, old: &Fonts, state: &AppState) {
        if let Some((number, at)) = self.detail.as_ref().map(|d| (d.number, d.at.value)) {
            if let Some(mission) = state.missions.iter().find(|m| m.number == number) {
                let off = (fp::px(at).max(0) as usize).min(cv.w);
                if off == 0 {
                    let reach = self.draw_detail(cv, f, mission, state);
                    if let Some(d) = self.detail.as_mut() {
                        d.content_h = reach;
                    }
                    return;
                }
                self.draw_feed(cv, f, old, state);
                let mut shot = self
                    .shot_detail
                    .take()
                    .unwrap_or_else(|| Canvas::new(violet::W, violet::H));
                let reach = self.draw_detail(&mut shot, f, mission, state);
                if let Some(d) = self.detail.as_mut() {
                    d.content_h = reach;
                }
                composite_slide(cv, &shot, off);
                self.shot_detail = Some(shot);
                return;
            }
        }
        self.draw_below_profile(cv, f, old, state);
    }

    fn draw_below_profile(&mut self, cv: &mut Canvas, f: &Typography, old: &Fonts, state: &AppState) {
        if let Some((at, scroll)) = self.board.as_ref().map(|b| (b.at.value, b.scroll)) {
            let off = (fp::px(at).max(0) as usize).min(cv.w);
            if off == 0 {
                let reach = self.draw_board_pane(cv, f, state, scroll);
                if let Some(b) = self.board.as_mut() {
                    b.content_h = reach;
                }
                return;
            }
            self.draw_feed(cv, f, old, state);
            let mut shot = self
                .shot_board
                .take()
                .unwrap_or_else(|| Canvas::new(violet::W, violet::H));
            let reach = self.draw_board_pane(&mut shot, f, state, scroll);
            if let Some(b) = self.board.as_mut() {
                b.content_h = reach;
            }
            composite_slide(cv, &shot, off);
            self.shot_board = Some(shot);
            return;
        }
        self.draw_feed(cv, f, old, state);
    }

    // ---------------------------------------------------------------- Screen 1: Clean Home Feed

    fn draw_feed(&mut self, cv: &mut Canvas, f: &Typography, old: &Fonts, state: &AppState) {
        let (g, bx, t) = (fp::g(), fp::b(), fp::t());
        parts::ground(cv);

        // Header: "Missions" + single quiet Search toggle key
        if self.category.is_some() {
            parts::back_moving(cv, self.pressed == Some(Target::CategoryBack), self.travel(&Target::CategoryBack));
        }
        parts::title(cv, f, self.category.map_or("Missions", Category::label), self.category.is_some());
        let (sx, sy, ss) = search_key_frame(self.category);
        let search_pressed = self.pressed == Some(Target::SearchToggle);
        let search_icon = if self.search_open { "close" } else { "search" };
        if self.search_open && !search_pressed {
            fp::plate(cv, fp::bounds(sx, sy, ss, ss), bx.strong);
            fp::icon(
                cv,
                search_icon,
                sx + (ss - size::ICON_XS) / 2.0,
                sy + (ss - size::ICON_XS) / 2.0,
                size::ICON_XS,
                bx.on_strong,
            );
        } else {
            parts::square_key_moving(
                cv,
                sx,
                sy,
                search_icon,
                search_pressed,
                self.travel(&Target::SearchToggle),
            );
        }

        // Optional expandable Faceplate search field
        if self.search_open {
            parts::search(
                cv,
                f,
                layout::MARGIN,
                search_top(self.category),
                FULL,
                "Search missions",
                &self.query,
                self.search_typing,
            );
        }

        // Scrollable content window (viewport-culled for 300-500+ missions at 60fps)
        let (top, foot) = self.list_window();
        let layout = build_feed_layout(&self.query, self.category, state);
        self.feed_content_h = layout.total_h;
        let scroll = fp::snap(self.scroll);
        let outer = cv.clip();
        cv.set_clip(outer.intersect(fp::bounds(layout::MARGIN, top, FULL, foot - top)));
        let shift = cv.shift_by(-fp::px(scroll));

        for block in &layout.blocks {
            match block {
                FeedBlock::BoardHeader { see_all } => {
                    let y = top + see_all.y - scroll;
                    let h = see_all.h;
                    if y >= foot || y + h <= top {
                        continue;
                    }
                    let stamp_y = y + (h - t.stamp.line) / 2.0;
                    f.label(cv, t.stamp, "LEADERBOARD", layout::MARGIN + layout::PAD, stamp_y, g.ink_2);
                    let link_label = "See all";
                    let chev = 12.0;
                    let lw = f.width(t.caption, link_label);
                    let right = see_all.x + see_all.w - layout::PAD;
                    let link_ink = if self.pressed == Some(Target::SeeAllBoard) {
                        bx.ink_1
                    } else {
                        bx.accent
                    };
                    let ly = y + (h - t.caption.line) / 2.0;
                    f.label(cv, t.caption, link_label, right - chev - 2.0 - lw, ly, link_ink);
                    fp::icon(cv, "chevron-right", right - chev, y + (h - chev) / 2.0, chev, link_ink);
                }
                FeedBlock::TopBoardCard { count, rect } => {
                    let y = top + rect.y - scroll;
                    if y >= foot || y + rect.h <= top {
                        continue;
                    }
                    self.draw_top3_card(cv, f, rect.x, y, rect.w, rect.h, *count, state);
                }
                FeedBlock::Section { title, category, see_all, y: by } => {
                    let y = top + *by - scroll;
                    if y >= foot || y + SECTION_H <= top {
                        continue;
                    }
                    let x = layout::MARGIN + layout::PAD;
                    let title_x = if let Some(category) = category {
                        let side = 14.0;
                        icons::draw_category(cv, *category, x, y + (SECTION_H - side) / 2.0, side, g.ink_2);
                        x + side + space::S8
                    } else {
                        x
                    };
                    f.label(cv, t.stamp, title, title_x, y + (SECTION_H - t.stamp.line) / 2.0, g.ink_2);
                    if let (Some(cat), Some(link)) = (category, see_all) {
                        let link_ink = if self.pressed == Some(Target::SeeAllCategory(*cat)) { bx.ink_1 } else { bx.accent };
                        let right = link.x + link.w - layout::PAD;
                        let chev = 12.0;
                        f.label_end(cv, t.caption, "See all", right - chev - 2.0, y + (SECTION_H - t.caption.line) / 2.0, link_ink);
                        fp::icon(cv, "chevron-right", right - chev, y + (SECTION_H - chev) / 2.0, chev, link_ink);
                    }
                }
                FeedBlock::MissionRow { index, rect, .. } => {
                    let y = top + rect.y - scroll;
                    if y >= foot || y + rect.h <= top {
                        continue;
                    }
                    if let Some(m) = state.missions.get(*index) {
                        self.draw_mission_row(cv, f, rect.x, y, rect.w, rect.h, m, state);
                    }
                }
                FeedBlock::LoadingCard { title, subtitle, rect } => {
                    let y = top + rect.y - scroll;
                    if y < foot && y + rect.h > top {
                        self.draw_loading_card(cv, f, rect.x, y, rect.w, rect.h, title, subtitle);
                    }
                }
                FeedBlock::OfflineCard { title, message, card, retry } => {
                    let cy = top + card.y - scroll;
                    let ry = top + retry.y - scroll;
                    if cy < foot && cy + card.h > top {
                        self.draw_offline_card(
                            cv,
                            f,
                            card.x,
                            cy,
                            card.w,
                            card.h,
                            title,
                            message,
                            RectF { x: retry.x, y: ry, w: retry.w, h: retry.h },
                            Target::Retry,
                        );
                    }
                }
                FeedBlock::EmptyCard { title, subtitle, rect } => {
                    let y = top + rect.y - scroll;
                    if y < foot && y + rect.h > top {
                        self.draw_empty_card(cv, f, rect.x, y, rect.w, rect.h, title, subtitle);
                    }
                }
                FeedBlock::FootNote { text, y: by } => {
                    let y = top + *by - scroll;
                    if y < foot && y + 20.0 > top {
                        f.label_mid(cv, t.caption, text, layout::MARGIN, layout::MARGIN + FULL, y, g.ink_3);
                    }
                }
            }
        }

        cv.set_shift_y(shift);
        cv.set_clip(outer);
        parts::round_window(cv, layout::MARGIN, top, FULL, foot - top);

        if let Some(msg) = &state.notice {
            let h = size::CONTROL_MD;
            let y = foot - h - space::S4;
            fp::plate(cv, fp::bounds(layout::MARGIN, y, FULL, h), bx.strong);
            f.label(
                cv,
                t.label,
                &f.fit(t.label, msg, FULL - 2.0 * layout::PAD_LG),
                layout::MARGIN + layout::PAD_LG,
                y + (h - t.label.line) / 2.0,
                bx.on_strong,
            );
        }

        if self.search_open && (self.search_typing || self.keyboard.moving()) {
            self.keyboard.draw(cv, old);
        } else {
            fp::home_indicator(cv);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_top3_card(
        &self,
        cv: &mut Canvas,
        f: &Typography,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        count: usize,
        state: &AppState,
    ) {
        let (bx, t) = (fp::b(), fp::t());
        fp::tile(cv, fp::bounds(x, y, w, h), bx.key);

        for i in 0..count {
            let Some(c) = state.contributors.get(i) else {
                continue;
            };
            let ry = y + i as f32 * TOP3_ROW_H;
            if i > 0 {
                parts::hairline(cv, x + 56.0, ry, w - 56.0 - layout::PAD, bx);
            }
            if self.pressed.as_ref() == Some(&Target::BoardRow(c.handle.clone())) {
                fp::plate(cv, fp::bounds(x + 2.0, ry + 2.0, w - 4.0, TOP3_ROW_H - 4.0), bx.key_pressed);
            }

            let is_first = c.rank == 1;
            let rank_ink = if is_first { bx.accent } else { bx.ink_3 };
            f.label_mid(
                cv,
                t.data,
                &c.rank.to_string(),
                x + 6.0,
                x + 26.0,
                ry + (TOP3_ROW_H - t.data.line) / 2.0,
                rank_ink,
            );

            let well = 30.0;
            let wx = x + 30.0;
            let wy = ry + (TOP3_ROW_H - well) / 2.0;
            let (wfill, aink) = if is_first {
                (bx.strong, bx.on_strong)
            } else {
                (bx.key_well, bx.ink_1)
            };
            fp::inner(cv, fp::bounds(wx, wy, well, well), wfill);
            if !draw_github_avatar(cv, &c.handle, wx, wy, well) {
                icons::draw_avatar(
                    cv, model::dot_avatar_bits(&c.handle), wx + 6.0, wy + 6.0, 18.0, aink,
                );
            }

            let right_edge = x + w - layout::PAD_LG;
            let pts = format_points(c.points);
            let pts_w = f.width(t.data, &pts);
            f.label_end(
                cv,
                t.data,
                &pts,
                right_edge,
                ry + (TOP3_ROW_H - t.data.line) / 2.0,
                if is_first { bx.accent } else { bx.ink_2 },
            );

            let mid_x = wx + well + space::S12;
            let mid_w = (right_edge - pts_w - 12.0 - mid_x).max(60.0);
            parts::clip(
                cv,
                f,
                t.heading,
                &format!("@{}", c.handle),
                mid_x,
                ry + (TOP3_ROW_H - t.heading.line) / 2.0,
                mid_w,
                bx.ink_1,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_mission_row(
        &self,
        cv: &mut Canvas,
        f: &Typography,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        m: &Mission,
        state: &AppState,
    ) {
        let (bx, t) = (fp::b(), fp::t());
        let key = Target::MissionRow(m.number);
        let pressed = self.pressed.as_ref() == Some(&key);
        fp::plate(cv, fp::bounds(x, y, w, h), if pressed { bx.key_pressed } else { bx.key });

        let right_edge = x + w - space::S12;
        let chev = 14.0;
        let chev_x = right_edge - chev;
        let started = state.started.contains(&m.number);
        let mid_x = x + space::S12;
        let mid_w = mission_row_text_width(started);
        let reward = m.points.map(|points| format!("+{}", format_points(points)));
        let reward_w = reward.as_ref().map_or(0.0, |text| f.width(t.caption, text) + 2.0 * space::S8);
        let title_w = if reward.is_some() { mid_w - reward_w - space::S8 } else { mid_w };
        let title_lines = wrap_clamped(f, t.heading, &m.title, title_w, MISSION_TITLE_LINES);
        let title_height = title_lines.len() as f32 * t.heading.line;
        let text_height = title_height + space::S4 + t.caption.line;
        let title_y = y + (h - text_height) / 2.0;

        let center_y = y + h / 2.0;
        fp::icon(cv, "chevron-right", chev_x, center_y - chev / 2.0, chev, bx.ink_3);
        if started {
            cv.circle((chev_x - 8.0) * fp::SCALE, center_y * fp::SCALE, 3.0 * fp::SCALE, bx.accent);
        }
        if let Some(reward) = reward {
            let badge_h = t.caption.line + 2.0 * space::S4;
            draw_pill(
                cv, f, mid_x + mid_w - reward_w, center_y - badge_h / 2.0,
                reward_w, badge_h, bx.accent_soft, None, &reward, t.caption, bx.ink_1,
            );
        }
        for (index, line) in title_lines.iter().enumerate() {
            f.label(
                cv,
                t.heading,
                line,
                mid_x,
                title_y + index as f32 * t.heading.line,
                if m.closed { bx.ink_2 } else { bx.ink_1 },
            );
        }
        let size = if m.tier == model::Tier::Boss { "Large" } else { m.tier.label() };
        let metadata = format!("{size} · {}", mission_topic(m));
        parts::clip(cv, f, t.caption, &metadata, mid_x, title_y + title_height + space::S4, title_w, bx.ink_2);
    }

    // ---------------------------------------------------------------- Screen 1B: Full Leaderboard Pane

    fn draw_board_pane(
        &self,
        cv: &mut Canvas,
        f: &Typography,
        state: &AppState,
        scroll: f32,
    ) -> f32 {
        let (g, bx, t) = (fp::g(), fp::b(), fp::t());
        parts::ground(cv);

        let (top, foot) = board_window();
        let scroll = fp::snap(scroll);
        let layout = build_board_layout(state);
        let outer = cv.clip();
        cv.set_clip(outer.intersect(fp::bounds(layout::MARGIN, top, FULL, foot - top)));
        let shift = cv.shift_by(-fp::px(scroll));

        for block in &layout.blocks {
            match block {
                BoardBlock::Row { index, rect, .. } => {
                    let y = top + rect.y - scroll;
                    if y >= foot || y + rect.h <= top {
                        continue;
                    }
                    if let Some(c) = state.contributors.get(*index) {
                        self.draw_board_row(cv, f, rect.x, y, rect.w, rect.h, c);
                    }
                }
                BoardBlock::YouSlot { rect } => {
                    let y = top + rect.y - scroll;
                    if y < foot && y + rect.h > top {
                        self.draw_you_slot(cv, f, rect.x, y, rect.w, rect.h);
                    }
                }
                BoardBlock::LoadingCard { title, subtitle, rect } => {
                    let y = top + rect.y - scroll;
                    if y < foot && y + rect.h > top {
                        self.draw_loading_card(cv, f, rect.x, y, rect.w, rect.h, title, subtitle);
                    }
                }
                BoardBlock::OfflineCard { title, message, card, retry } => {
                    let cy = top + card.y - scroll;
                    let ry = top + retry.y - scroll;
                    if cy < foot && cy + card.h > top {
                        self.draw_offline_card(
                            cv,
                            f,
                            card.x,
                            cy,
                            card.w,
                            card.h,
                            title,
                            message,
                            RectF { x: retry.x, y: ry, w: retry.w, h: retry.h },
                            Target::BoardRetry,
                        );
                    }
                }
                BoardBlock::EmptyCard { title, subtitle, rect } => {
                    let y = top + rect.y - scroll;
                    if y < foot && y + rect.h > top {
                        self.draw_empty_card(cv, f, rect.x, y, rect.w, rect.h, title, subtitle);
                    }
                }
                BoardBlock::FootNote { text, y: by } => {
                    let y = top + *by - scroll;
                    if y < foot && y + 20.0 > top {
                        f.label_mid(cv, t.caption, text, layout::MARGIN, layout::MARGIN + FULL, y, bx.ink_3);
                    }
                }
            }
        }

        cv.set_shift_y(shift);
        cv.set_clip(outer);
        parts::round_window(cv, layout::MARGIN, top, FULL, foot - top);

        parts::back_moving(
            cv,
            self.pressed == Some(Target::BoardBack),
            self.travel(&Target::BoardBack),
        );
        f.label(
            cv,
            t.title,
            "Leaderboard",
            parts::BACK.0 + parts::BACK.2 + space::S12,
            parts::BACK.1 + (parts::BACK.2 - t.title.line) / 2.0,
            g.ink_1,
        );

        fp::home_indicator(cv);
        layout.total_h
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_board_row(
        &self,
        cv: &mut Canvas,
        f: &Typography,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        c: &Contributor,
    ) {
        let (bx, t) = (fp::b(), fp::t());
        let key = Target::BoardRow(c.handle.clone());
        let pressed = self.pressed.as_ref() == Some(&key);
        fp::plate(cv, fp::bounds(x, y, w, h), if pressed { bx.key_pressed } else { bx.key });

        let is_first = c.rank == 1;
        let rank_str = c.rank.to_string();
        let rank_ink = if is_first {
            bx.accent
        } else if c.rank <= 3 {
            bx.ink_2
        } else {
            bx.ink_3
        };
        f.label_mid(
            cv,
            t.heading,
            &rank_str,
            x + 8.0,
            x + 34.0,
            y + (h - t.heading.line) / 2.0,
            rank_ink,
        );

        let well = 44.0;
        let well_x = x + 36.0;
        let well_y = y + (h - well) / 2.0;
        let (well_fill, avatar_ink) = if is_first {
            (bx.strong, bx.on_strong)
        } else {
            (bx.key_well, bx.ink_1)
        };
        fp::inner(cv, fp::bounds(well_x, well_y, well, well), well_fill);
        let icon_s = 26.0;
        icons::draw_avatar(
            cv,
            model::dot_avatar_bits(&c.handle),
            well_x + (well - icon_s) / 2.0,
            well_y + (well - icon_s) / 2.0,
            icon_s,
            avatar_ink,
        );

        let right_edge = x + w - space::S12;
        let pts = format_points(c.points);
        f.label_end(
            cv,
            t.data,
            &pts,
            right_edge,
            y + 18.0,
            if is_first { bx.accent } else { bx.ink_1 },
        );
        let sub_right = if c.pr_count > 0 {
            format!("{} PRs", c.pr_count)
        } else if !c.made.is_empty() {
            format!("{} shipped", c.made.len())
        } else {
            format!("{} commits", c.contributions)
        };
        f.label_end(cv, t.fine, &sub_right, right_edge, y + 42.0, bx.ink_3);
        let right_w = f.width(t.data, &pts).max(f.width(t.fine, &sub_right));

        let mid_x = well_x + well + space::S12;
        let mid_w = (right_edge - right_w - 10.0 - mid_x).max(60.0);
        let handle_label = format!("@{}", c.handle);
        parts::clip(cv, f, t.heading, &handle_label, mid_x, y + 15.0, mid_w, bx.ink_1);

        let subtitle = if !c.areas.is_empty() {
            c.areas.join(" · ")
        } else if !c.display_name.is_empty() && !c.display_name.eq_ignore_ascii_case(&c.handle) {
            c.display_name.clone()
        } else {
            "VioletOS contributor".into()
        };
        parts::clip(cv, f, t.caption, &subtitle, mid_x, y + 40.0, mid_w, bx.ink_2);
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_you_slot(&self, cv: &mut Canvas, f: &Typography, x: f32, y: f32, w: f32, h: f32) {
        let (bx, t) = (fp::b(), fp::t());
        let pressed = self.pressed == Some(Target::YouSlot);
        fp::plate(
            cv,
            fp::bounds(x, y, w, h),
            if pressed { bx.key_pressed } else { parts::well(false) },
        );

        f.label_mid(cv, t.heading, "?", x + 8.0, x + 34.0, y + (h - t.heading.line) / 2.0, bx.ink_3);

        let well = 44.0;
        let well_x = x + 36.0;
        let well_y = y + (h - well) / 2.0;
        fp::inner(cv, fp::bounds(well_x, well_y, well, well), bx.key);
        icons::draw_target(cv, well_x + 9.0, well_y + 9.0, 26.0, bx.ink_3);

        let mid_x = well_x + well + space::S12;
        let mid_w = x + w - space::S12 - mid_x;
        f.label(cv, t.heading, "you?", mid_x, y + 11.0, bx.ink_1);
        let lines = wrap_clamped(
            f,
            t.caption,
            "Ship a mission on GitHub to appear here (no account needed)",
            mid_w,
            2,
        );
        for (i, line) in lines.iter().enumerate() {
            f.label(cv, t.caption, line, mid_x, y + 34.0 + i as f32 * t.caption.line, bx.ink_2);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_loading_card(
        &self,
        cv: &mut Canvas,
        f: &Typography,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        title: &str,
        subtitle: &str,
    ) {
        let (bx, t) = (fp::b(), fp::t());
        fp::tile(cv, fp::bounds(x, y, w, h), bx.key);
        let well = 52.0;
        let wx = x + (w - well) / 2.0;
        let wy = y + 32.0;
        fp::inner(cv, fp::bounds(wx, wy, well, well), bx.key_well);
        draw_spinner(
            cv,
            wx + well / 2.0,
            wy + well / 2.0,
            size::ICON_MD,
            self.spin_turn(),
            bx.accent,
            bx.key_well,
        );
        f.label_mid(cv, t.heading, title, x + layout::PAD_LG, x + w - layout::PAD_LG, wy + well + 18.0, bx.ink_1);
        let lines = wrap_clamped(f, t.caption, subtitle, w - 2.0 * layout::PAD_LG, 2);
        for (i, line) in lines.iter().enumerate() {
            f.label_mid(
                cv,
                t.caption,
                line,
                x + layout::PAD_LG,
                x + w - layout::PAD_LG,
                wy + well + 46.0 + i as f32 * t.caption.line,
                bx.ink_2,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_offline_card(
        &self,
        cv: &mut Canvas,
        f: &Typography,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        title: &str,
        message: &str,
        retry: RectF,
        retry_target: Target,
    ) {
        let (bx, t) = (fp::b(), fp::t());
        fp::tile(cv, fp::bounds(x, y, w, h), bx.key);
        let well = 52.0;
        let wx = x + (w - well) / 2.0;
        let wy = y + 24.0;
        fp::inner(cv, fp::bounds(wx, wy, well, well), bx.key_well);
        icons::draw_target(cv, wx + 10.0, wy + 10.0, 32.0, bx.ink_3);

        f.label_mid(
            cv,
            t.title,
            title,
            x + layout::PAD_LG,
            x + w - layout::PAD_LG,
            wy + well + 14.0,
            bx.ink_1,
        );
        let lines = wrap_clamped(f, t.caption, message, w - 2.0 * layout::PAD_LG, 2);
        for (i, line) in lines.iter().enumerate() {
            f.label_mid(
                cv,
                t.caption,
                line,
                x + layout::PAD_LG,
                x + w - layout::PAD_LG,
                wy + well + 44.0 + i as f32 * t.caption.line,
                bx.ink_2,
            );
        }

        let pressed = self.pressed.as_ref() == Some(&retry_target);
        parts::key_moving(
            cv,
            f,
            retry.x,
            retry.y,
            retry.w,
            retry.h,
            "Retry",
            Some("refresh"),
            Tone::Accent,
            pressed,
            self.travel(&retry_target),
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_empty_card(
        &self,
        cv: &mut Canvas,
        f: &Typography,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        title: &str,
        subtitle: &str,
    ) {
        let (bx, t) = (fp::b(), fp::t());
        fp::tile(cv, fp::bounds(x, y, w, h), bx.key);
        let well = 48.0;
        let wx = x + (w - well) / 2.0;
        let wy = y + 28.0;
        fp::inner(cv, fp::bounds(wx, wy, well, well), bx.key_well);
        icons::draw_target(cv, wx + 10.0, wy + 10.0, 28.0, bx.ink_3);
        f.label_mid(
            cv,
            t.heading,
            title,
            x + layout::PAD_LG,
            x + w - layout::PAD_LG,
            wy + well + 16.0,
            bx.ink_1,
        );
        let lines = wrap_clamped(f, t.caption, subtitle, w - 2.0 * layout::PAD_LG, 2);
        for (i, line) in lines.iter().enumerate() {
            f.label_mid(
                cv,
                t.caption,
                line,
                x + layout::PAD_LG,
                x + w - layout::PAD_LG,
                wy + well + 44.0 + i as f32 * t.caption.line,
                bx.ink_2,
            );
        }
    }

    // ---------------------------------------------------------------- Screen 2: Editorial Detail

    fn draw_detail(&self, cv: &mut Canvas, f: &Typography, m: &Mission, state: &AppState) -> f32 {
        let (g, bx, t) = (fp::g(), fp::b(), fp::t());
        parts::ground(cv);

        let (top, foot) = detail_window();
        let scroll = fp::snap(self.detail.as_ref().map_or(0.0, |d| d.scroll));
        let outer = cv.clip();
        cv.set_clip(outer.intersect(fp::bounds(0.0, top, W, foot - top)));
        let shift = cv.shift_by(-fp::px(scroll));

        let x = layout::MARGIN;
        let mut y = top + space::S4 - scroll;

        let reward = m.points.map(|points| format!("+{}", format_points(points)));
        let title_w = reward.as_ref().map_or(FULL, |text| {
            FULL - f.width(t.caption, text) - space::S12
        });
        let title_lines = wrap_clamped(f, t.readout_sm, &m.title, title_w, 2);
        if let Some(reward) = reward {
            let reward_y = y + (t.readout_sm.line - t.caption.line) / 2.0;
            f.label_end(cv, t.caption, &reward, x + FULL, reward_y, bx.accent);
        }
        for line in &title_lines {
            f.label(cv, t.readout_sm, line, x, y, g.ink_1);
            y += t.readout_sm.line;
        }
        y += layout::STACK_MD;

        let briefing = (!m.problem.trim().is_empty()).then_some((m.problem.trim(), mission_goal_text(m)));
        let sections = [
            ("THE PROBLEM", briefing.map(|(problem, _)| problem), bx.accent_soft),
            ("THE MISSION", Some(mission_goal_text(m)),
                if briefing.is_some() { bx.active_soft } else { bx.key }),
        ];
        for (heading, text, fill) in sections {
            let Some(text) = text else { continue };
            f.label(cv, t.stamp, heading, x + layout::PAD, y, g.ink_2);
            y += t.stamp.line + space::S8;

            let vertical_pad = if briefing.is_some() { space::S12 } else { layout::PAD_LG };
            let lines = wrap_safe(f, t.body, text, FULL - 2.0 * layout::PAD_LG);
            let card_h = 2.0 * vertical_pad + lines.len() as f32 * t.body.line;
            fp::tile(cv, fp::bounds(x, y, FULL, card_h), fill);
            for (i, line) in lines.iter().enumerate() {
                f.label(
                    cv, t.body, line, x + layout::PAD_LG,
                    y + vertical_pad + i as f32 * t.body.line, bx.ink_1,
                );
            }
            y += card_h + layout::STACK_MD;
        }

        // Section 2: ACCEPTANCE CRITERIA
        if !m.criteria.is_empty() {
            f.label(cv, t.stamp, "ACCEPTANCE CRITERIA", x + layout::PAD, y, g.ink_2);
            y += t.stamp.line + space::S8;
            let text_w = FULL - 2.0 * layout::PAD_LG - 20.0;
            let wrapped: Vec<Vec<String>> = m
                .criteria
                .iter()
                .map(|c| wrap_safe(f, t.body, c, text_w))
                .collect();
            let item_gap = 12.0;
            let total_lines: usize = wrapped.iter().map(Vec::len).sum();
            let card_h = 2.0 * layout::PAD_LG
                + total_lines as f32 * t.body.line
                + (wrapped.len().saturating_sub(1) as f32) * item_gap;
            fp::tile(cv, fp::bounds(x, y, FULL, card_h), bx.key);
            let mut cy = y + layout::PAD_LG;
            for (idx, lines) in wrapped.iter().enumerate() {
                if m.closed {
                    fp::icon(cv, "check", x + layout::PAD_LG - 2.0, cy + 2.0, 14.0, bx.active);
                } else {
                    cv.circle(
                        (x + layout::PAD_LG + 4.0) * fp::SCALE,
                        (cy + t.body.line / 2.0) * fp::SCALE,
                        3.0 * fp::SCALE,
                        bx.accent,
                    );
                }
                for (li, line) in lines.iter().enumerate() {
                    f.label(
                        cv,
                        t.body,
                        line,
                        x + layout::PAD_LG + 20.0,
                        cy + li as f32 * t.body.line,
                        bx.ink_1,
                    );
                }
                cy += lines.len() as f32 * t.body.line;
                if idx + 1 < wrapped.len() {
                    parts::hairline(
                        cv,
                        x + layout::PAD_LG + 20.0,
                        cy + item_gap / 2.0,
                        FULL - 2.0 * layout::PAD_LG - 20.0,
                        bx,
                    );
                    cy += item_gap;
                }
            }
            y += card_h + layout::STACK_MD;
        }

        // Section 3: STARTING HINTS (only when non-empty)
        if !m.hints.is_empty() {
            f.label(cv, t.stamp, "STARTING HINTS", x + layout::PAD, y, g.ink_2);
            y += t.stamp.line + space::S8;
            let text_w = FULL - 2.0 * layout::PAD_LG - 16.0;
            let wrapped: Vec<Vec<String>> = m
                .hints
                .iter()
                .map(|h| wrap_safe(f, t.caption, h, text_w))
                .collect();
            let item_gap = 10.0;
            let total_lines: usize = wrapped.iter().map(Vec::len).sum();
            let card_h = 2.0 * layout::PAD_LG
                + total_lines as f32 * t.caption.line
                + (wrapped.len().saturating_sub(1) as f32) * item_gap;
            fp::tile(cv, fp::bounds(x, y, FULL, card_h), bx.key);
            let mut cy = y + layout::PAD_LG;
            for (idx, lines) in wrapped.iter().enumerate() {
                cv.circle(
                    (x + layout::PAD_LG + 3.0) * fp::SCALE,
                    (cy + t.caption.line / 2.0) * fp::SCALE,
                    2.2 * fp::SCALE,
                    bx.ink_3,
                );
                for (li, line) in lines.iter().enumerate() {
                    f.label(
                        cv,
                        t.caption,
                        line,
                        x + layout::PAD_LG + 16.0,
                        cy + li as f32 * t.caption.line,
                        bx.ink_2,
                    );
                }
                cy += lines.len() as f32 * t.caption.line;
                if idx + 1 < wrapped.len() {
                    cy += item_gap;
                }
            }
            y += card_h + layout::STACK_MD;
        }

        let reach = y + scroll - top;
        cv.set_shift_y(shift);
        cv.set_clip(outer);
        parts::round_window(cv, x, top, FULL, foot - top);

        // Top bar: Back key (clean, no #issue clutter)
        parts::back_moving(
            cv,
            self.pressed == Some(Target::DetailBack),
            self.travel(&Target::DetailBack),
        );

        // Unpublished cards are available to read without an active issue.
        if m.url.is_empty() {
            f.label_mid(cv, t.caption, "Draft mission", x, x + FULL,
                detail_deck_top() + (DETAIL_DECK_H - t.caption.line) / 2.0, g.ink_2);
            fp::home_indicator(cv);
            return reach;
        }

        // Pinned bottom action key
        let deck_y = detail_deck_top();
        let (word, glyph, tone) = if m.closed {
            ("Completed · Run Again", "check", Tone::Key)
        } else if state.started.contains(&m.number) {
            ("Run Again", "refresh", Tone::Accent)
        } else {
            ("Start Mission", "arrow-right", Tone::Accent)
        };
        parts::key_moving(
            cv,
            f,
            x,
            deck_y,
            FULL,
            DETAIL_DECK_H,
            word,
            Some(glyph),
            tone,
            self.pressed == Some(Target::DetailStart),
            self.travel(&Target::DetailStart),
        );

        fp::home_indicator(cv);
        reach
    }

    // ---------------------------------------------------------------- Screen 3: Launch (Add Instructions)

    fn draw_launch(&self, cv: &mut Canvas, f: &Typography, old: &Fonts, state: &AppState) {
        let (g, bx, t) = (fp::g(), fp::b(), fp::t());
        parts::ground(cv);

        let Some(launch) = self.launch.as_ref() else {
            return;
        };
        let Some(m) = state.missions.iter().find(|m| m.number == launch.number) else {
            return;
        };

        // Top bar: Back key + "Start Mission" title aligned cleanly beside it
        parts::back_moving(
            cv,
            self.pressed == Some(Target::LaunchBack),
            self.travel(&Target::LaunchBack),
        );
        f.label(
            cv,
            t.title,
            "Start Mission",
            parts::BACK.0 + parts::BACK.2 + space::S12,
            parts::BACK.1 + (parts::BACK.2 - t.title.line) / 2.0,
            g.ink_1,
        );

        // Compact mission summary card
        let x = layout::MARGIN;
        let card_y = 92.0;
        let card_h = 66.0;
        fp::plate(cv, fp::bounds(x, card_y, FULL, card_h), bx.key);
        let well = 40.0;
        fp::inner(cv, fp::bounds(x + 12.0, card_y + 13.0, well, well), bx.key_well);
        icons::draw_category(cv, m.category, x + 20.0, card_y + 21.0, 24.0, bx.ink_1);
        let tx = x + 12.0 + well + 12.0;
        let tw = FULL - 12.0 - well - 24.0;
        parts::clip(cv, f, t.heading, &m.title, tx, card_y + 12.0, tw, bx.ink_1);
        let meta = format!("{} · {} · #{}", m.category.label(), m.tier.label(), m.number);
        parts::clip(cv, f, t.caption, &meta, tx, card_y + 37.0, tw, bx.ink_2);

        // Extra instructions label + multi-line Faceplate input box
        f.label(
            cv,
            t.stamp,
            "EXTRA INSTRUCTIONS (OPTIONAL)",
            x + layout::PAD,
            174.0,
            g.ink_2,
        );

        let field = self.launch_field_rect();
        fp::tile(cv, fp::bounds(field.x, field.y, field.w, field.h), parts::field_tone());
        let pad = layout::PAD_LG;
        let right_reserve = if launch.notes.is_empty() { 0.0 } else { 32.0 };
        let inner_w = field.w - 2.0 * pad - right_reserve;
        let clip = cv.clip();
        cv.set_clip(clip.intersect(fp::bounds(field.x + pad, field.y + 8.0, inner_w + 4.0, field.h - 16.0)));

        if launch.notes.is_empty() {
            let ph_lines = wrap_safe(
                f,
                t.body,
                "Add extra instructions for your agent… (optional)",
                inner_w,
            );
            for (i, line) in ph_lines.iter().enumerate() {
                f.label(
                    cv,
                    t.body,
                    line,
                    field.x + pad,
                    field.y + pad + i as f32 * t.body.line,
                    bx.ink_3,
                );
            }
            if launch.typing {
                cv.fill(
                    fp::bounds(field.x + pad, field.y + pad - 1.0, 1.5, t.body.line + 2.0),
                    bx.accent,
                );
            }
        } else {
            let lines = wrap_safe(f, t.body, &launch.notes, inner_w);
            let max_visible = ((field.h - 2.0 * pad) / t.body.line).floor().max(1.0) as usize;
            let start_idx = lines.len().saturating_sub(max_visible);
            let visible = &lines[start_idx..];
            for (i, line) in visible.iter().enumerate() {
                f.label(
                    cv,
                    t.body,
                    line,
                    field.x + pad,
                    field.y + pad + i as f32 * t.body.line,
                    bx.ink_1,
                );
            }
            if launch.typing {
                let last = visible.last().map_or("", String::as_str);
                let cx = field.x + pad + f.width(t.body, last).min(inner_w);
                let cy = field.y + pad + (visible.len().saturating_sub(1)) as f32 * t.body.line;
                cv.fill(fp::bounds(cx, cy - 1.0, 1.5, t.body.line + 2.0), bx.accent);
            }
        }
        cv.set_clip(clip);

        // Clear button inside top-right of input field when notes are non-empty
        if !launch.notes.is_empty() {
            let clr = self.launch_clear_rect();
            let clr_pressed = self.pressed == Some(Target::LaunchClear);
            fp::plate(
                cv,
                fp::bounds(clr.x, clr.y, clr.w, clr.h),
                if clr_pressed { parts::sunk() } else { parts::well(true) },
            );
            fp::icon(
                cv,
                "close",
                clr.x + (clr.w - 14.0) / 2.0,
                clr.y + (clr.h - 14.0) / 2.0,
                14.0,
                bx.ink_1,
            );
        }

        // Helper hint below input box when keyboard is down and space permits
        let (send_y, send_h) = self.launch_send_frame();
        if send_y - (field.y + field.h) >= 44.0 {
            let hint_lines = wrap_safe(
                f,
                t.caption,
                "Mission brief, acceptance criteria, and hints are included automatically.",
                FULL - 2.0 * layout::PAD,
            );
            for (i, line) in hint_lines.iter().enumerate() {
                f.label(
                    cv,
                    t.caption,
                    line,
                    x + layout::PAD,
                    field.y + field.h + 12.0 + i as f32 * t.caption.line,
                    g.ink_3,
                );
            }
        }

        // Pinned orange "Send to Agent" key above keyboard / bottom edge
        parts::key_moving(
            cv,
            f,
            x,
            send_y,
            FULL,
            send_h,
            "Send to Agent",
            Some("arrow-up-right"),
            Tone::Accent,
            self.pressed == Some(Target::LaunchSend),
            self.travel(&Target::LaunchSend),
        );

        if !self.typing() && !self.keyboard.moving() {
            fp::home_indicator(cv);
        } else {
            self.keyboard.draw(cv, old);
        }
    }

    // ---------------------------------------------------------------- Screen 4: Contributor Profile

    fn draw_profile(&self, cv: &mut Canvas, f: &Typography, c: &Contributor, scroll: f32) -> f32 {
        let (g, bx, t) = (fp::g(), fp::b(), fp::t());
        parts::ground(cv);

        let (top, foot) = profile_window();
        let scroll = fp::snap(scroll);
        let outer = cv.clip();
        cv.set_clip(outer.intersect(fp::bounds(0.0, top, W, foot - top)));
        let shift = cv.shift_by(-fp::px(scroll));

        let x = layout::MARGIN;
        let mut y = top + space::S4 - scroll;

        // Hero Header: large 68x68 dot-matrix avatar + @handle + display name
        let avatar_box = 68.0;
        let is_first = c.rank == 1;
        fp::tile(
            cv,
            fp::bounds(x, y, avatar_box, avatar_box),
            if is_first { bx.strong } else { bx.key },
        );
        icons::draw_avatar(
            cv,
            model::dot_avatar_bits(&c.handle),
            x + 12.0,
            y + 12.0,
            44.0,
            if is_first { bx.on_strong } else { bx.ink_1 },
        );

        let hx = x + avatar_box + 14.0;
        let hw = FULL - avatar_box - 14.0;
        let since_eyebrow = if !c.first.is_empty() {
            format!("CONTRIBUTOR · SINCE {}", c.first.to_uppercase())
        } else {
            "VIOLETOS CONTRIBUTOR".into()
        };
        parts::clip(cv, f, t.stamp, &since_eyebrow, hx, y + 4.0, hw, g.ink_2);
        parts::clip(
            cv,
            f,
            t.readout_sm,
            &format!("@{}", c.handle),
            hx,
            y + 20.0,
            hw,
            g.ink_1,
        );
        if !c.display_name.is_empty() && !c.display_name.eq_ignore_ascii_case(&c.handle) {
            parts::clip(cv, f, t.body, &c.display_name, hx, y + 48.0, hw, g.ink_2);
        } else if !c.areas.is_empty() {
            parts::clip(cv, f, t.caption, &c.areas.join(" · "), hx, y + 50.0, hw, g.ink_2);
        }
        y += avatar_box + layout::STACK_MD;

        // 3-Column Metadata Strip: RANK | POINTS | SHIPPED
        let strip_h = 66.0;
        fp::plate(cv, fp::bounds(x, y, FULL, strip_h), parts::well(false));
        let col_w = FULL / 3.0;
        let rank_val = format!("#{}", c.rank);
        let pts_val = model::format_points(c.points);
        let shipped_n = if c.pr_count > 0 {
            c.pr_count
        } else if !c.made.is_empty() {
            c.made.len() as u32
        } else {
            c.contributions
        };
        let shipped_val = model::format_points(shipped_n);
        let cols = [
            ("RANK", rank_val.as_str(), if is_first { bx.accent } else { bx.ink_1 }),
            ("POINTS", pts_val.as_str(), bx.ink_1),
            ("SHIPPED", shipped_val.as_str(), bx.ink_1),
        ];
        for (i, (label, val, ink)) in cols.iter().enumerate() {
            let cx = x + i as f32 * col_w;
            if i > 0 {
                v_hairline(cv, cx, y + 14.0, strip_h - 28.0, bx.line);
            }
            f.label_mid(cv, t.fine, label, cx + 4.0, cx + col_w - 4.0, y + 13.0, bx.ink_2);
            f.label_mid(
                cv,
                t.heading,
                &f.fit(t.heading, val, col_w - 12.0),
                cx + 4.0,
                cx + col_w - 4.0,
                y + 32.0,
                *ink,
            );
        }
        y += strip_h + layout::STACK_MD;

        // Passport Stamps badges (auto-wrapping rows)
        if !c.stamps.is_empty() {
            f.label(cv, t.stamp, "PASSPORT STAMPS", x + layout::PAD, y, g.ink_2);
            y += t.stamp.line + space::S8;

            let pad = 14.0;
            let pill_h = 28.0;
            let gap_x = 8.0;
            let gap_y = 8.0;
            let max_row_w = FULL - 2.0 * pad;
            let mut placements: Vec<(f32, f32, f32, &str)> = Vec::new();
            let mut rx = 0.0f32;
            let mut ry = 0.0f32;
            for stamp in &c.stamps {
                let pw = (f.width(t.caption, stamp) + 28.0).min(max_row_w);
                if rx > 0.0 && rx + pw > max_row_w {
                    rx = 0.0;
                    ry += pill_h + gap_y;
                }
                placements.push((rx, ry, pw, stamp.as_str()));
                rx += pw + gap_x;
            }
            let card_h = 2.0 * pad + ry + pill_h;
            fp::tile(cv, fp::bounds(x, y, FULL, card_h), bx.key);
            for (idx, (px, py, pw, label)) in placements.into_iter().enumerate() {
                let (fill, dot) = if idx == 0 {
                    (bx.accent_soft, Some(bx.accent))
                } else {
                    (bx.key_well, Some(bx.ink_2))
                };
                draw_pill(
                    cv,
                    f,
                    x + pad + px,
                    y + pad + py,
                    pw,
                    pill_h,
                    fill,
                    dot,
                    label,
                    t.caption,
                    bx.ink_1,
                );
            }
            y += card_h + layout::STACK_MD;
        }

        // Focus Areas (when present)
        if !c.areas.is_empty() {
            f.label(cv, t.stamp, "AREAS", x + layout::PAD, y, g.ink_2);
            y += t.stamp.line + space::S8;
            let joined = c.areas.join("  ·  ");
            let lines = wrap_safe(f, t.body, &joined, FULL - 2.0 * layout::PAD_LG);
            let card_h = 2.0 * 14.0 + lines.len() as f32 * t.body.line;
            fp::tile(cv, fp::bounds(x, y, FULL, card_h), bx.key);
            for (i, line) in lines.iter().enumerate() {
                f.label(
                    cv,
                    t.body,
                    line,
                    x + layout::PAD_LG,
                    y + 14.0 + i as f32 * t.body.line,
                    bx.ink_1,
                );
            }
            y += card_h + layout::STACK_MD;
        }

        // Recent Shipped list
        if !c.made.is_empty() {
            f.label(cv, t.stamp, "RECENT SHIPPED", x + layout::PAD, y, g.ink_2);
            y += t.stamp.line + space::S8;
            let text_w = FULL - 2.0 * layout::PAD_LG - 20.0;
            let wrapped: Vec<Vec<String>> = c
                .made
                .iter()
                .map(|item| wrap_safe(f, t.body, item, text_w))
                .collect();
            let item_gap = 12.0;
            let total_lines: usize = wrapped.iter().map(Vec::len).sum();
            let card_h = 2.0 * layout::PAD_LG
                + total_lines as f32 * t.body.line
                + (wrapped.len().saturating_sub(1) as f32) * item_gap;
            fp::tile(cv, fp::bounds(x, y, FULL, card_h), bx.key);
            let mut cy = y + layout::PAD_LG;
            for (idx, lines) in wrapped.iter().enumerate() {
                fp::icon(cv, "check", x + layout::PAD_LG - 2.0, cy + 2.0, 14.0, bx.active);
                for (li, line) in lines.iter().enumerate() {
                    f.label(
                        cv,
                        t.body,
                        line,
                        x + layout::PAD_LG + 20.0,
                        cy + li as f32 * t.body.line,
                        bx.ink_1,
                    );
                }
                cy += lines.len() as f32 * t.body.line;
                if idx + 1 < wrapped.len() {
                    parts::hairline(
                        cv,
                        x + layout::PAD_LG + 20.0,
                        cy + item_gap / 2.0,
                        FULL - 2.0 * layout::PAD_LG - 20.0,
                        bx,
                    );
                    cy += item_gap;
                }
            }
            y += card_h + layout::STACK_MD;
        }

        let reach = y + scroll - top;
        cv.set_shift_y(shift);
        cv.set_clip(outer);
        parts::round_window(cv, x, top, FULL, foot - top);

        // Top bar: Back key + rank readout
        parts::back_moving(
            cv,
            self.pressed == Some(Target::ProfileBack),
            self.travel(&Target::ProfileBack),
        );
        f.label_end(
            cv,
            t.stamp,
            &format!("RANK #{}", c.rank),
            W - layout::INSET,
            parts::BACK.1 + (parts::BACK.2 - t.stamp.line) / 2.0,
            g.ink_3,
        );

        fp::home_indicator(cv);
        reach
    }
}

/// Composite a sliding pane `shot` over `cv` starting at device pixel column `off`,
/// shifting the underlying view left by `interactions::push::UNDER`.
fn composite_slide(cv: &mut Canvas, shot: &Canvas, off: usize) {
    let shift = ((cv.w - off) as f32 * interactions::push::UNDER).round() as usize;
    let shade = fp::back::Shade::new(off, cv.w);
    for row in 0..cv.h.min(shot.h) {
        let (to, from) = (row * cv.w, row * shot.w);
        if shift > 0 {
            cv.px.copy_within(to + shift..to + shift + off, to);
        }
        // (9 Dec) dimmed, with the page's shadow, as iOS (fp::back::Shade): what is under is
        // drawn anew each frame, so it is shaded once
        shade.row(&mut cv.px[to..to + off]);
        cv.px[to + off..to + cv.w].copy_from_slice(&shot.px[from..from + cv.w - off]);
    }
}

// ---------------------------------------------------------------- sample data for host scenes & tests

#[cfg(any(test, target_os = "macos"))]
pub fn sample_state() -> AppState {
    use crate::model::Tier;
    let missions = vec![
        Mission {
            number: 184,
            points: Some(220),
            title: "Build a Minimal Pomodoro Timer".into(),
            category: Category::App,
            tier: Tier::Medium,
            featured: true,
            closed: false,
            summary: "Tactile 25/5 focus timer with Faceplate dot-matrix dial and haptics.".into(),
            problem: String::new(),
            goal: "Create a standalone VioletOS Faceplate Pomodoro timer app with crisp start/pause/reset controls, a dot-matrix progress ring, and gentle completion haptics.".into(),
            criteria: vec![
                "Renders cleanly in both Elfenbein Light and Dark Faceplate looks".into(),
                "Includes tactile 25m focus / 5m break presets with live countdown".into(),
                "Ships with unit tests and compiles for aarch64-unknown-linux-musl".into(),
            ],
            hints: vec![
                "Inspect apps/open/recorder/src/faceplate.rs for timer layout tokens".into(),
                "Use violet::faceplate::feel::haptic(\"commit\") on interval end".into(),
            ],
            url: "https://github.com/Immortal-Protocols/VioletOS/issues/184".into(),
            updated_at: "2026-12-05T18:00:00Z".into(),
        },
        Mission {
            number: 183,
            points: None,
            title: "Unit Converter Utility".into(),
            category: Category::App,
            tier: Tier::Small,
            featured: false,
            closed: false,
            summary: "Instant length, weight, and temperature converter with tactile keypad.".into(),
            problem: String::new(),
            goal: "Build a crisp one-handed converter app for everyday travel units.".into(),
            criteria: vec![
                "Supports Length, Weight, and Temperature modes".into(),
                "Zero external crates; pure violet Faceplate components".into(),
            ],
            hints: vec!["Check apps/open/calculator/ for Faceplate keypad ergonomics".into()],
            url: "https://github.com/Immortal-Protocols/VioletOS/issues/183".into(),
            updated_at: "2026-12-05T17:00:00Z".into(),
        },
        Mission {
            number: 182,
            points: None,
            title: "Smooth Edge-Swipe Spring Tuning".into(),
            category: Category::Os,
            tier: Tier::Medium,
            featured: false,
            closed: false,
            summary: "Match velocity projection across all built-in Faceplate detail panes.".into(),
            problem: String::new(),
            goal: "Unify left-edge back swipe projection and haptic thresholds in lib/violet so every OS pane feels identical.".into(),
            criteria: vec![
                "Shared helper in apps/lib/violet/src/faceplate/swipe.rs".into(),
                "Unit tests verify slow release returns and fast flick dismisses".into(),
            ],
            hints: vec!["See apps/lib/violet/src/faceplate/spring.rs".into()],
            url: "https://github.com/Immortal-Protocols/VioletOS/issues/182".into(),
            updated_at: "2026-12-05T16:00:00Z".into(),
        },
        Mission {
            number: 181,
            points: None,
            title: "Audit Open Runtime tmp: Manifest Boundaries".into(),
            category: Category::Security,
            tier: Tier::Boss,
            featured: false,
            closed: false,
            summary: "Verify untrusted third-party apps cannot read or spoof system /tmp sockets.".into(),
            problem: String::new(),
            goal: "Write adversarial policy tests validating that installed community apps cannot access image-only dot-tmp channels like .faceplate-send or .faceplate-open.".into(),
            criteria: vec![
                "Add regression tests in runtime/open/policy.rs".into(),
                "Verify path traversal and symlink escapes are blocked".into(),
            ],
            hints: vec!["Read runtime/open/policy.rs and manifest parser tests".into()],
            url: "https://github.com/Immortal-Protocols/VioletOS/issues/181".into(),
            updated_at: "2026-12-05T15:00:00Z".into(),
        },
        Mission {
            number: 170,
            points: None,
            title: "Native Dark Mode for Weather".into(),
            category: Category::App,
            tier: Tier::Small,
            featured: false,
            closed: true,
            summary: "Adapted forecast cards and radar dots to Elfenbein dark tokens.".into(),
            problem: String::new(),
            goal: "Ensure every surface uses fp::g() and fp::b() roles in dark mode.".into(),
            criteria: vec!["Zero hardcoded light colors remain".into()],
            hints: vec![],
            url: "https://github.com/Immortal-Protocols/VioletOS/issues/170".into(),
            updated_at: "2026-12-01T12:00:00Z".into(),
        },
    ];
    let mut started = BTreeSet::new();
    started.insert(182);

    let contributors = vec![
        Contributor {
            rank: 1,
            handle: "nskpaun".into(),
            display_name: "Nikola Paun".into(),
            points: 26176,
            contributions: 412,
            pr_count: 68,
            areas: vec!["OS".into(), "Faceplate".into(), "Kernel".into()],
            made: vec![
                "Faceplate Round 5 Elfenbein design system".into(),
                "Sentinel Open Runtime capability sandbox".into(),
                "Direct GitHub ELF Store installer".into(),
            ],
            stamps: vec!["Founder".into(), "First PR".into(), "Shipped".into(), "Core OS".into()],
            first: "2025-09".into(),
        },
        Contributor {
            rank: 2,
            handle: "wonderdawg".into(),
            display_name: "Wonderdawg".into(),
            points: 8686,
            contributions: 124,
            pr_count: 22,
            areas: vec!["Apps".into(), "Games".into(), "Audio".into()],
            made: vec![
                "Hypernova Arcade Space Shooter".into(),
                "Moon Lander physics & dot art".into(),
            ],
            stamps: vec!["First PR".into(), "Shipped".into(), "Arcade".into()],
            first: "2025-11".into(),
        },
        Contributor {
            rank: 3,
            handle: "Leanderlorenzo".into(),
            display_name: "Leander Lorenzo".into(),
            points: 630,
            contributions: 18,
            pr_count: 4,
            areas: vec!["Security".into(), "Apps".into()],
            made: vec!["Open Runtime manifest boundary audit".into()],
            stamps: vec!["First PR".into(), "Red Team".into()],
            first: "2026-02".into(),
        },
    ];

    AppState {
        missions,
        started,
        loading: false,
        error: None,
        contributors,
        board_loading: false,
        board_error: None,
        notice: None,
    }
}

// ---------------------------------------------------------------- unit tests

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Tier;
    use violet::faceplate::look::{settings_from, wear};

    fn tap_logical(face: &mut Face, x: f32, y: f32, state: &AppState) -> Option<Action> {
        let (px, py) = (fp::px(x), fp::px(y));
        let (_, _) = face.touch(TOUCH_DOWN, px, py, 1_000, state);
        let (_, action) = face.touch(TOUCH_UP, px, py, 20_000, state);
        action
    }

    #[test]
    fn top3_board_see_all_and_mission_row_navigation() {
        wear(settings_from(&[]));
        let f = Typography::load();
        let state = sample_state();
        let mut face = Face::new();
        let (top, _) = face.list_window();
        let layout = build_feed_layout("", None, &state);

        // Two-line wrapping shows full titles without ellipsis truncation
        let wrapped_lines = wrap_clamped(
            &f, fp::t().heading, "Keyboard Word-Delete & Smart Period Shortcuts",
            mission_row_text_width(false), MISSION_TITLE_LINES,
        );
        let row_heights: Vec<_> = layout.blocks.iter().filter_map(|block| match block {
            FeedBlock::MissionRow { rect, .. } => Some(rect.h),
            _ => None,
        }).collect();
        assert!(row_heights.len() > 1);
        assert!(row_heights.iter().all(|&height| height == mission_row_height()));
        assert_eq!(wrapped_lines.len(), 2);
        assert!(!wrapped_lines.last().unwrap().ends_with('…'));

        // Tap #1 contributor in Top 3 card -> opens @nskpaun profile
        let card = layout
            .blocks
            .iter()
            .find_map(|b| match b {
                FeedBlock::TopBoardCard { rect, .. } => Some(*rect),
                _ => None,
            })
            .expect("top 3 board card");
        tap_logical(&mut face, card.x + 80.0, top + card.y + TOP3_ROW_H / 2.0, &state);
        assert_eq!(face.screen(), ScreenKind::Profile("nskpaun".into()));

        // Back -> returns to Feed
        tap_logical(&mut face, parts::BACK.0 + 16.0, parts::BACK.1 + 16.0, &state);
        assert_eq!(face.screen(), ScreenKind::Feed);

        // Tap the lower-left padding of "See all" -> opens full Board pane
        let see_all = layout
            .blocks
            .iter()
            .find_map(|b| match b {
                FeedBlock::BoardHeader { see_all } => Some(*see_all),
                _ => None,
            })
            .expect("see all header");
        tap_logical(
            &mut face,
            see_all.x + space::S4,
            top + see_all.y + see_all.h - 2.0,
            &state,
        );
        assert_eq!(face.screen(), ScreenKind::Board);

        // Tap #2 contributor in full Board pane -> opens Profile over Board
        let (b_top, _) = board_window();
        tap_logical(&mut face, 180.0, b_top + BOARD_ROW_H + ROW_GAP + 30.0, &state);
        assert_eq!(face.screen(), ScreenKind::Profile("wonderdawg".into()));

        // Back from Profile -> returns to Board
        tap_logical(&mut face, parts::BACK.0 + 16.0, parts::BACK.1 + 16.0, &state);
        assert_eq!(face.screen(), ScreenKind::Board);

        // Tap "you?" slot -> dismisses Board back to Feed
        let b_layout = build_board_layout(&state);
        let you = b_layout
            .blocks
            .iter()
            .find_map(|b| match b {
                BoardBlock::YouSlot { rect } => Some(*rect),
                _ => None,
            })
            .expect("you slot");
        tap_logical(&mut face, you.x + you.w / 2.0, b_top + you.y + you.h / 2.0, &state);
        assert_eq!(face.screen(), ScreenKind::Feed);

        // Tap first mission row -> opens Detail
        let (m_num, m_rect) = layout
            .blocks
            .iter()
            .find_map(|b| match b {
                FeedBlock::MissionRow { number, rect, .. } => Some((*number, *rect)),
                _ => None,
            })
            .expect("first mission row");
        tap_logical(&mut face, m_rect.x + m_rect.w / 2.0, top + m_rect.y + m_rect.h / 2.0, &state);
        assert_eq!(face.screen(), ScreenKind::Detail(m_num));

        // Back -> returns to Feed
        tap_logical(&mut face, parts::BACK.0 + 16.0, parts::BACK.1 + 16.0, &state);
        assert_eq!(face.screen(), ScreenKind::Feed);
    }

    #[test]
    fn detail_start_mission_to_launch_typing_and_send_to_agent() {
        wear(settings_from(&[]));
        let state = sample_state();
        let mut face = Face::new();
        face.open_detail_immediate(184);

        // Tap Start Mission pinned orange key
        tap_logical(&mut face, 180.0, detail_deck_top() + 30.0, &state);
        assert_eq!(face.screen(), ScreenKind::Launch(184));
        assert!(face.typing(), "keyboard opens ready for optional notes");

        // Type extra instructions + backspace + verify
        for ch in "Add sound!".chars() {
            assert!(face.input(Key::Typed(ch)));
        }
        assert!(face.input(Key::Back));
        assert_eq!(face.notes(), "Add sound");

        // Tap Send to Agent -> emits SendToAgent with composed prompt including extra notes
        let (send_y, send_h) = face.launch_send_frame();
        let action = tap_logical(&mut face, 180.0, send_y + send_h / 2.0, &state);
        match action {
            Some(Action::SendToAgent { number, prompt }) => {
                assert_eq!(number, 184);
                assert!(prompt.contains("Minimal Pomodoro Timer"));
                assert!(prompt.contains("Add sound"));
            }
            other => panic!("expected SendToAgent, got {other:?}"),
        }
    }

    #[test]
    fn launch_clear_button_empties_notes_and_summary_dismisses_keyboard() {
        wear(settings_from(&[]));
        let state = sample_state();
        let mut face = Face::new();
        face.open_launch_immediate(184, "Use dark accent", true);
        assert_eq!(face.notes(), "Use dark accent");
        assert!(face.typing());

        let clr = face.launch_clear_rect();
        tap_logical(&mut face, clr.x + clr.w / 2.0, clr.y + clr.h / 2.0, &state);
        assert_eq!(face.notes(), "");

        // Tap summary card above field -> dismisses keyboard
        tap_logical(&mut face, 180.0, 120.0, &state);
        assert!(!face.typing());
    }

    #[test]
    fn search_button_opens_field_filters_missions_and_clears() {
        wear(settings_from(&[]));
        let state = sample_state();
        let mut face = Face::new();
        let (sx, sy, ss) = search_key_frame(None);

        // Open search
        tap_logical(&mut face, sx + ss / 2.0, sy + ss / 2.0, &state);
        assert!(face.search_open());
        assert!(face.typing());

        for ch in "#181".chars() {
            assert!(face.input(Key::Typed(ch)));
        }
        assert_eq!(face.query(), "#181");
        let layout = build_feed_layout(face.query(), None, &state);
        let matched: Vec<u64> = layout
            .blocks
            .iter()
            .filter_map(|b| match b {
                FeedBlock::MissionRow { number, .. } => Some(*number),
                _ => None,
            })
            .collect();
        assert_eq!(matched, vec![181]);

        // Clear search text via inline clear button
        tap_logical(&mut face, layout::MARGIN + FULL - 16.0, search_top(None) + 24.0, &state);
        assert_eq!(face.query(), "");

        // Close search bar via top-bar toggle
        tap_logical(&mut face, sx + ss / 2.0, sy + ss / 2.0, &state);
        assert!(!face.search_open());
        assert!(!face.typing());
    }

    #[test]
    fn category_overview_and_full_list_navigation() {
        wear(settings_from(&[]));
        let mut state = sample_state();
        let mut extra = state.missions[0].clone();
        extra.number = 99;
        state.missions.push(extra);
        let mut face = Face::new();
        let overview = build_feed_layout("", None, &state);
        for cat in [Category::App, Category::Os, Category::Security] {
            let layout = build_feed_layout("", Some(cat), &state);
            let count = |layout: &FeedLayout| layout.blocks.iter()
                .filter(|b| matches!(b, FeedBlock::MissionRow { index, .. } if state.missions[*index].category == cat)).count();
            assert_eq!(count(&overview), count(&layout).min(2));
            face.tap(Target::SeeAllCategory(cat), &state);
            assert_eq!(face.category, Some(cat));
            face.tap(Target::CategoryBack, &state);
            assert_eq!(face.category, None);
        }
    }

    #[test]
    fn offline_state_retry_button_triggers_refresh() {
        wear(settings_from(&[]));
        let state = AppState {
            missions: Vec::new(),
            loading: false,
            error: Some("No internet connection. Connect to Wi-Fi and retry.".into()),
            ..AppState::default()
        };
        let mut face = Face::new();
        let layout = build_feed_layout("", None, &state);
        let retry = layout
            .blocks
            .iter()
            .find_map(|b| match b {
                FeedBlock::OfflineCard { retry, .. } => Some(*retry),
                _ => None,
            })
            .expect("offline retry button");
        let (top, _) = face.list_window();
        let action = tap_logical(
            &mut face,
            retry.x + retry.w / 2.0,
            top + retry.y + retry.h / 2.0,
            &state,
        );
        assert_eq!(action, Some(Action::Refresh));
    }

    #[test]
    fn board_pane_left_edge_swipe_back_dismisses() {
        wear(settings_from(&[]));
        let state = sample_state();
        let mut face = Face::new();
        face.open_board_immediate();

        face.touch(TOUCH_DOWN, fp::px(6.0), fp::px(400.0), 1_000, &state);
        face.touch(TOUCH_MOVE, fp::px(140.0), fp::px(400.0), 15_000, &state);
        face.touch(TOUCH_MOVE, fp::px(240.0), fp::px(400.0), 30_000, &state);
        face.touch(TOUCH_UP, fp::px(240.0), fp::px(400.0), 40_000, &state);
        assert!(face.board.as_ref().is_some_and(|b| b.leaving));
    }

    #[test]
    fn detail_left_edge_swipe_back_dismisses_pane() {
        wear(settings_from(&[]));
        let state = sample_state();
        let mut face = Face::new();
        face.open_detail_immediate(184);

        face.touch(TOUCH_DOWN, fp::px(6.0), fp::px(400.0), 1_000, &state);
        face.touch(TOUCH_MOVE, fp::px(140.0), fp::px(400.0), 15_000, &state);
        face.touch(TOUCH_MOVE, fp::px(240.0), fp::px(400.0), 30_000, &state);
        face.touch(TOUCH_UP, fp::px(240.0), fp::px(400.0), 40_000, &state);
        assert!(face.detail.as_ref().is_some_and(|d| d.leaving));
    }

    #[test]
    fn wrap_safe_splits_long_paths_within_width() {
        wear(settings_from(&[]));
        let f = Typography::load();
        let style = fp::t().caption;
        let long = "Check apps/open/missions/src/faceplate.rs/very/long/unbroken/path_identifier_name";
        let lines = wrap_safe(&f, style, long, 180.0);
        assert!(lines.len() >= 2);
        for line in lines {
            assert!(f.width(style, &line) <= 185.0, "line overflowed: {line}");
        }
    }

    #[test]
    fn renders_500_missions_smoothly_with_viewport_culling() {
        wear(settings_from(&[]));
        let (f, old) = (Typography::load(), Fonts::load());
        let missions: Vec<Mission> = (1..=500u64)
            .map(|n| Mission {
                number: n,
                points: None,
                title: format!("Mission #{n} Build Feature"),
                category: match n % 3 {
                    0 => Category::Security,
                    1 => Category::App,
                    _ => Category::Os,
                },
                tier: Tier::Small,
                featured: n == 500,
                closed: false,
                summary: format!("Concise mission hook for issue #{n}."),
                problem: String::new(),
            goal: "Ship clean Rust code.".into(),
                criteria: vec!["Compiles cleanly".into()],
                hints: vec![],
                url: format!("https://github.com/Immortal-Protocols/VioletOS/issues/{n}"),
                updated_at: String::new(),
            })
            .collect();
        let state = AppState {
            missions,
            ..AppState::default()
        };
        let mut face = Face::new();
        let mut cv = Canvas::new(violet::W, violet::H);
        face.search_open = true;
        face.query = "mission".into();
        face.scroll = 12_000.0;
        face.draw(&mut cv, &f, &old, &state);
        assert!(face.feed_most_scroll() > 30_000.0);
    }

    fn maybe_dump_ppm(cv: &Canvas, name: &str) {
        let Ok(dir) = std::env::var("MISSIONS_DUMP_DIR") else {
            return;
        };
        let path = std::path::Path::new(&dir).join(format!("{name}.ppm"));
        let mut buf = format!("P6\n{} {}\n255\n", cv.w, cv.h).into_bytes();
        buf.reserve(cv.w * cv.h * 3);
        for &px in &cv.px {
            buf.push(((px >> 16) & 0xff) as u8);
            buf.push(((px >> 8) & 0xff) as u8);
            buf.push((px & 0xff) as u8);
        }
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::write(path, buf);
    }

    #[test]
    fn smoke_renders_all_screens_in_light_and_dark_themes() {
        let (f, old) = (Typography::load(), Fonts::load());
        let state = sample_state();

        for (name, settings) in [
            ("light", settings_from(&[])),
            ("dark", settings_from(&[("appearance", "dark")])),
        ] {
            wear(settings);
            let mut cv = Canvas::new(violet::W, violet::H);

            // 1. Streamlined Feed (Top 3 Leaderboard + grouped missions)
            let mut face = Face::new();
            face.draw(&mut cv, &f, &old, &state);
            assert!(cv.px.iter().any(|&p| p != fp::g().chassis), "{name} feed drew pixels");
            maybe_dump_ppm(&cv, &format!("missions_feed_{name}"));

            // 2. Search active
            face.open_search_immediate("timer", true);
            face.draw(&mut cv, &f, &old, &state);
            face.open_search_immediate("", false);
            face.search_open = false;

            // 3. Full Board pane
            face.open_board_immediate();
            face.draw(&mut cv, &f, &old, &state);
            if name == "light" {
                maybe_dump_ppm(&cv, "missions_board_light");
            }

            // 4. Contributor Profile
            face.open_profile_immediate("nskpaun");
            face.draw(&mut cv, &f, &old, &state);
            if name == "light" {
                maybe_dump_ppm(&cv, "missions_profile_light");
            }

            // 5. Mission Detail
            face.open_detail_immediate(184);
            face.draw(&mut cv, &f, &old, &state);
            if name == "light" {
                maybe_dump_ppm(&cv, "missions_detail_light");
            }

            // 6. Launch (Add Instructions, keyboard up & down)
            face.open_launch_immediate(184, "Use subtle haptic tick on minute change", true);
            face.draw(&mut cv, &f, &old, &state);
            if name == "light" {
                maybe_dump_ppm(&cv, "missions_launch_light");
            }
            face.open_launch_immediate(184, "", false);
            face.draw(&mut cv, &f, &old, &state);

            // 7. Offline + Retry
            let offline = AppState {
                error: Some("No network connection. Connect to Wi-Fi and try again.".into()),
                ..AppState::default()
            };
            let mut off_face = Face::new();
            off_face.draw(&mut cv, &f, &old, &offline);
        }
    }
}
