//! Faceplate Home. Grid coordinates and sizes are in the reference's 360 × 800 space.
use crate::ui::{App, State, WifiStatus};
use std::cell::RefCell;
use std::collections::HashMap;
use std::time::Instant;
use violet::faceplate::{
    self as fp,
    interactions::{edit_foot, first_run},
    tokens::{device, layout, size, space},
    Typography,
};
use violet::{Canvas, Rect};

pub const FIELD_Y: f32 = device::HANDSET.safe_top + layout::SEAM;
const RESULTS_Y: f32 = FIELD_Y + size::CONTROL_MD + layout::SEAM;

/// Is the search field always on Home (above the tiles, scrolling away with them), or does
/// it come only when Home is pulled down.
pub fn bar_always() -> bool {
    fp::look().is("searchBar", "always")
}

/// Where Home's first thing begins: 4 under the band, or under the search field when it is
/// always there.
pub fn top_y() -> f32 {
    if bar_always() { RESULTS_Y } else { FIELD_Y }
}

/// Where the tiles begin: at Home's top, or under the update / build banners while they are there.
pub fn grid_y() -> f32 {
    top_y() + crate::update_card::room() + crate::mac_offer::room() + crate::build::room()
}
const WIDTH: f32 = device::HANDSET.width;
const DECK: f32 = WIDTH - 2.0 * layout::MARGIN;
const STEP: f32 = (DECK + layout::SEAM) / layout::COLS_COMPACT;
/// (9 Dec, the owner: "redesign the top bar to search stuff with the suggested apps, cleaner and in our
/// style"; faceplate 735a42b os/looks.css `.os-sgroup`, `.os-sugg`, `.os-srow`, `.os-saskkey`) search in
/// Studio: 20 under the 52 field the group's line (14/20, 44 % ink), 12 under it (its margin 8 and the
/// page's gap 4) one card of four applications (picture over name) or the rows that match (64 high, 4
/// apart), and the agent's black key 20 under them (the gap 4 and its margin 16; 63 high, corner 19).
/// (9 Dec, measured in the page: the card 144 to 260, 18 8 14 in; each application a key 80 by 84, 4 in,
/// its picture's box 44 high with the 32 picture in its middle, the name 10 under the box)
const S_LABEL_Y: f32 = FIELD_Y + 52.0 + 20.0;
const S_BODY_Y: f32 = S_LABEL_Y + 32.0;
const S_CARD_H: f32 = 116.0;
/// An application in the card: its key's top in the card, its height, its picture's and its name's tops
/// in the key.
const S_APP_TOP: f32 = 18.0;
const S_APP_H: f32 = 84.0;
const S_APP_PICTURE: f32 = 10.0;
const S_APP_NAME: f32 = 58.0;
const S_ROW_H: f32 = 64.0;
const S_ROWS: usize = 5;
const S_KEY_H: f32 = 63.0;
pub const ASK: usize = usize::MAX - 7;
pub const SEARCH: usize = usize::MAX - 6;
/// The quiet key at the field's right end that empties it (search stays open).
pub const CLEAR: usize = usize::MAX - 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum TileSize {
    Full,
    Half,
    Quarter,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cell {
    pub column: usize,
    pub row: usize,
    pub width: usize,
    pub height: usize,
}

impl TileSize {
    /// Columns of four and rows of one module (os/shell.js `SIZE`).
    pub fn modules(self) -> (usize, usize) {
        match self {
            TileSize::Full => (4, 2),
            TileSize::Half => (2, 2),
            TileSize::Quarter => (2, 1),
        }
    }
}

impl Cell {
    /// Where the tile stands with Home scrolled by `scroll`: its place at rest moved up by the
    /// whole device pixels of the scroll. (Rounded together, `round(2y − 2s)`, a tie rounded
    /// another way than `2y − round(2s)` and a whole row of tiles stood a pixel off the rows
    /// moved into place beside it: diag-perf perf-3.)
    pub fn rect(self, scroll: f32) -> Rect {
        self.rest().offset(0, -fp::px(scroll))
    }

    /// Where the tile stands with Home at rest.
    pub fn rest(self) -> Rect {
        fp::bounds(
            layout::MARGIN + self.column as f32 * STEP,
            grid_y() + self.row as f32 * STEP,
            self.width as f32 * STEP - layout::SEAM,
            self.height as f32 * STEP - layout::SEAM,
        )
    }
}

/// A scroll on the nearest whole device pixel: Home is always drawn at one, so everything on
/// it moves by whole device pixels together and a strip drawn as it scrolls is the picture
/// Home drawn whole would be (diag-perf perf-3).
pub fn snap(scroll: f32) -> f32 {
    (scroll * fp::SCALE).round() / fp::SCALE
}

/// `scroll` between 0 and `max` on a whole device pixel (never past `max`).
pub fn snap_within(scroll: f32, max: f32) -> f32 {
    let max = max.max(0.0);
    let s = snap(scroll.clamp(0.0, max));
    if s > max { (max * fp::SCALE).floor() / fp::SCALE } else { s }
}

fn free(used: &[[Option<usize>; 4]], tile: Cell) -> bool {
    (tile.row..tile.row + tile.height).all(|r| {
        used.get(r).is_none_or(|row| {
            row[tile.column..tile.column + tile.width]
                .iter()
                .all(Option::is_none)
        })
    })
}

fn take(used: &mut Vec<[Option<usize>; 4]>, tile: Cell, i: usize) {
    used.resize(used.len().max(tile.row + tile.height), [None; 4]);
    for row in &mut used[tile.row..tile.row + tile.height] {
        row[tile.column..tile.column + tile.width].fill(Some(i));
    }
}

/// The phone's own Home at first (the owner, 3 December): five tiles the full width, spread
/// down the page, and of the others seven in ten half the width and two rows high, the rest a
/// quarter (in pairs, so the rows close). The design's (one full, a few halves) stays on the
/// Mac, where its scenes are drawn. A tile the owner has sized keeps its size.
#[allow(dead_code)]
pub fn phone_size(_i: usize, _n: usize) -> TileSize {
    TileSize::Half
}

/// All Home app tiles default to the middle `Half` (2×2) size.
#[allow(dead_code)]
pub fn default_size(_i: usize, _n: usize) -> TileSize {
    TileSize::Half
}

/// All Home app tiles stay at the middle `Half` (2×2) size regardless of legacy size entries.
pub fn size_of(_app: &App, _i: usize, _n: usize, _sizes: &HashMap<String, TileSize>) -> TileSize {
    TileSize::Half
}

/// Pack tiles into the 4-column bento grid (or `4×1` index rows when `index == true`).
/// Every non-index tile stays at the middle `Half` (`2×2`) size, with no widening on odd counts.
pub fn pack(apps: &[App], sizes: &HashMap<String, TileSize>, index: bool) -> Vec<Cell> {
    let mut used = Vec::new();
    let mut cells = Vec::with_capacity(apps.len());
    for (i, app) in apps.iter().enumerate() {
        if index {
            cells.push(Cell {
                column: 0,
                row: i,
                width: 4,
                height: 1,
            });
            continue;
        }
        let (width, height) = size_of(app, i, apps.len(), sizes).modules();
        let tile = (0..)
            .find_map(|row| {
                (0..=4 - width)
                    .step_by(2)
                    .map(|column| Cell {
                        row,
                        column,
                        width,
                        height,
                    })
                    .find(|&t| free(&used, t))
            })
            .unwrap();
        take(&mut used, tile, i);
        cells.push(tile);
    }
    cells
}

pub fn field() -> Rect {
    if fp::studio::on() {
        // (9 Dec, Studio: os/looks.css `.os-searchbar`, owner-keyboard) one field 336 × 52, radius
        // 23, the round black microphone key inside its right end
        return fp::bounds(layout::MARGIN, FIELD_Y, DECK, STUDIO_FIELD_H);
    }
    fp::bounds(
        layout::MARGIN,
        FIELD_Y,
        DECK - size::CONTROL_MD - layout::SEAM,
        size::CONTROL_MD,
    )
}

pub fn mic() -> Rect {
    if fp::studio::on() {
        // (9 Dec, the owner: "for the search function I want to remove the dictate icon up top") no
        // microphone key in Studio's field: nowhere to touch
        return Rect::new(0, 0, 0, 0);
    }
    fp::bounds(
        WIDTH - layout::MARGIN - size::CONTROL_MD,
        FIELD_Y,
        size::CONTROL_MD,
        size::CONTROL_MD,
    )
}

/// Studio's search field: its height, its corner, the microphone key's side, where its words
/// begin, and its clear key (a grey disc 22 across at the right end of the words).
const STUDIO_FIELD_H: f32 = 52.0;
const STUDIO_FIELD_R: f32 = 23.0;
const STUDIO_MIC: f32 = 44.0;
const STUDIO_WORDS_X: f32 = 62.0;
const STUDIO_CLEAR: (f32, f32) = (322.0, 11.0); // (9 Dec: where the microphone was, its centre 26 from the field's end)
/// The applications search offers before anything is typed, after the ones used last
/// (os/shell.js `CORE`).
const CORE: [&str; 15] = ["music", "recorder", "calculator", "compass", "notes", "maps", "arcade", "chess", "meld", "health", "pixels", "missions", "myviolet", "store", "settings"];

/// Cached rasterized static tile sprite (frame == 0, unpressed, no live motion).
struct CachedTile {
    key: TileKey,
    canvas: Canvas,
}

#[derive(Clone, PartialEq, Eq)]
struct TileKey {
    look_id: usize,
    name: String,
    picture: String,
    label: String,
    dims: (usize, usize),
    w: i32,
    h: i32,
    lead: bool,
    running: bool,
    new_install: bool,
    index: bool,
    bare: bool,
}

#[derive(Default)]
#[derive(Clone, PartialEq, Eq)]
struct SetupKey {
    look_id: usize,
    setup: crate::ui::Setup,
    joining: bool,
    pressed: bool,
    ring_frame: i64,
    name: String,
}

#[derive(Default)]
struct TileCache {
    look_id: usize,
    names_gen: u64,
    names: HashMap<String, String>,
    entries: HashMap<String, CachedTile>,
    setup: Option<(SetupKey, Canvas)>,
}

impl TileCache {
    fn sync_names(&mut self) {
        let gen = crate::edit::names_gen();
        if self.names_gen != gen {
            self.names_gen = crate::edit::snapshot_names(&mut self.names);
        }
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.setup = None;
    }
}

/// True when `/apps/{name}` is in `running`, without heap-allocating `format!("/apps/{name}")`.
#[inline]
fn has_running_app(running: &std::collections::HashSet<String>, name: &str) -> bool {
    if running.is_empty() {
        return false;
    }
    running.iter().any(|p| p.strip_prefix("/apps/") == Some(name))
}

pub struct Home {
    pub fonts: Typography,
    pub cells: Vec<Cell>,
    pub layout: crate::edit::Layout,
    pub editing: bool,
    /// Draw edit mode without each tile's own movement (tremble.rs turns them afterwards).
    pub still: bool,
    pub lifted: Option<(String, i32, i32)>,
    pub index: bool,
    pub scroll: f32,
    pub searching: bool,
    pub query: String,
    pub keyboard: violet::keyboard::Keyboard,
    pub motion_ms: f64,
    /// Draw Home without its search field: the pull-down moves the field as a layer of its own.
    pub bar_hidden: bool,
    /// Draw search's field without its caret: the picture a pull moves (the field is focused
    /// only once search has come to rest open; a caret riding a moving field, diag-look look-6).
    pub no_caret: bool,
    /// Draw Home without any pressed highlight (used by pull.rs without cloning `State`).
    pub unpressed: bool,
    /// Tiles whose application makes or hears sound move with it (by the application's name).
    pub live: HashMap<String, fp::Live>,
    /// A tile on its way into the bin: not drawn in its place (its movement is drawn apart).
    pub gone: Option<String>,
    /// The tiles drawn apart in edit mode, over the others (the one carried, and any still
    /// coming down where they belong: carry.rs): not part of edit mode's still picture, nor of
    /// a glide.
    pub apart: Vec<String>,
    /// The key at the foot of edit mode: its bin and its lid (foot.rs).
    pub foot: crate::foot::Foot,
    /// Each tile's place in the tremble, by name, kept for as long as Home is edited: a tile
    /// that changes its place or size trembles on as it did (os.css: `--i` stays with the cell).
    pub phases: Vec<String>,
    /// (9 Dec) When the build on Home appeared (`motion_ms`): its picture draws itself from there.
    pub build_began: f64,
    /// (9 Dec) How the agent's key moves (key.rs `Motion`): told what the agent does and each
    /// press; drawn as it stands at the frame's time.
    pub key_motion: crate::key::Motion,
    tile_cache: RefCell<TileCache>,
}

impl Home {
    pub fn new() -> Self {
        Self {
            fonts: Typography::load(),
            cells: Vec::new(),
            layout: crate::edit::Layout::load(),
            editing: false,
            still: false,
            lifted: None,
            index: false,
            scroll: 0.0,
            searching: false,
            query: String::new(),
            keyboard: violet::keyboard::Keyboard::with_action("search"),
            motion_ms: 0.0,
            bar_hidden: false,
            no_caret: false,
            unpressed: false,
            live: HashMap::new(),
            gone: None,
            apart: Vec::new(),
            foot: Default::default(),
            phases: Vec::new(),
            build_began: 0.0,
            key_motion: Default::default(),
            tile_cache: RefCell::new(TileCache::default()),
        }
    }

    /// Drop cached static tile bitmaps (e.g. under memory pressure).
    pub fn clear_tile_cache(&self) {
        self.tile_cache.borrow_mut().clear();
    }

    /// The place in the tremble of every tile of `apps`, in their order.
    pub fn phases_of(&mut self, apps: &[App]) -> Vec<usize> {
        apps.iter()
            .map(|a| match self.phases.iter().position(|n| *n == a.name) {
                Some(k) => k,
                None => {
                    self.phases.push(a.name.clone());
                    self.phases.len() - 1
                }
            })
            .collect()
    }

    /// Where every tile stands now, on the glass, by name.
    pub fn rects(&self, apps: &[App]) -> HashMap<String, Rect> {
        apps.iter()
            .zip(&self.cells)
            .map(|(a, c)| (a.name.clone(), c.rect(self.scroll)))
            .collect()
    }

    pub fn cell(&self, i: usize) -> Option<Cell> {
        self.cells.get(i).copied()
    }

    #[allow(dead_code)]
    pub fn arrange(&mut self, apps: &[App]) {
        self.layout.normalize_sizes();
        self.cells = pack(apps, &self.layout.sizes, self.index);
        self.scroll = snap_within(self.scroll, self.max_scroll());
    }

    pub fn arrange_for(&mut self, apps: &[App], state: &State) {
        self.layout.normalize_sizes();
        self.cells = pack(apps, &self.layout.sizes, self.index);
        self.scroll = snap_within(self.scroll, self.max_scroll_for(state));
    }

    /// Card sizing is locked to `TileSize::Half`.
    #[allow(dead_code)]
    pub fn next_size(&self, _i: usize) -> TileSize {
        TileSize::Half
    }

    /// Card sizing is locked to `TileSize::Half`; any resize request normalizes sizes to `Half`
    /// without reordering tiles.
    #[allow(dead_code)]
    pub fn resize_in_place(&mut self, apps: &[App], id: &str, _next: TileSize) {
        self.layout.normalize_sizes();
        if apps.iter().any(|a| a.name == id) {
            self.layout.sizes.insert(id.to_string(), TileSize::Half);
        }
    }

    /// Corner resize is disabled while card sizes are locked to `Half`.
    #[allow(dead_code)]
    pub fn size_key(&self, _i: usize) -> Option<Rect> {
        None
    }
    pub fn done() -> Rect {
        let w = 1.5 * (STEP - layout::SEAM);
        fp::bounds(
            (WIDTH - w) / 2.,
            device::HANDSET.height - device::HANDSET.safe_bottom - space::S8 - size::CONTROL_MD,
            w,
            size::CONTROL_MD,
        )
    }
    /// Home's foot (Rounds 21 and 22): the tiles run to the bottom edge of the glass, with no
    /// strip and no soft edge there; at the end the last row rests `safe-bottom + 16` above the
    /// edge (os.css: the tiles' `safe-bottom + 8` and the display's 8 under them), 28 on the
    /// handset.
    pub fn foot() -> f32 {
        device::HANDSET.safe_bottom + space::S8 + space::S8
    }

    pub fn max_scroll(&self) -> f32 {
        self.max_scroll_extra(crate::key::room(), 0.0)
    }

    pub fn max_scroll_for(&self, state: &State) -> f32 {
        if !self.searching && !self.editing && state.setup_shown() {
            // Setup footer replaces the agent's key while visible; do not double-count `key::room()`.
            self.max_scroll_extra(0.0, Self::setup_clearance())
        } else {
            self.max_scroll_extra(crate::key::room(), 0.0)
        }
    }

    fn max_scroll_extra(&self, key_room: f32, extra: f32) -> f32 {
        let rows = self
            .cells
            .iter()
            .map(|t| t.row + t.height)
            .max()
            .unwrap_or(0);
        (grid_y() + STEP * rows as f32 - layout::SEAM + Self::foot() + Self::room() + key_room + extra - device::HANDSET.height)
            .max(0.0)
    }

    /// Logical vertical room added below the bento grid while the onboarding card is up (in
    /// Studio `firstRun.room`: Home keeps 104 free under its last tile).
    pub fn setup_clearance() -> f32 {
        if fp::studio::on() { first_run::ROOM } else { 178.0 }
    }

    /// (9 Dec, faceplate e5e53c9 `firstRun`, os/looks.css `.os-setup`) In Studio the first run
    /// stands at Home's foot as every foot does: no card; from the top of its 16 of fade (the
    /// tiles go into the page there) to the bottom of the glass: 16 of padding, the line 14/20,
    /// 12, the key 63 high, 24 under it.
    const SETUP_KEY_H: f32 = 63.0;
    const SETUP_UNDER: f32 = 12.0; // (9 Dec, interactions.foot: 12 under, as at its sides)
    const SETUP_GAP: f32 = 12.0;
    pub const SETUP_FADE: f32 = 16.0;

    /// Onboarding card bounds at the foot of Home (Faceplate logical grid -> px); in Studio the
    /// whole foot (its fade, the line and the key).
    pub fn setup_card_rect() -> Rect {
        if fp::studio::on() {
            let top = device::HANDSET.height - Self::SETUP_UNDER - Self::SETUP_KEY_H - Self::SETUP_GAP - 20.0 - Self::SETUP_FADE;
            return fp::bounds(0.0, top, WIDTH, device::HANDSET.height - top);
        }
        let w = WIDTH - 2.0 * layout::MARGIN;
        let h = 154.0;
        let y = device::HANDSET.height - 16.0 - h;
        fp::bounds(layout::MARGIN, y, w, h)
    }

    /// Accent button inside the onboarding card; in Studio the black key at the foot (Home's
    /// padding from each side, 63 high, 24 over the bottom of the glass).
    pub fn setup_button_rect() -> Rect {
        if fp::studio::on() {
            let pad = layout::MARGIN;
            return fp::bounds(pad, device::HANDSET.height - Self::SETUP_UNDER - Self::SETUP_KEY_H, WIDTH - 2.0 * pad, Self::SETUP_KEY_H);
        }
        let card = Self::setup_card_rect();
        let pad = layout::PAD_LG;
        let btn_h = 48.0;
        let x = card.x0 as f32 / fp::SCALE + pad;
        let w = card.width() as f32 / fp::SCALE - 2.0 * pad;
        let y = card.y1 as f32 / fp::SCALE - pad - btn_h;
        fp::bounds(x, y, w, btn_h)
    }

    pub fn hit_with(&self, state: &State, x: i32, y: i32) -> Option<usize> {
        // (9 Dec) the agent's key over Home's foot: the bar's microphone, the key
        if let Some(l) = self.key_layout(state) {
            if l.mic_rect().is_some_and(|r| r.contains(x, y)) {
                return Some(crate::ui::AGENT_MIC);
            }
            if l.key_rect().contains(x, y) {
                return Some(crate::ui::AGENT_KEY);
            }
        }
        if !self.searching
            && !self.editing
            && !self.foot.shown()
            && state.setup_shown()
            && Self::setup_card_rect().contains(x, y)
        {
            // (in Studio only the key: the plain page round it takes the touch, as the foot's
            // own box does, and nothing under it)
            if fp::studio::on() && !Self::setup_button_rect().contains(x, y) {
                return None;
            }
            return Some(crate::ui::SETUP);
        }
        self.hit(&state.apps, x, y)
    }

    /// Room given at Home's foot for the pictures of the top edge (`VIOLET_HOME_ROOM`, logical;
    /// none on the phone): the reference's pictures of a scrolled Home give the grid 500 at its
    /// foot (tools/export-handoff.mjs `paddingBottom`) so that it can be scrolled by 96 or 215.
    fn room() -> f32 {
        static ROOM: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
        *ROOM.get_or_init(|| std::env::var("VIOLET_HOME_ROOM").ok().and_then(|v| v.parse().ok()).unwrap_or(0.0))
    }

    fn results(&self, apps: &[App]) -> Vec<usize> {
        let query = self.query.trim().to_lowercase();
        if query.is_empty() && fp::studio::on() {
            // (os/shell.js: the four used last, then the system's own in its order)
            let alias = |n: &str| match n { "locomo" => "music", "faceplate-notes" => "notes", "violet-repos" => "store", o => o }.to_string();
            let rank = |a: &App| {
                let n = alias(&a.name);
                match self.layout.recent.iter().position(|r| alias(r) == n) {
                    Some(k) => k,
                    None => 100 + CORE.iter().position(|c| *c == n).unwrap_or(100),
                }
            };
            let mut all: Vec<usize> = (0..apps.len()).filter(|&i| !apps[i].name.starts_with(crate::edit::SUGGEST)).collect();
            all.sort_by_key(|&i| (rank(&apps[i]), i));
            all.truncate(4);
            return all;
        }
        let mut hits: Vec<_> = apps
            .iter()
            .enumerate()
            .filter_map(|(i, app)| {
                let name = crate::edit::renamed(&app.name).unwrap_or_else(|| crate::ui::display_label(app).to_string()).to_lowercase();
                name.find(&query).map(|pos| (pos, i))
            })
            .collect();
        hits.sort();
        hits.into_iter()
            .take(if query.is_empty() { 4 } else if fp::studio::on() { S_ROWS } else { 8 })
            .map(|(_, i)| i)
            .collect()
    }

    /// Where result `row` stands: in Studio a column of the card (nothing written) or a row.
    fn result_at(&self, row: usize) -> Rect {
        if fp::studio::on() {
            return if self.query.trim().is_empty() {
                fp::bounds(layout::MARGIN + 8.0 + row as f32 * (DECK - 16.0) / 4.0, S_BODY_Y + S_APP_TOP, (DECK - 16.0) / 4.0, S_APP_H)
            } else {
                fp::bounds(layout::MARGIN, S_BODY_Y + row as f32 * (S_ROW_H + 4.0), DECK, S_ROW_H)
            };
        }
        Self::result_rect(row)
    }

    fn result_rect(row: usize) -> Rect {
        fp::bounds(
            layout::MARGIN + (row % 4) as f32 * STEP,
            RESULTS_Y + (row / 4) as f32 * STEP,
            STEP - layout::SEAM,
            STEP - layout::SEAM,
        )
    }

    pub fn hit(&self, apps: &[App], x: i32, y: i32) -> Option<usize> {
        // the field: where it stands in search, or above the tiles when it is always there
        let bar = if self.searching { Some(0) } else if bar_always() && !self.editing { Some(-fp::px(self.scroll)) } else { None };
        if let Some(dy) = bar {
            let f = field().offset(0, dy);
            // the clear key: a square the field's height at its right end, shown with text
            if fp::studio::on() {
                if mic().offset(0, dy).contains(x, y) {
                    return Some(crate::ui::MIC);
                }
                let c = fp::px(STUDIO_CLEAR.0);
                if !self.query.is_empty() && f.contains(x, y) && (c - fp::px(22.0)..f.x1).contains(&x) {
                    return Some(CLEAR);
                }
            } else if !self.query.is_empty() && f.contains(x, y) && x >= f.x1 - fp::px(size::CONTROL_MD) {
                return Some(CLEAR);
            }
            if f.contains(x, y) {
                return Some(SEARCH);
            }
            if mic().offset(0, dy).contains(x, y) {
                return Some(crate::ui::MIC);
            }
        }
        if y < fp::px(FIELD_Y) {
            return None;
        }
        if self.searching {
            if y >= violet::keyboard::TOP {
                return None;
            }
            let results = self.results(apps);
            if !self.query.trim().is_empty() && self.ask(results.len()).contains(x, y) {
                return Some(ASK);
            }
            return results
                .into_iter()
                .enumerate()
                .find_map(|(row, i)| self.result_at(row).contains(x, y).then_some(i));
        }
        // Compact Studio update card right under the header (not in edit mode)
        if !self.editing && self.update_rect().is_some_and(|r| r.contains(x, y)) {
            return Some(crate::ui::UPDATE);
        }
        // Personal "From your Mac" staged offer card right below update_card (not in edit mode)
        if !self.editing {
            if let Some(r) = self.mac_offer_rect() {
                if crate::mac_offer::dismiss_rect(r).contains(x, y) {
                    return Some(crate::ui::MAC_OFFER_DISMISS);
                }
                if r.contains(x, y) {
                    return Some(crate::ui::MAC_OFFER);
                }
            }
        }
        // (9 Dec) the build on Home, first (not in edit mode, where only the tiles are moved)
        if !self.editing && self.build_rect().is_some_and(|r| r.contains(x, y)) {
            return Some(crate::ui::BUILD);
        }
        self.cells
            .iter()
            .enumerate()
            .position(|(i, t)| t.rect(self.scroll).contains(x, y) && apps.get(i).is_none_or(|a| self.gone.as_deref() != Some(a.name.as_str())))
    }

    /// (9 Dec) Whether the agent's key stands at Home's foot (key.rs): the look has one, and
    /// Home is at rest (not searching, not in edit mode, no key Done at the foot, no first-run
    /// card there).
    pub fn key_stands(&self, state: &State) -> bool {
        crate::key::form().is_some() && !self.searching && !self.editing && !self.still && !self.foot.shown() && !state.setup_shown()
    }

    /// The agent's key as it stands now, saying what the agent does.
    pub fn key_layout(&self, state: &State) -> Option<crate::key::Layout> {
        let form = crate::key::form().filter(|_| self.key_stands(state))?;
        Some(crate::key::layout(form, &crate::key::doing(state, std::time::Instant::now()), &self.fonts))
    }

    /// The key over what is drawn in `canvas` within its clip (its fade blended over it once):
    /// after something drew over Home's foot by itself (a tile pressed or landing there).
    pub fn draw_agent_key(&self, canvas: &mut Canvas, state: &State) {
        if let Some(l) = self.key_layout(state) {
            // (a press shows as the key's pulse, key.rs `Motion::press`, told by main.rs)
            let doing = crate::key::doing(state, std::time::Instant::now());
            crate::key::draw(canvas, &self.fonts, &l, &doing, &self.key_motion, violet::frame::time(), self.motion_ms / 1000.0);
        }
    }

    /// (9 Dec) Where the agent's key is drawn while it moves (its width, words, line or pulse):
    /// the rows it stands in, across the screen, with room for its pulse.
    pub fn key_moving(&self, state: &State) -> Option<Rect> {
        let l = self.key_layout(state)?;
        if !self.key_motion.moving(violet::frame::time()) {
            return None;
        }
        let (_, y, _, h) = l.key;
        Some(fp::bounds(0.0, y - 14.0, crate::key::SCREEN_W, h + 28.0).intersect(crate::key::area()))
    }

    /// Where the key's ring shows another frame than it did at `before` (ms): every
    /// `key::RING_EVERY` while it moves (not with reduced motion: it stands then).
    pub fn changed_key(&self, state: &State, before: f64) -> Option<Rect> {
        let l = self.key_layout(state)?;
        if fp::look().settings.is("reduce", "on") || (before / crate::key::RING_EVERY).floor() == (self.motion_ms / crate::key::RING_EVERY).floor() {
            return None;
        }
        Some(l.ring_rect())
    }

    /// Compact Studio update card box on the glass, while it is there (update_card.rs).
    pub fn update_rect(&self) -> Option<Rect> {
        crate::update_card::shown().then(|| crate::update_card::rest(top_y()).offset(0, -fp::px(self.scroll)))
    }

    /// Where the update card's squiggly icon shows another boil frame than it did at `before` (ms).
    pub fn changed_update(&self, state: &State, before: f64) -> Option<Rect> {
        state.update.as_ref()?;
        let r = self.update_rect()?;
        if crate::update_card::frame(before) == crate::update_card::frame(self.motion_ms) {
            return None;
        }
        let area = crate::update_card::icon_area(r).intersect(r).intersect(Rect::new(0, 0, violet::W as i32, violet::H as i32));
        (!area.is_empty()).then_some(area)
    }

    /// (9 Dec) The build on Home's box on the glass, while it is there (build.rs).
    /// Personal "From your Mac" staged offer card right below `update_card` (`mac_offer.rs`).
    pub fn mac_offer_rect(&self) -> Option<Rect> {
        crate::mac_offer::shown().then(|| crate::mac_offer::rest(top_y() + crate::update_card::room()).offset(0, -fp::px(self.scroll)))
    }

    pub fn build_rect(&self) -> Option<Rect> {
        crate::build::shown().then(|| crate::build::rest(top_y() + crate::update_card::room() + crate::mac_offer::room()).offset(0, -fp::px(self.scroll)))
    }

    /// Where the build on Home's picture shows another frame than it did at `before` (ms).
    pub fn changed_build(&self, state: &State, before: f64) -> Option<Rect> {
        let b = state.build.as_ref()?;
        let r = self.build_rect()?;
        if crate::build::frame(b, before - self.build_began) == crate::build::frame(b, self.motion_ms - self.build_began) {
            return None;
        }
        let area = crate::build::picture_area(r).intersect(r).intersect(Rect::new(0, 0, violet::W as i32, violet::H as i32));
        (!area.is_empty()).then_some(area)
    }

    #[inline]
    fn is_pressed(&self, state: &State, id: usize) -> bool {
        !self.unpressed && state.pressed == Some(id)
    }

    pub fn draw(
        &self,
        canvas: &mut Canvas,
        legacy_fonts: &violet::Fonts,
        state: &State,
        clip: Rect,
    ) {
        let previous = canvas.clip();
        canvas.set_clip(previous.intersect(clip));
        canvas.fill(canvas.clip(), fp::g().chassis);
        let top_of_tiles = FIELD_Y;
        let look = fp::look();
        let (ground, boxes) = (&look.ground, &look.boxes);
        // the tiles scroll up to the top of the glass, under the status band and the soft edge
        // (Round 22); the results of a search stay under the field
        let visible = canvas.clip().intersect(Rect::new(
            0,
            if self.searching { fp::px(top_of_tiles) } else { 0 },
            violet::W as i32,
            violet::H as i32,
        ));
        canvas.set_clip(visible);
        if self.searching && fp::studio::on() {
            self.draw_studio_found(canvas, state, visible);
            self.keyboard.draw_grey(canvas, legacy_fonts);
        } else if self.searching {
            for (row, i) in self.results(&state.apps).into_iter().enumerate() {
                let r = Self::result_rect(row);
                if !r.touches(visible) {
                    continue;
                }
                let pressed = self.is_pressed(state, i);
                fp::tile(canvas, r, if pressed { boxes.key_pressed } else { boxes.key });
                let top = r.y0 as f32 / fp::SCALE;
                let center = (r.x0 + r.x1) as f32 / (2.0 * fp::SCALE);
                let title = crate::ui::display_label(&state.apps[i]);
                let height = r.height() as f32 / fp::SCALE;
                crate::tile::draw_picture(
                    canvas,
                    title,
                    picture(&state.apps[i].name),
                    0,
                    center - size::ICON_LG / 2.0,
                    top + (height - size::ICON_LG - layout::PAD_LG) / 2.0,
                    size::ICON_LG,
                    (fp::Hold::Centre, fp::Hold::Grid),
                    if pressed { boxes.ink_1 } else { boxes.ink_2 },
                    None,
                );
                canvas.set_clip(visible.intersect(r.inset(fp::px(layout::SEAM))));
                self.fonts.label(
                    canvas,
                    fp::t().fine,
                    title,
                    center - self.fonts.width(fp::t().fine, title) / 2.0,
                    top + height - space::S8 - fp::t().fine.line,
                    boxes.ink_2,
                );
                canvas.set_clip(visible);
            }
            if !self.query.trim().is_empty() {
                let rect = self.ask(self.results(&state.apps).len());
                let y = rect.y0 as f32 / fp::SCALE;
                // one bar like the tiles above it, a light grey: the agent's mark, the words, what was typed
                let asked = self.is_pressed(state, ASK);
                fp::tile(canvas, rect, if asked { boxes.level_soft } else if look.settings.dressed() { boxes.key_pressed } else { boxes.level });
                let left = layout::MARGIN + layout::PAD_LG;
                let mid = y + size::CONTROL_LG / 2.0;
                for (i, h) in [6., 12., 16., 9., 4.].iter().enumerate() {
                    canvas.round_rect(
                        fp::bounds(left + (layout::SEAM_TIGHT + space::S2) * i as f32, mid - h / 2., space::S2, *h),
                        fp::SCALE,
                        boxes.accent,
                    )
                }
                let words = "Ask Violet";
                let text_x = left + 5.0 * space::S2 + 4.0 * layout::SEAM_TIGHT + space::S12;
                let text_top = mid - fp::t().label.line / 2.0;
                self.fonts.label(canvas, fp::t().label, words, text_x, text_top, boxes.ink_2);
                canvas.set_clip(visible.intersect(rect.inset(fp::px(layout::PAD_LG))));
                self.fonts.label(
                    canvas,
                    fp::t().label,
                    &self.query,
                    text_x + self.fonts.width(fp::t().label, &format!("{words} ")),
                    text_top,
                    boxes.ink_1,
                );
                canvas.set_clip(visible);
            }
            self.keyboard.draw_grey(canvas, legacy_fonts);
        } else {
            let lifted = self
                .lifted
                .as_ref()
                .and_then(|(id, _, _)| state.apps.iter().position(|a| a.name == *id));
            // Compact Studio update card right under the header, scrolling with the tiles
            if let (Some(u), Some(r)) = (&state.update, self.update_rect()) {
                if r.touches(visible) {
                    crate::update_card::draw(canvas, &self.fonts, u, r, visible, self.is_pressed(state, crate::ui::UPDATE), self.motion_ms,
                        state.mac_offer.as_ref().and_then(crate::mac_offer::Offer::update_waits));
                    canvas.set_clip(visible);
                }
            }
            // Personal "From your Mac" staged offer card right below update_card
            if let (Some(o), Some(r)) = (&state.mac_offer, self.mac_offer_rect()) {
                if r.touches(visible) {
                    crate::mac_offer::draw(
                        canvas,
                        &self.fonts,
                        o,
                        r,
                        visible,
                        self.is_pressed(state, crate::ui::MAC_OFFER),
                        self.is_pressed(state, crate::ui::MAC_OFFER_DISMISS),
                    );
                    canvas.set_clip(visible);
                }
            }
            // (9 Dec) the build on Home, first, scrolling with the tiles
            if let (Some(b), Some(r)) = (&state.build, self.build_rect()) {
                if r.touches(visible) {
                    crate::build::draw(canvas, &self.fonts, b, r, visible, self.is_pressed(state, crate::ui::BUILD), self.motion_ms - self.build_began);
                    canvas.set_clip(visible);
                }
            }
            for i in (0..self.cells.len())
                .filter(|i| Some(*i) != lifted)
                .chain(lifted)
            {
                // (a tile going into the bin is drawn by the bin's own movement, not here; nor,
                // in edit mode's still picture, one drawn apart over it)
                if self.gone.as_deref() == Some(state.apps[i].name.as_str())
                    || (self.still && self.is_apart(&state.apps[i].name))
                {
                    continue;
                }
                let cell = self.cells[i];
                let mut r = cell.rect(self.scroll);
                // (edit mode's tremble is tremble.rs's, every frame, over the still picture: a
                // whole drawing of Home stands the tiles straight)
                if lifted == Some(i) {
                    let (_, x, y) = self.lifted.as_ref().unwrap();
                    r = r.offset(x - r.x0, y - r.y0);
                }
                if !r.touches(visible) {
                    continue;
                }
                self.draw_tile_cached(canvas, state, i, r, cell, visible, 1.0);
            }
        }
        canvas.set_clip(previous.intersect(clip));
        self.draw_own_status(canvas, state);
        // (9 Dec) the agent's key over Home's foot, under the field, the key Done and the sheet
        self.draw_agent_key(canvas, state);
        canvas.set_clip(previous.intersect(clip));
        // the field with the agent's key: in search, or above the tiles when it is always there
        let bar_at = if self.searching {
            Some(0)
        } else if bar_always() && !self.bar_hidden {
            Some(-fp::px(self.scroll))
        } else {
            None
        };
        if let Some(dy) = bar_at {
            let field = field().offset(0, dy);
            let top = field.y0 as f32 / fp::SCALE;
            canvas.set_clip(previous.intersect(clip).intersect(Rect::new(0, if self.searching { fp::px(device::HANDSET.safe_top) } else { 0 }, violet::W as i32, violet::H as i32)));
            if fp::studio::on() {
                self.draw_studio_field(canvas, state, field, dy);
                canvas.set_clip(previous.intersect(clip));
                if !self.still && (self.editing || self.foot.shown()) {
                    self.draw_done(canvas);
                } else if !self.still && !self.searching && !self.editing && state.setup_shown() {
                    self.draw_setup(canvas, state);
                }
                if let Some(sheet) = &state.offer_sheet {
                    sheet.draw(canvas, &self.fonts);
                }
                if let Some(sheet) = &state.sheet {
                    crate::sheet::draw_sheet(canvas, &self.fonts, sheet, sheet.bar(std::time::Instant::now()));
                }
                canvas.set_clip(previous);
                return;
            }
            // Home's field in the tiles' own tone (the owner, 3 December: "search bar should
            // have same colour as the widgets"; round 23's key-field stays for the fields set
            // among other boxes in the applications)
            fp::plate(canvas, field, field_fill());
            let placeholder = self.query.is_empty();
            let dim = if self.editing { 0.35 } else { 1.0 };
            self.fonts.label(
                canvas,
                fp::t().label,
                if placeholder { "Search or ask" } else { &self.query },
                layout::MARGIN + space::S16,
                top + (size::CONTROL_MD - fp::t().label.line) / 2.0,
                // (round 24: the words that say what is searched are the third ink)
                violet::mix(boxes.key, if placeholder { boxes.ink_3 } else { boxes.ink_1 }, dim),
            );
            if !placeholder {
                // the key that clears the field, always in its box (round 24): a square of 32
                // in the well's tone, 8 from the field's right, top and bottom edges; pressed,
                // a step deeper
                let key = fp::bounds(field.x1 as f32 / fp::SCALE - space::S8 - size::CONTROL_SM, top + space::S8, size::CONTROL_SM, size::CONTROL_SM);
                // (a well on the field, which is a box: the boxes' well; os/input.js variant "well",
                // pressed `line-strong`)
                let well = fp::parts::well(true);
                let deeper = violet::mix(field_fill(), ground.line_strong, (ground.line_strong >> 24) as f32 / 255.);
                fp::plate(canvas, key, if self.is_pressed(state, CLEAR) { deeper } else { well });
                fp::icon(canvas, "close", key.x0 as f32 / fp::SCALE + (size::CONTROL_SM - size::ICON_XS) / 2.0, top + (size::CONTROL_MD - size::ICON_XS) / 2.0, size::ICON_XS, boxes.ink_1);
            }
            if self.searching && !self.no_caret {
                canvas.fill(self.caret().offset(0, dy), boxes.accent);
            }
            let mic = mic().offset(0, dy);
            // the accent key, lit and grained as the look has it (round 25 `accentKey`)
            fp::parts::key_plate(canvas, mic, fp::parts::Tone::Accent, self.is_pressed(state, crate::ui::MIC));
            fp::icon(
                canvas,
                "mic",
                WIDTH - layout::MARGIN - (size::CONTROL_MD + size::ICON_SM) / 2.0,
                top + (size::CONTROL_MD - size::ICON_SM) / 2.0,
                size::ICON_SM,
                boxes.on_accent,
            );
            canvas.set_clip(previous.intersect(clip));
        }
        if !self.still && (self.editing || self.foot.shown()) {
            self.draw_done(canvas);
        } else if !self.still && !self.searching && !self.editing && state.setup_shown() {
            self.draw_setup(canvas, state);
        }
        if let Some(sheet) = &state.offer_sheet {
            sheet.draw(canvas, &self.fonts);
        }
        if let Some(sheet) = &state.sheet {
            crate::sheet::draw_sheet(canvas, &self.fonts, sheet, sheet.bar(std::time::Instant::now()));
        }
        canvas.set_clip(previous);
    }

    /// Home's own status at the top (the time, the wifi, the charge): on the Mac only. On the
    /// handset the system's band prints them over Home's own rows (and over a pull's frames,
    /// which lay it here too on the Mac, as the band does on the phone).
    pub fn draw_own_status(&self, canvas: &mut Canvas, state: &State) {
        let own_status = cfg!(target_os = "macos");
        if let (true, Some(time)) = (own_status, &state.now) {
            self.fonts.label(
                canvas,
                fp::t().caption,
                &format!("{}:{:02}", time.hour, time.minute),
                layout::INSET,
                space::S8,
                fp::g().ink_1,
            );
        }
        if own_status && state.wifi == WifiStatus::Connected {
            fp::icon(
                canvas,
                "wifi",
                WIDTH - layout::INSET - 2.0 * size::ICON_XS - space::S8,
                space::S8,
                size::ICON_XS,
                fp::g().ink_1,
            );
        }
        if own_status && state.battery >= 0 {
            fp::icon(
                canvas,
                "battery",
                WIDTH - layout::INSET - size::ICON_XS,
                space::S8,
                size::ICON_XS,
                fp::g().ink_1,
            );
        }
    }

    /// One tile, its box at `r` and its inside laid out for `cell` (a row or a tile, its type):
    /// in its place, carried, or on its way to another place or size in edit mode (glide.rs),
    /// where the box changes its real width and height and its name and picture stay in their
    /// corners. `key_scale`: the size key's own size (it starts larger when it is touched).
    #[allow(clippy::too_many_arguments)]
    pub fn draw_tile(&self, canvas: &mut Canvas, state: &State, i: usize, r: Rect, cell: Cell, visible: Rect, key_scale: f32) {
        self.tile_in(canvas, state, i, r, cell, visible, key_scale, self.is_pressed(state, i), true)
    }

    /// Draw tile `i` in `Home::draw` using a cached static sprite when unpressed and at frame 0.
    #[allow(clippy::too_many_arguments)]
    fn draw_tile_cached(&self, canvas: &mut Canvas, state: &State, i: usize, r: Rect, cell: Cell, visible: Rect, key_scale: f32) {
        let pressed = self.is_pressed(state, i);
        let app = &state.apps[i];
        let bar = cell.height == 1;
        let running = has_running_app(&state.running, &app.name);
        let name = picture(&app.name);
        let frame = if bar && !marked(name) {
            0
        } else {
            fp::film_frame(name, self.motion_ms - 60.0 * i as f64, running)
        };
        let live = self.live.get(&app.name);
        if pressed || frame != 0 || live.is_some() || canvas.shift_y() != 0 || r.width() <= 0 || r.height() <= 0 {
            self.tile_in(canvas, state, i, r, cell, visible, key_scale, pressed, true);
            return;
        }
        let look = fp::look();
        let look_id = look as *const fp::Look as usize;
        let lead = i == 0 && look.is("tones", "lead") && !self.index;
        let new_install = self.layout.new_apps.contains(&app.name) && !self.editing;
        let bare = bar && self.editing && !self.index;
        let (rw, rh) = (r.width(), r.height());
        let dst = r.intersect(visible).intersect(canvas.clip());
        if dst.is_empty() {
            return;
        }
        {
            let mut cache = self.tile_cache.borrow_mut();
            if cache.look_id != look_id {
                cache.look_id = look_id;
                cache.clear();
            }
            cache.sync_names();
            let label = cache
                .names
                .get(&app.name)
                .map(|s| s.as_str())
                .unwrap_or_else(|| crate::ui::display_label(app));
            let hit = cache.entries.get(&app.name).is_some_and(|e| {
                e.key.look_id == look_id
                    && e.key.picture == name
                    && e.key.label == label
                    && e.key.dims == (cell.width, cell.height)
                    && e.key.w == rw
                    && e.key.h == rh
                    && e.key.lead == lead
                    && e.key.running == running
                    && e.key.new_install == new_install
                    && e.key.index == self.index
                    && e.key.bare == bare
            });
            if !hit {
                let mut sprite = Canvas::new(rw as usize, rh as usize);
                let local = sprite.bounds();
                sprite.fill(local, look.ground.chassis);
                let face = crate::tile::Face {
                    label,
                    picture: name,
                    frame: 0,
                    live: None,
                    pressed: false,
                    lead,
                    running,
                    new_install,
                    index: self.index,
                    bare,
                };
                crate::tile::draw_moved(&mut sprite, &self.fonts, local, (cell.width, cell.height), &face, local, false);
                let key = TileKey {
                    look_id,
                    name: app.name.clone(),
                    picture: name.to_string(),
                    label: label.to_string(),
                    dims: (cell.width, cell.height),
                    w: rw,
                    h: rh,
                    lead,
                    running,
                    new_install,
                    index: self.index,
                    bare,
                };
                if cache.entries.len() >= 32 {
                    cache.entries.clear();
                }
                cache.entries.insert(app.name.clone(), CachedTile { key, canvas: sprite });
            }
            let sprite = &cache.entries[&app.name].canvas;
            let (sx0, sy0, len) = ((dst.x0 - r.x0) as usize, (dst.y0 - r.y0) as usize, dst.width() as usize);
            for yy in dst.y0..dst.y1 {
                let s = (sy0 + (yy - dst.y0) as usize) * sprite.w + sx0;
                let d = yy as usize * canvas.w + dst.x0 as usize;
                violet::canvas::copy_u32(&mut canvas.px[d..d + len], &sprite.px[s..s + len]);
            }
        }
    }

    /// The tile in its full box, in its pressed tones or not (press.rs draws it smaller).
    #[allow(clippy::too_many_arguments)]
    pub fn draw_tile_with(&self, canvas: &mut Canvas, state: &State, i: usize, r: Rect, cell: Cell, visible: Rect, pressed: bool) {
        self.tile_in(canvas, state, i, r, cell, visible, 1.0, pressed, false)
    }

    #[allow(clippy::too_many_arguments)]
    fn tile_in(&self, canvas: &mut Canvas, state: &State, i: usize, r: Rect, cell: Cell, visible: Rect, _key_scale: f32, pressed: bool, shrink: bool) {
        let look = fp::look();
        let ground = &look.ground;
        let app = &state.apps[i];
        let bar = cell.height == 1;
        let running = has_running_app(&state.running, &app.name);
        let name = picture(&app.name);
        // the box, the name, the lamp and the picture are the tile's own (tile.rs, which the
        // Arcade draws its tiles with too)
        // (a name its owner gave it, from the hold menu's Rename)
        let renamed = crate::edit::renamed(&app.name);
        let face = crate::tile::Face {
            label: renamed.as_deref().unwrap_or_else(|| crate::ui::display_label(app)),
            picture: name,
            frame: fp::film_frame(name, self.motion_ms - 60.0 * i as f64, running),
            live: self.live.get(&app.name),
            pressed,
            // the first tile may lead: the black of a strong key, with light print
            lead: i == 0 && look.is("tones", "lead") && !self.index,
            running,
            new_install: self.layout.new_apps.contains(&app.name) && !self.editing,
            index: self.index,
            bare: bar && self.editing && !self.index,
        };
        if pressed && shrink && !self.editing && r.width() > 0 && r.height() > 0 {
            // pressed, the whole tile is smaller about its middle (the press spring's rest,
            // press.rs), its box in the pressed tones
            let mut sprite = Canvas::new(r.width() as usize, r.height() as usize);
            let local = sprite.bounds();
            sprite.fill(local, ground.chassis);
            crate::tile::draw_moved(&mut sprite, &self.fonts, local, (cell.width, cell.height), &face, local, false);
            let clip = visible.intersect(canvas.clip());
            crate::land::scaled_in(canvas, &sprite, r, crate::press::rest(r), ground.chassis, clip);
            canvas.set_clip(visible);
        } else {
            crate::tile::draw_moved(canvas, &self.fonts, r, (cell.width, cell.height), &face, visible, false);
        }
    }

    /// The key at the foot as it stands now: its frame (logical x, y, width, height). It says
    /// "Done" alone (faceplate e5e53c9: no bin, no "Delete"; a tile is taken off with its own
    /// key, and one carried onto the foot is only carried).
    fn foot_frame(&self, _now: Instant) -> FootFrame {
        let word = edit_foot::REST;
        let h = size::CONTROL_MD;
        // .os-done: at least one module and a half wide, 32 of padding either side
        let w = (1.5 * (STEP - layout::SEAM)).max(2.0 * space::S32 + self.fonts.width(fp::t().label, word));
        let x = (WIDTH - w) / 2.0;
        let base = Self::done();
        // (it comes up from its height and 32 below its place, os.css `.os-done`)
        let y = base.y0 as f32 / fp::SCALE + self.foot.rise() * (h + space::S32);
        let word_left = WIDTH / 2.0 - self.fonts.width(fp::t().label, word) / 2.0;
        FootFrame { x, y, w, h, word, word_left }
    }

    /// First-run onboarding card at the foot of Home (Faceplate tokens: Elfenbein/dark/etc.).
    pub fn draw_setup(&self, canvas: &mut Canvas, state: &State) {
        let look = fp::look();
        let (ground, boxes) = (&look.ground, &look.boxes);
        let card = Self::setup_card_rect();
        let btn = Self::setup_button_rect();
        let pressed = self.is_pressed(state, crate::ui::SETUP);
        if fp::studio::on() {
            if state.setup != crate::ui::Setup::Ready {
                self.draw_studio_setup(canvas, state, pressed);
            }
            return;
        }

        // Soft 16 pt top fade matching the active theme's `ground.chassis`, then solid backdrop
        // behind the setup card so scrolling tiles never cut abruptly against the card edge.
        let clip = canvas.clip();
        let fade_top = card.y0 - fp::px(Self::SETUP_FADE);
        let span = (card.y0 - fade_top).max(1) as f32;
        for y in fade_top.max(clip.y0)..card.y0.min(clip.y1) {
            let t = ((y - fade_top) as f32 + 0.5) / span;
            let w = (t * t * (3.0 - 2.0 * t) * 256.0).round() as u32;
            if w >= 256 {
                canvas.fill(Rect::new(clip.x0, y, clip.x1, y + 1), ground.chassis);
            } else if w > 0 {
                canvas.blend_span_weight(y, clip.x0, clip.x1, ground.chassis, w);
            }
        }
        let scrim = Rect::new(0, card.y0, violet::W as i32, violet::H as i32).intersect(clip);
        if !scrim.is_empty() {
            canvas.fill(scrim, ground.chassis);
        }
        fp::tile(canvas, card, boxes.key);
        // Subtle 1-unit hairline frame so the card separates crisply on every Faceplate theme.
        let x = card.x0 as f32 / fp::SCALE;
        let y = card.y0 as f32 / fp::SCALE;
        let w = card.width() as f32 / fp::SCALE;
        let pad = layout::PAD_LG;

        let (eyebrow, heading, detail, action, icon_name) = match state.setup {
            crate::ui::Setup::Wifi if state.wifi == crate::ui::WifiStatus::Loading => (
                "STEP 1 OF 2 · WI-FI",
                "Connecting to Wi-Fi...",
                "Tap to pick a different network",
                "Wi-Fi settings",
                "wifi",
            ),
            crate::ui::Setup::Wifi => (
                "STEP 1 OF 2 · WI-FI",
                "Connect to Wi-Fi",
                "Join a network to get online and pair",
                "Connect Wi-Fi",
                "wifi",
            ),
            crate::ui::Setup::Pair => (
                "STEP 2 OF 2 · PAIR MAC",
                "Pair your Mac",
                "Open Violet Agent on Mac and scan the code",
                "Pair Agent",
                "link",
            ),
            crate::ui::Setup::Ready => return,
        };
        // Left icon well inside the card header.
        let well_sz = 40.0;
        let well = fp::bounds(x + pad, y + pad + 4.0, well_sz, well_sz);
        fp::plate(canvas, well, fp::parts::well(true));
        fp::icon(
            canvas,
            icon_name,
            x + pad + (well_sz - size::ICON_MD) / 2.0,
            y + pad + 4.0 + (well_sz - size::ICON_MD) / 2.0,
            size::ICON_MD,
            boxes.accent,
        );

        let text_x = x + pad + well_sz + space::S12;
        let max_text_w = (x + w - pad) - text_x;
        let _ = max_text_w;
        self.fonts.label(canvas, fp::t().fine, eyebrow, text_x, y + pad, boxes.ink_3);
        self.fonts.label(canvas, fp::t().label, heading, text_x, y + pad + fp::t().fine.line + 3.0, boxes.ink_1);
        self.fonts.label(
            canvas,
            fp::t().fine,
            detail,
            text_x,
            y + pad + fp::t().fine.line + fp::t().label.line + 6.0,
            boxes.ink_2,
        );

        // Full-width Faceplate Accent CTA key.
        fp::parts::key_plate(canvas, btn, fp::parts::Tone::Accent, pressed);
        let btn_cx = (btn.x0 + btn.x1) as f32 / (2.0 * fp::SCALE);
        let btn_cy = (btn.y0 + btn.y1) as f32 / (2.0 * fp::SCALE);
        let label_w = self.fonts.width(fp::t().label, action);
        let gap = 6.0;
        let icon_s = size::ICON_XS;
        let start_x = btn_cx - (label_w + gap + icon_s) / 2.0;
        self.fonts.label(
            canvas,
            fp::t().label,
            action,
            start_x,
            btn_cy - fp::t().label.line / 2.0,
            boxes.on_accent,
        );
        fp::icon(
            canvas,
            "chevron-right",
            start_x + label_w + gap,
            btn_cy - icon_s / 2.0,
            icon_s,
            boxes.on_accent,
        );
    }

    /// (9 Dec, faceplate e5e53c9 `firstRun`, os/shell.js `setupFoot`, os/looks.css `.os-setup`)
    /// The first run in Studio, at Home's foot as every foot is: no card; the tiles go into the
    /// page over 16, then the plain page; one line centred in the soft ink, 12 over the key
    /// (where you are of the two steps); the key, black, 63 high, 19 round, Home's padding from
    /// each side and 24 over the bottom: the Wi-Fi picture and "Connect to Wi-Fi"; while it
    /// joins, grey, the ring turning and the network's name; then a QR picture and "Pair with
    /// your Mac". Its touch is the whole key.
    fn draw_studio_setup(&self, canvas: &mut Canvas, state: &State, pressed: bool) {
        use fp::studio as st;
        let foot = Self::setup_card_rect();
        let key = Self::setup_button_rect();
        let joining = Self::setup_joining(state);
        let name = if state.wifi_name.is_empty() { "Wi-Fi" } else { state.wifi_name.as_str() };
        let (line, word) = match state.setup {
            crate::ui::Setup::Pair => (first_run::lines::PAIR, first_run::keys::PAIR),
            _ if joining => (first_run::lines::JOINING, name),
            _ => (first_run::lines::WIFI, first_run::keys::WIFI),
        };
        // the page: from nothing to whole over the first 16, whole under that
        let clip = canvas.clip();
        let solid = foot.y0 + fp::px(Self::SETUP_FADE);
        let span = (solid - foot.y0).max(1) as f32;
        for y in foot.y0.max(clip.y0)..solid.min(clip.y1) {
            let a = ((((y - foot.y0) as f32 + 0.5) / span) * 255.0).round() as u8;
            canvas.blend_span8(y, clip.x0, clip.x1, st::GROUND, a);
        }
        let dst_solid = Rect::new(0, solid, violet::W as i32, foot.y1).intersect(clip);
        if dst_solid.is_empty() {
            return;
        }
        let reduce = fp::look().settings.is("reduce", "on");
        let ring_frame = if joining && !reduce {
            (self.motion_ms / crate::key::RING_EVERY).floor() as i64
        } else {
            0
        };
        let setup_key = SetupKey {
            look_id: fp::look() as *const fp::Look as usize,
            setup: state.setup,
            joining,
            pressed,
            ring_frame,
            name: name.to_string(),
        };
        let mut cache = self.tile_cache.borrow_mut();
        let hit = cache.setup.as_ref().is_some_and(|(k, _)| *k == setup_key);
        if !hit {
            let sh = (foot.y1 - solid) as usize;
            let mut sprite = Canvas::new(violet::W, sh);
            sprite.fill(sprite.bounds(), st::GROUND);
            let local_key = key.offset(0, -solid);
            let (kx, ky) = (local_key.x0 as f32 / fp::SCALE, local_key.y0 as f32 / fp::SCALE);
            let (kw, kh) = (local_key.width() as f32 / fp::SCALE, local_key.height() as f32 / fp::SCALE);
            // the line: 14/20, black at 56 %, centred, 12 over the key
            let small = fp::Style { size: 14.0, line: 20.0, tracking_em: -0.112 / 14.0, ..st::text_style() };
            let lw = self.fonts.width(small, line);
            self.fonts.label(&mut sprite, small, line, half_px((WIDTH - lw) / 2.0), ky - Self::SETUP_GAP - small.line, st::SOFT);
            // the key
            let (fill, ink) = match (joining, pressed) {
                (true, false) => (st::TILE, st::INK),
                (true, true) => (st::PRESSED, st::INK),
                (false, false) => (st::KEY, st::ON_KEY),
                (false, true) => (st::KEY_PRESSED, st::ON_KEY),
            };
            // (9 Dec, item 52; the owner: "some of the buttons at the bottom don't have consistent rounded
            // corners") every key at a foot has the key's corner, 19 (interactions.foot.keyCorner), not
            // the row's 23
            sprite.round_rect(local_key, st::KEY_RADIUS * fp::SCALE, fill);
            let words = fp::Style { size: 15.0, line: 20.0, tracking_em: -0.112 / 15.0, ..st::text_style() };
            let tw = self.fonts.width(words, word);
            let mark = if joining { 24.0 } else { 20.0 };
            let left = half_px(kx + (kw - tw - mark - 10.0) / 2.0);
            let top = ky + (kh - mark) / 2.0;
            if joining {
                let (cx, cy) = (left + mark / 2.0, top + mark / 2.0);
                let previous = sprite.clip();
                sprite.set_clip(previous.intersect(fp::bounds(left, top, mark, mark)));
                if reduce {
                    fp::ring::Ring::settled(fp::ring::POINTS, fp::ring::Mode::Load, 0.0).draw(&mut sprite, cx, cy, mark, st::INK);
                } else {
                    fp::ring::draw(&mut sprite, cx, cy, mark, fp::ring::Mode::Load, self.motion_ms / 1000.0, st::INK);
                }
                sprite.set_clip(previous);
            } else if state.setup == crate::ui::Setup::Pair {
                qr_mark(&mut sprite, left, top, mark, ink);
            } else {
                wifi_mark(&mut sprite, left, top, mark, ink);
            }
            self.fonts.label(&mut sprite, words, word, left + mark + 10.0, ky + (kh - words.line) / 2.0, ink);
            cache.setup = Some((setup_key, sprite));
        }
        let sprite = &cache.setup.as_ref().unwrap().1;
        if dst_solid.x0 == 0 && dst_solid.x1 == violet::W as i32 && canvas.w == violet::W {
            let sy = (dst_solid.y0 - solid) as usize * violet::W;
            let ey = (dst_solid.y1 - solid) as usize * violet::W;
            let dy = dst_solid.y0 as usize * violet::W;
            let len = ey - sy;
            violet::canvas::copy_u32(&mut canvas.px[dy..dy + len], &sprite.px[sy..ey]);
        } else {
            let len = dst_solid.width() as usize;
            let x0 = dst_solid.x0 as usize;
            for yy in dst_solid.y0..dst_solid.y1 {
                let s = (yy - solid) as usize * violet::W + x0;
                let d = yy as usize * canvas.w + x0;
                violet::canvas::copy_u32(&mut canvas.px[d..d + len], &sprite.px[s..s + len]);
            }
        }
    }

    /// The first run waits for the network the radio joins (the key turns its ring).
    pub fn setup_joining(state: &State) -> bool {
        state.setup == crate::ui::Setup::Wifi && state.wifi_joining
    }

    /// (9 Dec) Where the first run's ring shows another frame than it did at `before` (ms):
    /// while it joins, in Studio, at the ring's pace.
    pub fn changed_setup(&self, state: &State, before: f64) -> Option<Rect> {
        if !fp::studio::on() || self.searching || self.editing || self.foot.shown() || !state.setup_shown() || !Self::setup_joining(state) {
            return None;
        }
        if fp::look().settings.is("reduce", "on") || (before / crate::key::RING_EVERY).floor() == (self.motion_ms / crate::key::RING_EVERY).floor() {
            return None;
        }
        Some(Self::setup_button_rect())
    }

    /// Edit mode's key at the foot, over the tiles (interactions.editFoot): "Done". It does not
    /// tremble.
    pub fn draw_done(&self, canvas: &mut Canvas) {
        let ground = &fp::look().ground;
        let f = self.foot_frame(Instant::now());
        if f.y >= device::HANDSET.height {
            return;
        }
        fp::plate(canvas, fp::bounds(f.x, f.y, f.w, f.h), ground.strong);
        let label = fp::t().label;
        self.fonts.label(canvas, label, f.word, f.word_left, f.y + (f.h - label.line) / 2.0, ground.on_strong);
    }

    /// Where the key at the foot can be drawn, at its largest (for a frame of the bin alone).
    pub fn foot_area() -> Rect {
        let key = Self::done();
        let grow = fp::px(size::CONTROL_MD * (edit_foot::OVER - 1.0)) + 2;
        Rect::new(0, key.y0 - grow, violet::W as i32, (key.y1 + grow).min(violet::H as i32))
    }

    /// Where the key at the foot can be while it comes up or goes down: from the top of its
    /// largest to the foot of the glass.
    pub fn foot_sweep() -> Rect {
        let r = Self::foot_area();
        Rect::new(0, r.y0, violet::W as i32, violet::H as i32)
    }

    /// Studio's field (owner-keyboard): the grey field, a magnifier, the words (the name grey
    /// before anything is typed), the clear disc with something typed, the round black key.
    fn draw_studio_field(&self, canvas: &mut Canvas, state: &State, field: Rect, dy: i32) {
        use fp::studio as st;
        let top = field.y0 as f32 / fp::SCALE;
        canvas.round_rect(field, STUDIO_FIELD_R * fp::SCALE, st::TILE);
        // the magnifier: a ring 5 across its line, 1.5 wide, and its handle down to the right
        let (cx, cy) = (41.75 * fp::SCALE, (top + 24.75) * fp::SCALE);
        let ink = 0xFF3C3C3C;
        canvas.ring(cx, cy, 5.0 * fp::SCALE, 1.5 * fp::SCALE, ink);
        let k = 5.0 * std::f32::consts::FRAC_1_SQRT_2 * fp::SCALE;
        canvas.line(cx + k, cy + k, cx + k + 4.2 * fp::SCALE, cy + k + 4.2 * fp::SCALE, 1.5 * fp::SCALE, ink);
        let placeholder = self.query.is_empty();
        let style = st::text_style();
        let words_top = top + (STUDIO_FIELD_H - style.line) / 2.0;
        let was = canvas.clip();
        canvas.set_clip(was.intersect(fp::bounds(STUDIO_WORDS_X, top, STUDIO_CLEAR.0 - 14.0 - STUDIO_WORDS_X, STUDIO_FIELD_H).offset(0, 0)));
        let (words_x, _) = self.studio_search_positions();
        self.fonts.label(canvas, style, if placeholder { "Search or ask" } else { &self.query }, words_x, words_top, if placeholder { st::TILE_INK } else { st::INK });
        canvas.set_clip(was);
        if !placeholder {
            let (x, r) = STUDIO_CLEAR;
            let pressed = self.is_pressed(state, CLEAR);
            let (ccx, ccy) = (x * fp::SCALE, (top + STUDIO_FIELD_H / 2.0) * fp::SCALE);
            canvas.circle(ccx, ccy, r * fp::SCALE, if pressed { 0xFF8C8C8C } else { 0xFFA8A8A8 });
            let a = 3.5 * fp::SCALE;
            canvas.line(ccx - a, ccy - a, ccx + a, ccy + a, 1.5 * fp::SCALE, 0xFFFFFFFF);
            canvas.line(ccx + a, ccy - a, ccx - a, ccy + a, 1.5 * fp::SCALE, 0xFFFFFFFF);
        }
        if self.searching && !self.no_caret {
            canvas.fill(self.caret().offset(0, dy), st::INK);
        }
    }

    // Keep the insertion point clear of the placeholder and scroll long queries past the magnifier.
    fn studio_search_positions(&self) -> (f32, f32) {
        if self.query.is_empty() {
            return (STUDIO_WORDS_X, STUDIO_WORDS_X - 4.0);
        }
        let end = STUDIO_WORDS_X + self.fonts.width(fp::studio::text_style(), &self.query) + 1.0;
        let scroll = (end - (STUDIO_CLEAR.0 - 17.0)).max(0.0);
        (STUDIO_WORDS_X - scroll, end - scroll)
    }

    pub fn caret(&self) -> Rect {
        if fp::studio::on() {
            let top = field().y0 as f32 / fp::SCALE;
            let style = fp::studio::text_style();
            let (_, x) = self.studio_search_positions();
            return fp::bounds(x, top + (STUDIO_FIELD_H - style.line) / 2.0, 2.0, style.line);
        }
        let top = field().y0 as f32 / fp::SCALE;
        let x = layout::MARGIN + space::S16 + if self.query.is_empty() { 0.0 } else { self.fonts.width(fp::t().label, &self.query) };
        fp::bounds(x, top + (size::CONTROL_MD - fp::t().label.line) / 2.0 - 1.0, 1.5, fp::t().label.line + 2.0)
    }

    /// The caret alone, laid over search's field as Home draws it (a pull that came to rest
    /// open: its last frame is search without the caret). Returns where it was drawn.
    pub fn draw_caret(&self, canvas: &mut Canvas) -> Rect {
        let r = self.caret();
        canvas.fill(r, if fp::studio::on() { fp::studio::INK } else { fp::look().boxes.accent });
        r
    }

    /// Search's page in Studio (faceplate 735a42b): Suggested and the card of four, or the rows that
    /// match and the agent's black key.
    fn draw_studio_found(&self, canvas: &mut Canvas, state: &State, visible: Rect) {
        const TILE: u32 = 0xFFF0F0F0;
        const PRESSED: u32 = 0xFFE4E4E4;
        const INK: u32 = 0xFF000000;
        const FAINT: u32 = 0xFF8F8F8F; // rgb(0 0 0 / .44) on white
        const CHEVRON: u32 = 0xFFADADAD; // rgb(0 0 0 / .32) on #F0F0F0
        let body = fp::Style { mono: false, size: 14.0, line: 20.0, weight: 400, tracking_em: 0.0, uppercase: false };
        let results = self.results(&state.apps);
        let written = !self.query.trim().is_empty();
        let label = if !written { "Suggested".to_string() } else if results.is_empty() { "No application is called that".to_string() } else { "Applications".to_string() };
        self.fonts.label(canvas, body, &label, layout::MARGIN + 20.0, S_LABEL_Y, FAINT);
        if written && !results.is_empty() {
            let n = results.len().to_string();
            self.fonts.label(canvas, body, &n, WIDTH - layout::MARGIN - 20.0 - self.fonts.width(body, &n), S_LABEL_Y, FAINT);
        }
        if !written {
            canvas.round_rect(fp::bounds(layout::MARGIN, S_BODY_Y, DECK, S_CARD_H), 23.0 * fp::SCALE, TILE);
        }
        for (row, i) in results.iter().copied().enumerate() {
            let r = self.result_at(row);
            if !r.touches(visible) {
                continue;
            }
            let pressed = state.pressed == Some(i);
            let title = crate::edit::renamed(&state.apps[i].name).unwrap_or_else(|| crate::ui::display_label(&state.apps[i]).to_string());
            let (x, y, w) = (r.x0 as f32 / fp::SCALE, r.y0 as f32 / fp::SCALE, r.width() as f32 / fp::SCALE);
            if !written {
                if pressed {
                    canvas.round_rect(r, 16.0 * fp::SCALE, PRESSED);
                }
                crate::tile::draw_picture(canvas, &title, picture(&state.apps[i].name), 0, x + (w - 32.0) / 2.0, y + S_APP_PICTURE, 32.0, (fp::Hold::Centre, fp::Hold::Grid), INK, None);
                // (9 Dec, the owner: "long names … add … at the end") one line, cut with "…"
                fp::parts::one_line_mid(canvas, &self.fonts, body, &title, x + 4.0, x + w - 4.0, y + S_APP_NAME, INK);
            } else {
                canvas.round_rect(r, 23.0 * fp::SCALE, if pressed { 0xFFE8E8E8 } else { TILE });
                crate::tile::draw_picture(canvas, &title, picture(&state.apps[i].name), 0, x + 20.0, y + (S_ROW_H - 32.0) / 2.0, 32.0, (fp::Hold::Centre, fp::Hold::Grid), INK, None);
                // (one line, cut with "…" 12 before the chevron)
                fp::parts::one_line(canvas, &self.fonts, body, &title, x + 20.0 + 32.0 + 14.0, y + (S_ROW_H - 20.0) / 2.0, w - 66.0 - 22.0 - 10.0 - 12.0, INK);
                // the chevron, 10 x 16, 22 from the right
                let (cx, cy) = (x + w - 22.0 - 10.0, y + S_ROW_H / 2.0);
                canvas.line((cx + 2.0) * fp::SCALE, (cy - 6.0) * fp::SCALE, (cx + 8.0) * fp::SCALE, cy * fp::SCALE, 1.6 * fp::SCALE, CHEVRON);
                canvas.line((cx + 8.0) * fp::SCALE, cy * fp::SCALE, (cx + 2.0) * fp::SCALE, (cy + 6.0) * fp::SCALE, 1.6 * fp::SCALE, CHEVRON);
            }
        }
        if written {
            let k = self.ask(results.len());
            let asked = state.pressed == Some(ASK);
            canvas.round_rect(k, 19.0 * fp::SCALE, if asked { 0xFF262626 } else { INK });
            let (x, y) = (k.x0 as f32 / fp::SCALE, k.y0 as f32 / fp::SCALE);
            let key_style = fp::Style { mono: false, size: 15.0, line: 20.0, weight: 400, tracking_em: 0.0, uppercase: false };
            let words = fp::parts::one_line_text(&self.fonts, key_style, &format!("Ask Violet: {}", self.query.trim()), DECK - 48.0 - 38.0);
            let tw = self.fonts.width(key_style, &words);
            let left = x + (DECK - 28.0 - 10.0 - tw) / 2.0;
            fp::ring::draw(canvas, left + 14.0, y + S_KEY_H / 2.0, 28.0, fp::ring::Mode::Hand, self.motion_ms / 1000.0, 0xFFFFFFFF);
            canvas.set_clip(visible.intersect(k.inset(fp::px(20.0))));
            self.fonts.label(canvas, key_style, &words, left + 38.0, y + (S_KEY_H - 20.0) / 2.0, 0xFFFFFFFF);
            canvas.set_clip(visible);
        }
    }

    fn ask(&self, count: usize) -> Rect {
        if fp::studio::on() {
            let top = S_BODY_Y + count as f32 * (S_ROW_H + 4.0) + 16.0;
            return fp::bounds(layout::MARGIN, top, DECK, S_KEY_H);
        }
        fp::bounds(
            layout::MARGIN,
            RESULTS_Y + count.div_ceil(4) as f32 * STEP,
            DECK,
            size::CONTROL_LG,
        )
    }
    /// (9 Dec, night) The Ask Violet key as search shows it now (device px): the agent opens out of it.
    pub fn ask_key(&self, apps: &[App]) -> Rect {
        self.ask(self.results(apps).len())
    }
    pub fn first_result(&self, apps: &[App]) -> Option<usize> {
        self.results(apps).first().copied()
    }

    pub fn changed_picture(&self, state: &State, i: usize, before: f64) -> Option<Rect> {
        let cell = self.cells.get(i)?;
        let app = &state.apps[i];
        let name = picture(&app.name);
        if cell.height == 1 && !marked(name) {
            return None;
        } // Compact pictures are still 9 × 9 glyphs (a marker set's play there too: dots.js).
        let running = state.running.contains(&app.path());
        let delay = 60.0 * i as f64;
        if fp::film_frame(name, before - delay, running)
            == fp::film_frame(name, self.motion_ms - delay, running)
        {
            return None;
        }
        self.film_area(i)
    }

    /// How long (ms) until a picture in sight shows another frame of its film than it does at
    /// `motion_ms` (what `changed_picture` asks): None when none will. Home sleeps till then
    /// (diag-perf perf-10: it woke sixty times a second to ask).
    pub fn next_film(&self, state: &State, motion_ms: f64) -> Option<f64> {
        let screen = Rect::new(0, 0, violet::W as i32, violet::H as i32);
        let mut next: Option<f64> = None;
        for (i, app) in state.apps.iter().enumerate() {
            let Some(cell) = self.cells.get(i) else { continue };
            if (cell.height == 1 && !marked(picture(&app.name))) || self.live.contains_key(&app.name) || !cell.rect(self.scroll).touches(screen) {
                continue;
            }
            let running = state.running.contains(&app.path());
            if let Some(ms) = film_next(picture(&app.name), motion_ms - 60.0 * i as f64, running) {
                next = Some(next.map_or(ms, |n: f64| n.min(ms)));
            }
        }
        // (9 Dec) the agent's key's ring, while it moves; every frame while the key itself moves
        if self.key_stands(state) && !fp::look().settings.is("reduce", "on") {
            let every = if self.key_motion.moving(violet::frame::time()) { crate::key::FRAME_EVERY } else { crate::key::RING_EVERY };
            let ms = every - motion_ms.rem_euclid(every);
            next = Some(next.map_or(ms, |n: f64| n.min(ms)));
        }
        // (9 Dec) the first run's ring while the phone joins a network
        if fp::studio::on() && state.setup_shown() && Self::setup_joining(state) && !self.searching && !self.editing && !fp::look().settings.is("reduce", "on") {
            let ms = crate::key::RING_EVERY - motion_ms.rem_euclid(crate::key::RING_EVERY);
            next = Some(next.map_or(ms, |n: f64| n.min(ms)));
        }
        // Update card's subtle squiggly boil while in sight
        if let (Some(_), Some(r)) = (&state.update, self.update_rect()) {
            if let Some(ms) = crate::update_card::next(motion_ms).filter(|_| r.touches(screen)) {
                next = Some(next.map_or(ms, |n: f64| n.min(ms)));
            }
        }
        // (9 Dec) the build on Home's picture, while it is in sight
        if let (Some(b), Some(r)) = (&state.build, self.build_rect()) {
            if let Some(ms) = crate::build::next(b, motion_ms - self.build_began).filter(|_| r.touches(screen)) {
                next = Some(next.map_or(ms, |n: f64| n.min(ms)));
            }
        }
        next
    }

    /// Where the film of tile `i` is drawn (not a row's: its picture is still).
    fn film_area(&self, i: usize) -> Option<Rect> {
        let cell = self.cells.get(i)?;
        if cell.height == 1 {
            // (a row's picture in a marker set, at its right, with the air its strokes take)
            return self.picture_rect(i);
        }
        let r = cell.rect(self.scroll);
        // the picture's box where tile.rs puts it (Studio 24 in, else PAD_LG: 9 Dec, the top of
        // Missions' flag was left out of the area in Studio, its last frame standing there), and
        // round it the air the optical move or a stroke's torn edge may take
        let (pad, side) = (fp::px(crate::tile::pad()), fp::px(picture_side(cell)));
        let air = fp::px(space::S8);
        let area = Rect::new(r.x0 + pad - air, r.y1 - pad - side - air, r.x0 + pad + side + air, r.y1 - pad + air)
            .intersect(r)
            .intersect(Rect::new(0, 0, violet::W as i32, violet::H as i32));
        (!area.is_empty()).then_some(area)
    }

    /// Where a tile's picture is drawn (with the air a swelling dot may take), for a tile
    /// that moves with a sound.
    pub fn picture_rect(&self, i: usize) -> Option<Rect> {
        let cell = self.cells.get(i)?;
        let r = cell.rect(self.scroll);
        let side = fp::px(picture_side(cell)) + 2 * fp::px(space::S4);
        let pad = fp::px(crate::tile::pad()) - fp::px(space::S4);
        let area = if cell.height == 1 {
            Rect::new(r.x1 - pad - side, r.y0, r.x1 - pad, r.y1)
        } else {
            Rect::new(r.x0 + pad, r.y1 - pad - side, r.x0 + pad + side, r.y1 - pad)
        };
        let area = area.intersect(r).intersect(Rect::new(0, 0, violet::W as i32, violet::H as i32));
        (!area.is_empty()).then_some(area)
    }

    /// Where the picture of tile `i` may show another frame than it did a moment ago: a film's
    /// (its own picture's or the art's), or one that moves with a sound; none for a still
    /// picture.
    pub fn moving_picture(&self, state: &State, i: usize) -> Option<Rect> {
        let app = state.apps.get(i)?;
        let name = picture(&app.name);
        if self.cells.get(i)?.height == 1 && !marked(name) {
            return None;
        }
        if self.live.contains_key(&app.name) {
            return self.picture_rect(i);
        }
        let film = fp::look().own_icon(name).is_some() || marked(name) || fp::art::film(&fp::picture_name(name)).is_some();
        if film { self.film_area(i) } else { None }
    }

    /// Is the tile `name` drawn apart (carried, or coming down where it belongs: carry.rs).
    pub fn is_apart(&self, name: &str) -> bool {
        self.apart.iter().any(|n| n == name)
    }

    pub fn tile_rect(&self, i: usize) -> Option<Rect> {
        if i == crate::ui::SETUP {
            return Some(Self::setup_card_rect());
        }
        if i == crate::ui::UPDATE {
            return self.update_rect();
        }
        if i == crate::ui::MAC_OFFER {
            return self.mac_offer_rect();
        }
        if i == crate::ui::MAC_OFFER_DISMISS {
            return self.mac_offer_rect().map(crate::mac_offer::dismiss_rect);
        }
        if i == crate::ui::BUILD {
            return self.build_rect();
        }
        if i == crate::ui::AGENT_KEY || i == crate::ui::AGENT_MIC {
            return Some(crate::key::area());
        }
        self.cells.get(i).map(|cell| cell.rect(self.scroll))
    }
}

/// How long (ms) until the film of the picture `name` shows another frame than it does
/// `elapsed_ms` into it, by `fp::film_frame`'s own timing: None when it never will (a film
/// played once and at rest, a still picture, reduced motion).
pub fn film_next(name: &str, elapsed_ms: f64, running: bool) -> Option<f64> {
    // (9 Dec) a picture of the marker set plays as the design plays it (fp::marks::at)
    if let Some(next) = fp::mark_next(name, elapsed_ms, running, fp::home_rest_ms()) {
        return next.map(|ms| ms.max(0.5));
    }
    let look = fp::look();
    let own = look.own_icon(name).is_some();
    let name = fp::picture_name(name);
    let (fps, count) = if own {
        (fp::OWN_FPS, fp::OWN_STEPS + 1)
    } else {
        let (fps, frames) = fp::art::film(&name)?;
        (fps, frames.len())
    };
    if count < 2 || look.settings.is("reduce", "on") {
        return None;
    }
    if elapsed_ms < 0.0 {
        return Some(-elapsed_ms);
    }
    let interval = 1000.0 / fps;
    // (two films never stop: the browser's globe and the picture of Notes; a wake a hair
    // before a frame's end, in rounding, waits for the end)
    if running || (!own && (name.starts_with("notes") || name == "browser")) {
        return Some((interval - elapsed_ms % interval).max(0.5));
    }
    let duration = |i: usize| interval * (1.0 + 2.2 * (i as f64 / count as f64).powi(3));
    let once: f64 = (1..count).map(duration).sum();
    let rest = if look.settings.is("motion", "always") { 3000.0 } else { 0.0 };
    let t = if rest > 0.0 { elapsed_ms % (once + rest) } else { elapsed_ms };
    let mut at = 0.0;
    for i in 1..count {
        at += duration(i);
        if t < at {
            return Some((at - t).max(0.5));
        }
    }
    (rest > 0.0).then(|| (once + rest - t).max(0.5))
}

/// The fill of Home's search field: the tiles' own (`boxes.key`, as tile.rs fills a tile).
pub fn field_fill() -> violet::Color {
    fp::look().boxes.key
}

struct FootFrame {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    word: &'static str,
    word_left: f32,
}

/// The picture on a tile (tile.rs).
fn picture_side(cell: &Cell) -> f32 {
    crate::tile::picture_side(cell.width, cell.height)
}

/// Whether the marker set draws this picture (its film is the design's own: marks.rs).
fn marked(name: &str) -> bool {
    let pic = fp::picture_name(name);
    fp::marks::on(fp::look().settings.get("iconTheme")) && (fp::marks::film(&pic).is_some() || fp::marks::film(pic.split('-').next().unwrap_or(&pic)).is_some())
}

fn picture(id: &str) -> &str {
    let id = id.strip_prefix(crate::edit::SUGGEST).unwrap_or(id);
    match id {
        "locomo" => "music",
        "ladybird" => "browser",
        "violet-repos" => "store",
        "obskura" => "camera",
        "buzz" | "bitchat" => "messages",
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// (9 Dec, owner-setup-wifi.json) In Studio the first run is Home's foot: the key 12, 713,
    /// 336 × 63, the line 12 over it, the foot's fade from 665; only the key takes a touch, and
    /// Home keeps 104 free under its last tile.
    #[test]
    fn studio_s_first_run_stands_at_home_s_foot() {
        let _look = violet::faceplate::look::hold_worn();
        violet::faceplate::look::wear(violet::faceplate::look::settings_from(violet::faceplate::look::PHONE_BASE));
        assert!(fp::studio::on());
        // (9 Dec, interactions.foot: the key 12 over the foot, as at its sides; it stood 24 over it)
        assert_eq!(Home::setup_button_rect(), fp::bounds(12.0, 725.0, 336.0, 63.0));
        assert_eq!(Home::setup_card_rect(), fp::bounds(0.0, 677.0, 360.0, 123.0));
        assert_eq!(Home::setup_clearance(), 104.0);
        let mut s = crate::pull::tests::state();
        s.setup = crate::ui::Setup::Wifi;
        let mut home = Home::new();
        home.arrange(&s.apps);
        assert_eq!(home.hit_with(&s, fp::px(180.0), fp::px(740.0)), Some(crate::ui::SETUP));
        assert_eq!(home.hit_with(&s, fp::px(180.0), fp::px(690.0)), None, "the line is no key, nor a tile under it");
        s.wifi_joining = true;
        assert!(Home::setup_joining(&s));
        s.setup = crate::ui::Setup::Pair;
        assert!(!Home::setup_joining(&s));
    }

    #[test]
    fn the_cross_in_the_field_clears_it_and_the_rest_of_the_field_is_the_field() {
        let _look = violet::faceplate::look::hold_worn();
        let mut home = Home::new();
        home.searching = true;
        let f = field();
        let (right, left, mid) = (f.x1 - 10, f.x0 + 20, (f.y0 + f.y1) / 2);
        assert_eq!(home.hit(&[], right, mid), Some(SEARCH), "no text: no cross, the field");
        home.query = "wet".into();
        assert_eq!(home.hit(&[], right, mid), Some(CLEAR));
        assert_eq!(home.hit(&[], left, mid), Some(SEARCH));
    }

    /// A tile scrolled by a whole device pixel stands where it stands at rest moved by it;
    /// a scroll is kept on whole device pixels, never past the end (diag-perf perf-3).
    #[test]
    fn a_scrolled_tile_is_its_place_moved_by_whole_device_pixels() {
        let _look = violet::faceplate::look::hold_worn();
        let cell = Cell { column: 2, row: 3, width: 2, height: 2 };
        for scroll in [0.0f32, 0.5, 7.5, 12.0, 100.5] {
            assert_eq!(cell.rect(scroll), cell.rest().offset(0, -fp::px(scroll)));
        }
        // every row of the grid begins on an even device row (tile.rs `draw_moved`)
        for row in 0..30 {
            assert_eq!(Cell { row, ..cell }.rest().y0 % 2, 0);
        }
        assert_eq!(snap(3.3), 3.5);
        assert_eq!(snap(3.2), 3.0);
        assert_eq!(snap_within(500.4, 500.4), 500.0);
        assert_eq!(snap_within(-3.0, 10.0), 0.0);
        assert_eq!(snap_within(9.9, 10.0), 10.0);
    }

    /// Home sleeps until a film in sight shows another frame (`next_film`): the time it says
    /// is the time `film_frame` changes, for every kind of film, and None means it never does.
    #[test]
    fn a_films_next_frame_is_when_film_frame_changes() {
        let _look = violet::faceplate::look::hold_worn();
        // (9 Dec) and the marker set's pictures, played as the design plays them (marks::at)
        for settings in [
            fp::look::settings_from(&[]),
            fp::look::settings_from(&[("motion", "always")]),
            fp::look::settings_from(&[("iconTheme", "rough")]),
            fp::look::settings_from(&[("iconTheme", "rough"), ("motion", "always")]),
        ] {
            fp::look::wear(settings);
            for name in ["compass", "music", "notes", "browser", "maps", "recorder", "calculator", "health", "store", "settings", "arcade", "missions", "myviolet"] {
                for running in [false, true] {
                    for start in [-40.3f64, 0.3, 13.3, 140.3, 400.3, 1234.7, 5000.3] {
                        let frame = |t: f64| fp::film_frame(name, t, running);
                        match film_next(name, start, running) {
                            Some(ms) => {
                                assert!(ms > 0.0, "{name} {running} {start}: {ms}");
                                let before = start + ms - 0.05;
                                assert_eq!(frame(start), frame(before), "{name} {running} at {start}: changed before {ms} ms");
                                assert_ne!(frame(start), frame(start + ms + 0.05), "{name} {running} at {start}: not changed {ms} ms on");
                            }
                            None => {
                                for k in 0..200 {
                                    assert_eq!(frame(start), frame(start + k as f64 * 50.0), "{name} {running} at {start}: it changes");
                                }
                            }
                        }
                    }
                }
            }
        }
        fp::look::wear(fp::look::Settings::default());
    }

    #[test]
    fn at_the_end_the_last_row_rests_twenty_eight_above_the_edge() {
        let _look = violet::faceplate::look::hold_worn();
        fp::look::wear(fp::look::Settings::default());
        assert_eq!(Home::foot(), 28.0);
        let mut home = Home::new();
        home.cells = (0..24).map(|i| Cell { column: (i % 2) * 2, row: i / 2, width: 2, height: 1 }).collect();
        home.scroll = home.max_scroll();
        assert!(home.scroll > 0.0, "twenty-four quarters overflow the glass");
        let last = home.cells.iter().map(|c| c.rect(home.scroll).y1).max().unwrap_or(0);
        assert_eq!(fp::px(device::HANDSET.height) - last, fp::px(28.0));
    }

    #[test]
    fn max_scroll_with_agent_key_clears_bottom_fade_and_setup_does_not_double_count() {
        let _look = violet::faceplate::look::hold_worn();
        fp::look::wear(fp::look::settings_from(&[("form", "studio"), ("theme", "studio"), ("agentKey", "bar")]));
        let mut s = crate::pull::tests::state();
        s.apps = crate::carrysim::apps();
        let mut home = Home::new();
        home.layout = Default::default();
        home.arrange_for(&s.apps, &s);
        home.scroll = home.max_scroll_for(&s);
        let last = home.cells.iter().map(|c| c.rect(home.scroll).y1).max().unwrap();
        assert_eq!(last, fp::px(crate::key::AREA_TOP - 12.0));
        assert!(last < fp::px(716.0), "last row at max scroll clears Ask Violet Bar.y0=716");

        // When onboarding setup is shown, `key::room()` is NOT double-counted on top of `setup_clearance()`.
        let with_key = home.max_scroll_for(&s);
        s.setup = crate::ui::Setup::Wifi;
        let with_setup_and_key = home.max_scroll_for(&s);
        fp::look::wear(fp::look::settings_from(&[("form", "studio"), ("theme", "studio"), ("agentKey", "off")]));
        let with_setup_alone = home.max_scroll_for(&s);
        assert_eq!(with_setup_and_key, with_setup_alone);
        assert_ne!(with_key, with_setup_and_key);
    }
}


#[cfg(all(test, target_os = "macos"))]
mod resize_tests {
    use super::*;

    fn apps(order: &[String]) -> Vec<App> {
        let mut list: Vec<App> = "music recorder calculator compass notes maps chess health pixels store settings"
            .split(' ')
            .map(|n| App { name: n.into(), title: n.into() })
            .collect();
        list.sort_by_key(|a| order.iter().position(|n| *n == a.name).unwrap_or(usize::MAX));
        list
    }

    #[test]
    fn card_sizes_are_locked_to_half_and_resize_affordance_is_disabled() {
        let _look = violet::faceplate::look::hold_worn();
        let mut home = Home::new();
        home.layout = Default::default();
        home.layout.sizes.insert("compass".into(), TileSize::Quarter);
        home.layout.sizes.insert("notes".into(), TileSize::Full);
        let list = apps(&[]);
        home.arrange(&list);
        assert_eq!(home.cells.len(), list.len());
        assert!(home.cells.iter().all(|c| (c.width, c.height) == (2, 2)));
        for i in 0..list.len() {
            assert_eq!(home.size_key(i), None, "corner resize hit target must be disabled");
            assert_eq!(home.next_size(i), TileSize::Half);
        }
        let order_before = home.layout.order.clone();
        home.resize_in_place(&list, "compass", TileSize::Full);
        home.resize_in_place(&list, "notes", TileSize::Quarter);
        home.arrange(&list);
        assert_eq!(home.layout.order, order_before);
        assert!(home.cells.iter().all(|c| (c.width, c.height) == (2, 2)));
        assert!(home.layout.sizes.values().all(|&s| s == TileSize::Half));
    }
}

#[cfg(test)]
mod phone_tests {
    use super::*;

    #[test]
    fn studio_search_shows_insertion_point_before_typing_and_after_clear() {
        let _look = fp::look::hold_worn();
        fp::look::wear(fp::look::settings_from(&[("form", "studio"), ("theme", "studio")]));
        let state = crate::pull::tests::state();
        let mut home = Home::new();
        let mut cv = Canvas::new(violet::W, violet::H);
        for query in ["", "maps", &"w".repeat(60), ""] {
            home.query = query.to_owned();
            let r = home.caret();
            assert!(r.x1 < fp::px(STUDIO_CLEAR.0 - STUDIO_CLEAR.1));
            let pixel = |cv: &Canvas| cv.get(r.x0, (r.y0 + r.y1) / 2);
            home.searching = false;
            home.draw_studio_field(&mut cv, &state, field(), 0);
            assert_eq!(pixel(&cv), fp::studio::TILE);
            home.searching = true;
            home.no_caret = true;
            home.draw_studio_field(&mut cv, &state, field(), 0);
            assert_eq!(pixel(&cv), fp::studio::TILE);
            home.draw_caret(&mut cv);
            assert_eq!(pixel(&cv), fp::studio::INK);
            home.no_caret = false;
            home.draw_studio_field(&mut cv, &state, field(), 0);
            assert_eq!(pixel(&cv), fp::studio::INK);
        }
    }

    #[test]
    fn all_apps_pack_into_half_tiles_for_odd_and_even_counts() {
        let _look = violet::faceplate::look::hold_worn();
        for count in [1usize, 3, 4, 5, 7, 9, 11, 14] {
            let apps: Vec<App> = (0..count)
                .map(|i| App { name: format!("app{i}"), title: format!("App {i}") })
                .collect();
            let mut sizes = HashMap::new();
            sizes.insert("app0".into(), TileSize::Full);
            if count > 1 {
                sizes.insert("app1".into(), TileSize::Quarter);
            }
            for i in 0..count {
                assert_eq!(phone_size(i, count), TileSize::Half);
                assert_eq!(default_size(i, count), TileSize::Half);
                assert_eq!(size_of(&apps[i], i, count, &sizes), TileSize::Half);
            }
            let cells = pack(&apps, &sizes, false);
            assert_eq!(cells.len(), count);
            for (idx, c) in cells.iter().enumerate() {
                assert_eq!((c.width, c.height), (2, 2), "count={count} idx={idx} got {c:?}");
                assert_eq!(c.column, (idx % 2) * 2);
                assert_eq!(c.row, (idx / 2) * 2);
            }
        }
    }

    #[test]
    fn bar_always_studio_still_draws_setup_and_non_studio_setup_has_soft_top_fade() {
        let _look = violet::faceplate::look::hold_worn();
        let fonts = violet::Fonts::faceplate();
        let mut s = crate::pull::tests::state();
        s.setup = crate::ui::Setup::Wifi;
        let mut home = Home::new();
        home.arrange_for(&s.apps, &s);

        // Studio + searchBar=always still renders the onboarding foot button.
        fp::look::wear(fp::look::settings_from(&[("form", "studio"), ("theme", "studio"), ("searchBar", "always")]));
        let mut cv = Canvas::new(violet::W, violet::H);
        let all = cv.bounds();
        home.draw(&mut cv, &fonts, &s, all);
        let btn = Home::setup_button_rect();
        let fill_px = cv.get(btn.x0 + fp::px(8.0), btn.y0 + fp::px(8.0));
        assert_eq!(fill_px, fp::studio::KEY, "setup key must render when searchBar=always in Studio");

        // Non-Studio draw_setup applies a 16 pt gradient fade above card.y0 instead of a hard cut.
        fp::look::wear(fp::look::Settings::default());
        let mut cv = Canvas::new(violet::W, violet::H);
        let marker = 0xFF12_3456;
        cv.fill(cv.bounds(), marker);
        home.draw_setup(&mut cv, &s);
        let card = Home::setup_card_rect();
        assert_eq!(cv.get(10, card.y0 - fp::px(Home::SETUP_FADE) - 1), marker);
        let mid_fade = cv.get(10, card.y0 - fp::px(Home::SETUP_FADE / 2.0));
        assert_ne!(mid_fade, marker);
        assert_ne!(mid_fade, fp::g().chassis);
        assert_eq!(cv.get(10, card.y0 - 1), fp::g().chassis);
    }

    #[test]
    fn ask_violet_bar_has_clean_ground_separation_above_and_below_across_themes() {
        struct OfferReset;
        impl Drop for OfferReset {
            fn drop(&mut self) {
                let _ = crate::mac_offer::show(None);
            }
        }
        let _reset = OfferReset;
        let _look = violet::faceplate::look::hold_worn();
        let fonts = violet::Fonts::faceplate();
        let mut s = crate::pull::tests::state();
        s.apps = crate::carrysim::apps();
        s.mac_offer = crate::mac_offer::Offer::parse_setting("app|ready|0|Timer");
        let _ = crate::mac_offer::show(s.mac_offer.as_ref());

        let studio_light = &[("look", "Studio"), ("form", "studio"), ("theme", "studio"), ("appearance", "light"), ("agentKey", "bar")];
        let studio_dark = &[("look", "Studio"), ("form", "studio"), ("theme", "studio"), ("appearance", "dark"), ("agentKey", "bar")];
        let elfenbein = &[("agentKey", "bar")];

        for (label, settings) in [("studio_light", &studio_light[..]), ("studio_dark", &studio_dark[..]), ("elfenbein", &elfenbein[..])] {
            fp::look::wear(fp::look::settings_from(settings));
            let ground = fp::g().chassis;
            let mut home = Home::new();
            home.layout = Default::default();
            home.arrange_for(&s.apps, &s);
            let bar = home.key_layout(&s).expect("bar key layout").key_rect();
            assert_eq!(bar, fp::bounds(12.0, 716.0, 336.0, 56.0));

            for scroll in [0.0f32, 60.0] {
                home.scroll = scroll;
                let mut cv = Canvas::new(violet::W, violet::H);
                let all = cv.bounds();
                home.draw(&mut cv, &fonts, &s, all);

                // Above bar: 16 pt solid buffer [700.0 .. 716.0) pt must be pure chassis ground.
                for y in fp::px(crate::key::SOLID_Y)..bar.y0 {
                    for x in 0..violet::W as i32 {
                        assert_eq!(cv.get(x, y), ground, "{label} scroll={scroll}: tile bleed at ({x}, {y}) above bar");
                    }
                }
                // Below bar: 28 pt safe margin [772.0 .. 800.0) pt must be pure chassis ground.
                for y in bar.y1..violet::H as i32 {
                    for x in 0..violet::W as i32 {
                        assert_eq!(cv.get(x, y), ground, "{label} scroll={scroll}: artifact at ({x}, {y}) below bar");
                    }
                }
                // Black bar itself renders cleanly inside [bar.y0 .. bar.y1).
                assert_eq!(cv.get((bar.x0 + bar.x1) / 2, bar.y0 + fp::px(4.0)), 0xFF00_0000);
            }
        }
    }

    #[test]
    fn edit_mode_draws_no_corner_resize_button_and_keeps_tiles_at_half() {
        let _look = violet::faceplate::look::hold_worn();
        let fonts = violet::Fonts::faceplate();
        let mut s = crate::pull::tests::state();
        s.apps = crate::carrysim::apps();
        for settings in [fp::look::Settings::default(), fp::look::settings_from(fp::look::PHONE_BASE)] {
            fp::look::wear(settings);
            let mut home = Home::new();
            home.layout = Default::default();
            home.arrange_for(&s.apps, &s);
            let r = home.tile_rect(0).unwrap();

            let mut rest_cv = Canvas::new(violet::W, violet::H);
            home.editing = false;
            home.still = true;
            home.draw(&mut rest_cv, &fonts, &s, r);

            let mut edit_cv = Canvas::new(violet::W, violet::H);
            home.editing = true;
            home.still = true;
            home.draw(&mut edit_cv, &fonts, &s, r);
            home.still = false;

            assert_eq!(rest_cv.px[..], edit_cv.px[..], "edit mode must not overlay a corner resize pill");
        }
    }

    #[test]
    fn tile_cache_matches_uncached_draw_pixel_exact() {
        let _look = violet::faceplate::look::hold_worn();
        for studio in [false, true] {
            let settings = if studio {
                violet::faceplate::look::settings_from(violet::faceplate::look::PHONE_BASE)
            } else {
                violet::faceplate::look::Settings::default()
            };
            violet::faceplate::look::wear(settings);
            let _fonts = violet::Fonts::faceplate();
            let mut s = State {
                now: None,
                apps: crate::ui::apps(""),
                running: ["/apps/music", "/apps/settings"].into_iter().map(str::to_string).collect(),
                pressed: None,
                launch_error: None,
                notice: None,
                can_lock: false,
                shield: Default::default(),
                wifi: WifiStatus::Connected,
                wifi_name: String::new(),
                wifi_joining: false,
                battery: 90,
                charging: false,
                listening: false,
                agent: Default::default(),
                setup: crate::ui::Setup::Ready,
                anim_tick: 0,
                row_scroll: [0; crate::ui::CATEGORY_COUNT],
                sheet: None,
                build: None,
                built: None,
                update: None,
                mac_offer: None,
                offer_sheet: None,
            };
            if s.apps.len() < 15 {
                for k in s.apps.len()..16 {
                    s.apps.push(App { name: format!("extra{k}"), title: format!("App {k}") });
                }
            }
            let mut home = Home::new();
            home.layout.new_apps.insert(s.apps[2].name.clone());
            home.arrange(&s.apps);
            let all = Rect::new(0, 0, violet::W as i32, violet::H as i32);
            for scroll in [0.0f32, 3.5, 48.0, 127.5] {
                home.scroll = snap_within(scroll, home.max_scroll());
                let mut uncached = Canvas::new(violet::W, violet::H);
                uncached.fill(all, fp::g().chassis);
                for (i, &cell) in home.cells.iter().enumerate() {
                    let r = cell.rect(home.scroll);
                    if r.touches(all) {
                        home.draw_tile(&mut uncached, &s, i, r, cell, all, 1.0);
                    }
                }
                let mut cached = Canvas::new(violet::W, violet::H);
                cached.fill(all, fp::g().chassis);
                for (i, &cell) in home.cells.iter().enumerate() {
                    let r = cell.rect(home.scroll);
                    if r.touches(all) {
                        home.draw_tile_cached(&mut cached, &s, i, r, cell, all, 1.0);
                    }
                }
                // Same tolerance (<= 2 per channel) as strip-by-strip scroll
                // (`a_coast_drawn_strip_by_strip_is_home_drawn_whole`): rasterizing
                // dot-matrix circles at `(0, 0)` in sprite space vs `(r.x0, r.y0)`
                // can shift float rounding by 1-2 LSBs along dot edges.
                for idx in 0..cached.px.len() {
                    let (a, b) = (cached.px[idx], uncached.px[idx]);
                    if a != b {
                        let mut max_d = 0u8;
                        for sh in [0, 8, 16, 24] {
                            let da = ((a >> sh) & 0xff) as u8;
                            let db = ((b >> sh) & 0xff) as u8;
                            max_d = max_d.max(da.abs_diff(db));
                        }
                        assert!(
                            max_d <= 2,
                            "studio={studio} scroll={scroll} pixel ({}, {}) delta {max_d} > 2: cached={a:#x} uncached={b:#x}",
                            idx % violet::W,
                            idx / violet::W
                        );
                    }
                }
            }
        }
    }
}

/// A length on the device's pixel grid (logical, halves of a point on the handset).
fn half_px(v: f32) -> f32 {
    (v * fp::SCALE).round() / fp::SCALE
}

/// A stroked path of the 24-unit box (os/shell.js's key pictures: a line 1.6 wide, round ends
/// and joins) drawn `side` across at (x, y): the segments given.
fn stroke(canvas: &mut Canvas, x: f32, y: f32, side: f32, ink: u32, segs: &[((f32, f32), (f32, f32))]) {
    let k = side / 24.0 * fp::SCALE;
    let w = 1.6 * k;
    for &((x0, y0), (x1, y1)) in segs {
        canvas.line(x * fp::SCALE + x0 * k, y * fp::SCALE + y0 * k, x * fp::SCALE + x1 * k, y * fp::SCALE + y1 * k, w, ink);
    }
}

/// The Wi-Fi picture (`firstRun.wifiPath`): three arcs over a point, each an arc of a circle
/// through its two ends (`a r r 0 0 1`), drawn as short segments.
fn wifi_mark(canvas: &mut Canvas, x: f32, y: f32, side: f32, ink: u32) {
    let mut segs = Vec::new();
    for (x0, y0, r, chord) in [(3.0f32, 9.0f32, 13.0f32, 18.0f32), (6.0, 12.5, 8.5, 12.0), (9.0, 16.0, 4.0, 6.0)] {
        let (cx, cy) = (x0 + chord / 2.0, y0 + (r * r - chord * chord / 4.0).sqrt());
        let (a0, a1) = ((y0 - cy).atan2(x0 - cx), (y0 - cy).atan2(x0 + chord - cx));
        let n = 16;
        let at = |i: usize| {
            let a = a0 + (a1 - a0) * i as f32 / n as f32;
            (cx + r * a.cos(), cy + r * a.sin())
        };
        for i in 0..n {
            segs.push((at(i), at(i + 1)));
        }
    }
    segs.push(((12.0, 19.5), (12.01, 19.5)));
    stroke(canvas, x, y, side, ink, &segs);
}

/// The QR picture (`firstRun.pairPath`): three squares of 6, two of 2 and a dash.
fn qr_mark(canvas: &mut Canvas, x: f32, y: f32, side: f32, ink: u32) {
    let mut segs = Vec::new();
    for (sx, sy, s) in [(4.0f32, 4.0f32, 6.0f32), (14.0, 4.0, 6.0), (4.0, 14.0, 6.0), (14.0, 14.0, 2.0), (18.0, 18.0, 2.0)] {
        segs.extend([((sx, sy), (sx + s, sy)), ((sx + s, sy), (sx + s, sy + s)), ((sx + s, sy + s), (sx, sy + s)), ((sx, sy + s), (sx, sy))]);
    }
    segs.push(((14.0, 18.0), (16.0, 18.0)));
    stroke(canvas, x, y, side, ink, &segs);
}
