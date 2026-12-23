//! Ladybird for VioletOS: Faceplate web browser built on Ladybird's LibWeb
//! Rust HTML tokenizer and tree builder.
mod ak_runtime;
mod chrome;
mod dom;
mod hydrate;
mod image;
mod layout;
mod net;
mod player_ui;
mod reader;
mod reader_view;
mod start;
mod storage;
mod style;
mod tabs;
mod url;
mod vds;
mod video;
mod names {
    #![allow(non_upper_case_globals)]
    include!(concat!(env!("OUT_DIR"), "/names.rs"));
}

use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use chrome::{ChromeKey, GlassBadge, MenuTab, Sheet, SheetAction, SheetHit, PROGRESS_H, PROGRESS_Y, VIEW_BOTTOM_IDLE, VIEW_TOP};
use image::{DecodedImage, ImageCache};
use layout::FieldKind;
use player_ui::{PlayerAction, PlayerUi};
use start::{StartHit, StartTarget};
use storage::{host_label, Store, BASE_PATH};
use tabs::{ErrorInfo, Location, ReaderArticle, SecurityKind, TabManager};
use url::Url;
use vds::{GlassClient, GlassConfig, GlassMode, VdsPage};
use video::{VideoPlayer, VideoSource};
use violet::device::{LIFECYCLE, TOUCH_DOWN, TOUCH_MOVE, TOUCH_UP};
use violet::faceplate::{
    self as fp,
    parts,
    scroll::Scroller,
    tokens::gesture,
    Typography,
};
use violet::keyboard::{self, Key, Keyboard};
use violet::{mix, rgb, Canvas, Fonts, Rect, Screen};

/// A page fetched, parsed, and styled on the worker thread, ready for fast UI layout.
struct Fetched {
    page: net::Page,
    security: net::SecurityState,
    from_cache: bool,
    blocked_trackers: u32,
    document: dom::Document,
    styles: Vec<style::Style>,
    rule_count: usize,
    reader: Option<ReaderArticle>,
    parse_ms: u128,
}

struct InitialTile {
    idx: u32,
    tile_y: f32,
    tile_h: f32,
    doc_h: f32,
    img: DecodedImage,
}

enum LoadPayload {
    Native(Fetched),
    Glass {
        page: VdsPage,
        frame: Option<DecodedImage>,
        initial_tile: Option<InitialTile>,
        fetch_ms: u128,
        auto_escalated: bool,
    },
}

struct LoadResult {
    tab_id: u64,
    generation: u64,
    location: Location,
    restore_scroll: Option<f32>,
    glass_unavailable: bool,
    result: Result<LoadPayload, String>,
}

const GLASS_OFFLINE_BACKOFF: Duration = Duration::from_secs(8);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NavMode {
    Auto,
    /// Link click originating inside an active `• Live` page: stay Live unless
    /// the target is a never-escalate host (YouTube/LAN) or explicitly pinned Native,
    /// while still falling back gracefully to Native if Glass is offline.
    AutoPreferLive,
    ForceNative,
    ForceGlass,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GlassInteractionKind {
    Tap,
    Input,
}

struct GlassInteractionResult {
    tab_id: u64,
    generation: u64,
    session: String,
    kind: GlassInteractionKind,
    result: Result<(VdsPage, Option<DecodedImage>, Option<InitialTile>), String>,
}

/// Unified event-loop message channel: wakes the main UI thread in <0.05ms on
/// every touch/key event, page load, streamed image, Glass tap, Glass refresh,
/// Retina tile arrival, or Canvas scroll frame (zero polling jitter!).
enum MainMsg {
    Input(violet::Event),
    InputClosed,
    Loaded(LoadResult),
    ImageReady(ImageStreamResult),
    GlassInteraction(GlassInteractionResult),
    GlassRefresh(GlassRefreshResult),
    GlassTileReady(GlassTileResult),
    GlassScrollFrame(GlassScrollFrameResult),
}

struct GlassRefreshResult {
    tab_id: u64,
    generation: u64,
    session: String,
    result: Result<(VdsPage, Option<DecodedImage>, Option<InitialTile>), String>,
}

struct GlassTileResult {
    tab_id: u64,
    session: String,
    seq: u64,
    idx: u32,
    tile_y: f32,
    tile_h: f32,
    doc_h: f32,
    frame: Option<DecodedImage>,
    not_found: bool,
}

/// Result of a 1-RTT `POST /v1/scroll-frame` returned by the dedicated latest-only scroll worker.
struct GlassScrollFrameResult {
    tab_id: u64,
    session: String,
    epoch: u64,
    frame: Option<DecodedImage>,
    scroll_y: f32,
    seq: u64,
    doc_h: f32,
    mode: GlassMode,
    sticky_canvas: bool,
    is_h264: bool,
    final_quality: bool,
}

struct ScrollJob {
    tab_id: u64,
    session: String,
    scroll_y: f32,
    final_quality: bool,
    epoch: u64,
}

struct ScrollSlot {
    pending: Option<ScrollJob>,
    shutdown: bool,
}

/// Dedicated single worker thread for 1-RTT Canvas scrolling with latest-only coalescing
/// and optional hardware-accelerated Annex-B H.264 decoding (`cfg(ladybird_video)`).
struct GlassScrollWorker {
    state: Arc<(Mutex<ScrollSlot>, Condvar)>,
}

impl GlassScrollWorker {
    fn start(cfg: GlassConfig, tx: mpsc::Sender<MainMsg>) -> Self {
        let state = Arc::new((
            Mutex::new(ScrollSlot {
                pending: None,
                shutdown: false,
            }),
            Condvar::new(),
        ));
        let worker_state = Arc::clone(&state);
        std::thread::spawn(move || {
            let client = GlassClient::new(cfg);
            let mut h264: Option<video::H264StreamDecoder> =
                video::H264StreamDecoder::open(image::MAX_DISPLAY_WIDTH, 1600);
            let mut last_session = String::new();
            let mut needs_keyframe = true;
            let (lock, cvar) = &*worker_state;
            loop {
                let job = {
                    let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                    while guard.pending.is_none() && !guard.shutdown {
                        guard = cvar.wait(guard).unwrap_or_else(|e| e.into_inner());
                    }
                    if guard.shutdown {
                        return;
                    }
                    guard.pending.take()
                };
                let Some(job) = job else { continue };
                if job.session != last_session {
                    last_session = job.session.clone();
                    if let Some(d) = h264.as_mut() {
                        d.reset();
                    }
                    needs_keyframe = true;
                }
                let use_h264 = h264.is_some() && !job.final_quality;
                let codec = if use_h264 { "h264" } else { "jpeg" };
                let ask_keyframe = use_h264 && needs_keyframe;
                match client.scroll_frame(&job.session, job.scroll_y, job.final_quality, codec, ask_keyframe) {
                    Ok(sf) => {
                        let decoded = if sf.is_h264 {
                            let res = h264.as_mut().and_then(|d| d.decode(&sf.payload));
                            if res.is_some() {
                                needs_keyframe = false;
                            } else {
                                if let Some(d) = h264.as_mut() {
                                    d.reset();
                                }
                                needs_keyframe = true;
                            }
                            res
                        } else {
                            image::decode(&sf.payload, image::MAX_DISPLAY_WIDTH)
                        };
                        let _ = tx.send(MainMsg::GlassScrollFrame(GlassScrollFrameResult {
                            tab_id: job.tab_id,
                            session: job.session,
                            epoch: job.epoch,
                            frame: decoded,
                            scroll_y: sf.scroll_y,
                            seq: sf.seq,
                            doc_h: sf.doc_h,
                            mode: sf.mode,
                            sticky_canvas: sf.sticky_canvas,
                            is_h264: sf.is_h264,
                            final_quality: job.final_quality,
                        }));
                    }
                    Err(e) => {
                        println!("ladybird: glass scroll-frame error: {e}");
                        needs_keyframe = true;
                        // Always notify UI so `scroll_inflight` clears cleanly on transient error.
                        let _ = tx.send(MainMsg::GlassScrollFrame(GlassScrollFrameResult {
                            tab_id: job.tab_id,
                            session: job.session,
                            epoch: job.epoch,
                            frame: None,
                            scroll_y: job.scroll_y,
                            seq: 0,
                            doc_h: 0.0,
                            mode: GlassMode::Canvas,
                            sticky_canvas: false,
                            is_h264: false,
                            final_quality: job.final_quality,
                        }));
                    }
                }
            }
        });
        Self { state }
    }

    fn enqueue(&self, job: ScrollJob) {
        let (lock, cvar) = &*self.state;
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        guard.pending = Some(job);
        cvar.notify_one();
    }

    fn cancel_pending(&self) {
        let (lock, _) = &*self.state;
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        guard.pending = None;
    }

    fn shutdown(&self) {
        let (lock, cvar) = &*self.state;
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        guard.shutdown = true;
        guard.pending = None;
        cvar.notify_one();
    }
}

struct TileJob {
    tab_id: u64,
    session: String,
    seq: u64,
    idx: u32,
    tile_h: f32,
}

struct TileQueueState {
    pending: VecDeque<TileJob>,
    in_flight: Option<(String, u64, u32)>,
    /// Recently completed `(session, seq, idx)` tuples not yet drained by main thread.
    /// Prevents 60Hz scroll ticks from re-queuing a tile in the microsecond window
    /// between `in_flight = None` and `apply_glass_tile_ready`.
    recent_done: VecDeque<(String, u64, u32)>,
    shutdown: bool,
}

/// Dedicated single worker thread for WebKit Retina Tile prefetching (`GET /v1/tile`).
/// Replaces pending queue with fresh visible-first priority order on scroll so flings
/// never stall behind off-screen tiles, and wakes the UI thread via `MainMsg::GlassTileReady`.
struct GlassTileWorker {
    state: Arc<(Mutex<TileQueueState>, Condvar)>,
}

impl GlassTileWorker {
    fn start(cfg: GlassConfig, tx: mpsc::Sender<MainMsg>) -> Self {
        let state = Arc::new((
            Mutex::new(TileQueueState {
                pending: VecDeque::new(),
                in_flight: None,
                recent_done: VecDeque::new(),
                shutdown: false,
            }),
            Condvar::new(),
        ));
        let worker_state = Arc::clone(&state);
        std::thread::spawn(move || {
            let client = GlassClient::new(cfg);
            let (lock, cvar) = &*worker_state;
            loop {
                let job = {
                    let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                    while guard.pending.is_empty() && !guard.shutdown {
                        guard = cvar.wait(guard).unwrap_or_else(|e| e.into_inner());
                    }
                    if guard.shutdown {
                        return;
                    }
                    let next = guard.pending.pop_front();
                    if let Some(ref j) = next {
                        guard.in_flight = Some((j.session.clone(), j.seq, j.idx));
                    }
                    next
                };
                let Some(job) = job else { continue };
                let key = (job.session.clone(), job.seq, job.idx);
                let result = match client.fetch_tile(&job.session, job.idx, job.seq, job.tile_h) {
                    Ok(tf) => {
                        let decoded = image::decode(&tf.jpeg, image::MAX_DISPLAY_WIDTH);
                        GlassTileResult {
                            tab_id: job.tab_id,
                            session: job.session,
                            seq: tf.seq,
                            idx: tf.idx,
                            tile_y: tf.tile_y,
                            tile_h: tf.tile_h,
                            doc_h: tf.doc_h,
                            frame: decoded,
                            not_found: false,
                        }
                    }
                    Err(e) => {
                        let not_found = e.contains("HTTP 404");
                        println!("ladybird: glass tile idx={} error: {e}", job.idx);
                        GlassTileResult {
                            tab_id: job.tab_id,
                            session: job.session,
                            seq: job.seq,
                            idx: job.idx,
                            tile_y: job.idx as f32 * job.tile_h,
                            tile_h: job.tile_h,
                            doc_h: 0.0,
                            frame: None,
                            not_found,
                        }
                    }
                };
                {
                    let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                    guard.in_flight = None;
                    guard.recent_done.push_back(key);
                    while guard.recent_done.len() > 16 {
                        guard.recent_done.pop_front();
                    }
                }
                let _ = tx.send(MainMsg::GlassTileReady(result));
            }
        });
        Self { state }
    }

    fn sync_desired(&self, desired: Vec<TileJob>) {
        let (lock, cvar) = &*self.state;
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        guard.pending.clear();
        for job in desired {
            let is_running = guard
                .in_flight
                .as_ref()
                .is_some_and(|(s, q, i)| *s == job.session && *q == job.seq && *i == job.idx);
            let is_done = guard
                .recent_done
                .iter()
                .any(|(s, q, i)| *s == job.session && *q == job.seq && *i == job.idx);
            let is_queued = guard
                .pending
                .iter()
                .any(|p| p.session == job.session && p.seq == job.seq && p.idx == job.idx);
            if !is_running && !is_done && !is_queued {
                guard.pending.push_back(job);
            }
        }
        if !guard.pending.is_empty() {
            cvar.notify_one();
        }
    }

    fn clear_pending(&self) {
        let (lock, _) = &*self.state;
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        guard.pending.clear();
    }

    fn mark_applied(&self, session: &str, seq: u64, idx: u32) {
        let (lock, _) = &*self.state;
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .recent_done
            .retain(|(s, q, i)| !(s == session && *i == idx && *q <= seq));
    }

    fn clear(&self) {
        let (lock, _) = &*self.state;
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        guard.pending.clear();
        guard.recent_done.clear();
    }

    fn shutdown(&self) {
        let (lock, cvar) = &*self.state;
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        guard.shutdown = true;
        guard.pending.clear();
        guard.recent_done.clear();
        cvar.notify_one();
    }
}

/// Bounded per-tab decoded Retina tile (`720 × tile_h*2` BGRA, ~3.66 MiB each).
/// On `seq` bump (refresh / in-place tap), previous tiles stay marked `stale = true`
/// as zero-flash visual fallbacks until replaced per-`idx` by fresh `seq` tiles.
struct CachedTile {
    idx: u32,
    y_logical: f32,
    img: Rc<DecodedImage>,
    stale: bool,
}

const MAX_TILES_PER_TAB: usize = 8;
const MAX_TILE_RETRIES: u8 = 2;

struct GlassTabState {
    session: String,
    nav_gen: u64,
    mode: GlassMode,
    sticky_canvas: bool,
    page: VdsPage,
    frame: Option<Rc<DecodedImage>>,
    tiles: Vec<CachedTile>,
    failed_tiles: HashMap<u32, u8>,
    frame_scroll_y: f32,
    remote_scroll_y: f32,
    scroll_epoch: u64,
    min_frame_epoch: u64,
    scroll_inflight: bool,
    interaction_inflight: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Dirty {
    None,
    LoadingStrip,
    Viewport,
    Full,
}

impl Dirty {
    fn merge(&mut self, other: Dirty) {
        if other > *self {
            *self = other;
        }
    }
}

/// Individual streamed image arrival (eliminates wave head-of-line blocking!).
struct ImageStreamResult {
    tab_id: u64,
    generation: u64,
    key: String,
    image: Option<DecodedImage>,
    done: bool,
}

const MAX_SHEETS: usize = 6;
const MAX_PAGE_IMAGES: usize = 16;
const ABOVE_FOLD_IMAGES: usize = 4;
const NOTICE_STAY: Duration = Duration::from_millis(2400);

fn map_security(sec: net::SecurityState) -> SecurityKind {
    match sec {
        net::SecurityState::SecureHttps => SecurityKind::SecureHttps,
        net::SecurityState::InsecureHttp => SecurityKind::InsecureHttp,
        net::SecurityState::DowngradedToHttp => SecurityKind::Downgraded,
        net::SecurityState::Internal => SecurityKind::Internal,
        net::SecurityState::Error => SecurityKind::Error,
    }
}

fn fetch_glass_frames(
    client: &GlassClient,
    page: &VdsPage,
) -> (Option<DecodedImage>, Option<InitialTile>) {
    if page.mode == GlassMode::Canvas {
        let main_frame = page
            .snapshot_url
            .as_deref()
            .and_then(|u| client.fetch_frame(u).ok())
            .and_then(|bytes| image::decode(&bytes, image::MAX_DISPLAY_WIDTH));
        return (main_frame, None);
    }
    // Tiles mode: fetch the pre-warmed visible tile immediately over Keep-Alive
    // so Frame 1 paints crisp 2× Retina with zero blank flash!
    let tile_h = page.tile_h.max(64.0);
    let max_idx = page.tile_count.saturating_sub(1);
    let start_idx = ((page.scroll_y.max(0.0) / tile_h).floor() as u32).min(max_idx);
    let initial_tile = client
        .fetch_tile(&page.session, start_idx, page.seq, tile_h)
        .ok()
        .and_then(|tf| {
            let img = image::decode(&tf.jpeg, image::MAX_DISPLAY_WIDTH)?;
            Some(InitialTile {
                idx: tf.idx,
                tile_y: tf.tile_y,
                tile_h: tf.tile_h,
                doc_h: tf.doc_h,
                img,
            })
        });
    (None, initial_tile)
}

fn finish_native_fetched(
    page: net::Page,
    security: net::SecurityState,
    from_cache: bool,
    blocked_trackers: u32,
    document: dom::Document,
    sheets: &[String],
    parse_ms: u128,
) -> Fetched {
    let sheet = style::Sheet::from_document(&document, sheets);
    let rule_count = sheet.rule_count();
    let styles = style::compute(&document, &sheet);
    let host = page.url.host().to_string();
    let reader = reader::extract(&document).map(|article| ReaderArticle { host, article });
    Fetched {
        page,
        security,
        from_cache,
        blocked_trackers,
        document,
        styles,
        rule_count,
        reader,
        parse_ms,
    }
}

/// Parse a fetched page with Ladybird's parser and, if asked, fetch linked style sheets
/// in parallel via `@netsec`'s hardened, cached, tracker-blocking subresource fetcher.
/// When `glass_ctx` is provided (`Some((config, session, dark))`), checks raw HTML/DOM
/// for WAF blocks or JS/`<canvas>` shells BEFORE SPA-fallback stubbing and auto-escalates
/// transparently to VioletGlass when reachable.
fn prepare_or_escalate(
    name: &str,
    loaded: net::LoadedPage,
    fetch_sheets: bool,
    cancel: Option<&Arc<AtomicU64>>,
    load_gen: u64,
    glass_ctx: Option<(&GlassConfig, &str, bool)>,
) -> LoadPayload {
    let started = Instant::now();
    let mut page = loaded.page;
    let text = net::decode(&page.body, &page.content_type);
    let body_len = page.body.len();
    // Release raw HTML bytes immediately after decoding to keep peak RSS low.
    page.body = Vec::new();
    let is_html = page.content_type.contains("html")
        || page.content_type.contains("xml")
        || text.trim_start().starts_with('<');
    let html = if is_html {
        text
    } else if page.content_type.starts_with("text/") {
        format!("<pre>{}</pre>", escape(&text))
    } else {
        format!(
            "<h1>{}</h1><p>{} bytes of {}.</p>",
            escape(name),
            body_len,
            escape(&page.content_type)
        )
    };

    if let Some(hydrated) = hydrate::try_hydrate_youtube(&page.url, &html) {
        println!("ladybird: hydrated youtube {}", page.url.document());
        let document = dom::parse(&hydrated);
        let parse_ms = started.elapsed().as_millis();
        return LoadPayload::Native(finish_native_fetched(
            page,
            loaded.security,
            loaded.from_cache,
            0,
            document,
            &[],
            parse_ms,
        ));
    }

    let raw_doc = dom::parse(&html);

    if is_html
        && let Some((cfg, session, dark)) = glass_ctx
        && let Some(reason) = vds::detect_escalation_reason(&page.url, page.status, &raw_doc, &html)
    {
        println!(
            "ladybird: auto-escalating {} to VioletGlass ({reason})",
            page.url.document()
        );
        let glass_started = Instant::now();
        let client = GlassClient::new(cfg.clone());
        match client.open(session, &page.url.document(), 360, 636, 2, "auto", dark) {
            Ok(vds_page) => {
                let (frame, initial_tile) = fetch_glass_frames(&client, &vds_page);
                return LoadPayload::Glass {
                    page: vds_page,
                    frame,
                    initial_tile,
                    fetch_ms: glass_started.elapsed().as_millis(),
                    auto_escalated: true,
                };
            }
            Err(e) => {
                println!("ladybird: VioletGlass unavailable ({e}), staying Native");
            }
        }
    }

    let (document, fetch_sheets) = if let Some(fallback) = hydrate::try_hydrate_spa_fallback(&page.url, &html, &raw_doc) {
        println!("ladybird: hydrated spa-fallback {}", page.url.document());
        (dom::parse(&fallback), false)
    } else {
        (raw_doc, fetch_sheets)
    };
    let parse_ms = started.elapsed().as_millis();
    let mut sheets = Vec::new();
    let mut blocked_trackers = 0u32;
    if fetch_sheets {
        let links: Vec<String> = (1..=document.nodes.len())
            .filter(|&n| document.name(n) == "link")
            .filter(|&n| {
                document
                    .attribute(n, "rel")
                    .is_some_and(|r| r.split_whitespace().any(|w| w.eq_ignore_ascii_case("stylesheet")))
            })
            .filter(|&n| document.attribute(n, "media").is_none_or(style::media_applies))
            .filter_map(|n| document.attribute(n, "href").map(str::to_string))
            .take(MAX_SHEETS)
            .collect();
        let mut sheet_urls = Vec::new();
        let mut seen = Vec::new();
        for href in links {
            let Some(u) = page.url.join(&href) else { continue };
            let key = u.document();
            if !seen.contains(&key) {
                seen.push(key);
                sheet_urls.push(u);
            }
        }
        if !sheet_urls.is_empty() {
            let batch = net::fetch_subresources(
                &sheet_urls,
                net::ResourceKind::Stylesheet,
                Some(&page.url),
                cancel,
                load_gen,
            );
            blocked_trackers = batch.blocked_count;
            for item in batch.items {
                if item.blocked {
                    println!("ladybird: style sheet {} blocked by privacy shield", item.url.document());
                    continue;
                }
                if let Some(css) = item.page {
                    if css.status == 200 {
                        println!(
                            "ladybird: style sheet {} ({}{} bytes)",
                            item.url.document(),
                            if item.from_cache { "cached, " } else { "" },
                            css.body.len()
                        );
                        sheets.push(String::from_utf8_lossy(&css.body).into_owned());
                    }
                } else if let Some(err) = item.error {
                    println!("ladybird: style sheet {} failed: {err}", item.url.document());
                }
            }
        }
    }
    LoadPayload::Native(finish_native_fetched(
        page,
        loaded.security,
        loaded.from_cache,
        blocked_trackers,
        document,
        &sheets,
        parse_ms,
    ))
}

fn prepare(
    name: &str,
    loaded: net::LoadedPage,
    fetch_sheets: bool,
    cancel: Option<&Arc<AtomicU64>>,
    load_gen: u64,
) -> Fetched {
    match prepare_or_escalate(name, loaded, fetch_sheets, cancel, load_gen, None) {
        LoadPayload::Native(f) => f,
        LoadPayload::Glass { .. } => unreachable!(),
    }
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// What the address bar's text means: a URL, a host name, or a search.
fn interpret(text: &str) -> Option<(Url, bool)> {
    url::interpret_address(text)
}

/// Detect playable video targets:
/// - YouTube watch links carrying `lb_play=1` and `v=<id>` (from our hydrated Watch page)
/// - Direct `.mp4` / `.m4v` media URLs
fn extract_video_source(url: &Url, fallback_title: &str) -> Option<VideoSource> {
    let host = url.host().to_ascii_lowercase();
    let is_yt = host == "youtube.com"
        || host == "www.youtube.com"
        || host == "m.youtube.com"
        || host == "youtu.be";
    let (path_only, query) = url.path.split_once('?').unwrap_or((&url.path, ""));
    if is_yt {
        let mut play_flag = false;
        let mut vid_id: Option<String> = None;
        for pair in query.split('&') {
            if let Some((k, v)) = pair.split_once('=') {
                if k == "lb_play" && v == "1" {
                    play_flag = true;
                } else if k == "v" && !v.is_empty() {
                    vid_id = Some(v.to_string());
                }
            }
        }
        if play_flag && let Some(id) = vid_id {
            let clean_title = fallback_title
                .trim()
                .strip_suffix(" - YouTube")
                .unwrap_or(fallback_title.trim())
                .to_string();
            return Some(VideoSource::YouTube {
                id,
                title: clean_title,
                author: String::new(),
            });
        }
    }
    let lower_path = path_only.to_ascii_lowercase();
    if lower_path.ends_with(".mp4") || lower_path.ends_with(".m4v") {
        let fname = path_only.rsplit('/').next().filter(|s| !s.is_empty()).unwrap_or(fallback_title);
        return Some(VideoSource::DirectMp4 {
            url: url.clone(),
            title: fname.to_string(),
        });
    }
    None
}

/// Cached raster band for fast 60fps scrolling of web pages.
struct BandCache {
    serial: u64,
    focus_rev: u64,
    origin_y: i32,
    band_h: i32,
    canvas: Canvas,
}

#[derive(Clone, Debug)]
struct ActiveForm {
    form_idx: usize,
    form_id: usize,
    action: String,
    method: String,
    name: String,
    placeholder: String,
    value: String,
    hidden_inputs: Vec<(String, String)>,
    /// Set when editing an input on a VioletGlass (`Live`) page.
    glass_input_id: Option<String>,
    /// A password field: the keyboard takes it as typed (no full stop at two spaces, #181).
    password: bool,
}

enum EditMode {
    None,
    Address(String),
    Form(ActiveForm),
}

struct Notice {
    heading: String,
    message: String,
    drop: parts::Dropping,
}

struct TouchState {
    x0: i32,
    y0: i32,
    down_at: Instant,
    moved: bool,
    scrolling: bool,
    caught_scroll: bool,
    on_keys: bool,
    long_fired: bool,
    /// Link under finger on touch down (resolved href, highlight rect in page coords).
    down_link: Option<(String, String, Rect)>,
    /// Start bookmark URL under finger for long press.
    down_start_url: Option<String>,
}

struct Browser {
    fp_fonts: Typography,
    web_fonts: Fonts,
    legacy_fonts: Fonts,
    tabs: TabManager,
    store: Store,
    store_path: String,
    edit: EditMode,
    keys: Keyboard,
    sheet: Option<Sheet>,
    sheet_hits: Vec<SheetHit>,
    start_hits: Vec<StartHit>,
    start_height: f32,
    reader_height: f32,
    reader_links: Vec<(Rect, String)>,
    error_btns: Option<(Rect, Rect)>,
    flow: Scroller,
    pressed: Option<u64>,
    presses: parts::Presses,
    down: Option<TouchState>,
    notice: Option<Notice>,
    band: Option<BandCache>,
    image_cache: ImageCache,
    images_inflight: usize,
    generation: u64,
    cancel_gen: Arc<AtomicU64>,
    serial: u64,
    focus_rev: u64,
    stamp: u64,
    started_at: Instant,
    msg_tx: mpsc::Sender<MainMsg>,
    glass_config: Option<GlassConfig>,
    glass_scroll_worker: Option<GlassScrollWorker>,
    glass_tile_worker: Option<GlassTileWorker>,
    glass_tabs: HashMap<u64, GlassTabState>,
    glass_loading_tabs: HashMap<u64, (u64, String)>,
    glass_session_seq: u64,
    escalated_hosts: HashSet<String>,
    native_override_hosts: HashSet<String>,
    glass_backoff_until: Option<Instant>,
    last_logged_scroll: i32,
    active_player: Option<(VideoPlayer, VideoSource, PlayerUi)>,
    last_video_seq: u64,
    last_video_pos_s: u32,
    last_video_status: String,
}

impl Browser {
    fn new(msg_tx: mpsc::Sender<MainMsg>, store_path: String) -> Self {
        let store = Store::load(&store_path);
        let glass_config = GlassConfig::discover(store.glass_url.as_deref());
        let (glass_scroll_worker, glass_tile_worker) = match glass_config.as_ref() {
            Some(cfg) => {
                println!("ladybird: VioletGlass configured at {}", cfg.base_url);
                (
                    Some(GlassScrollWorker::start(cfg.clone(), msg_tx.clone())),
                    Some(GlassTileWorker::start(cfg.clone(), msg_tx.clone())),
                )
            }
            None => (None, None),
        };
        let fp_fonts = Typography::load();
        let web_fonts = Fonts::regular_and_bold();
        let legacy_fonts = Fonts::faceplate();
        let b = Self {
            fp_fonts,
            web_fonts,
            legacy_fonts,
            tabs: TabManager::new(),
            store,
            store_path,
            edit: EditMode::None,
            keys: Keyboard::address(),
            sheet: None,
            sheet_hits: Vec::new(),
            start_hits: Vec::new(),
            start_height: 0.0,
            reader_height: 0.0,
            reader_links: Vec::new(),
            error_btns: None,
            flow: Scroller::new(VIEW_BOTTOM_IDLE - VIEW_TOP, 0.0),
            pressed: None,
            presses: parts::Presses::default(),
            down: None,
            notice: None,
            band: None,
            image_cache: ImageCache::default(),
            images_inflight: 0,
            generation: 0,
            cancel_gen: Arc::new(AtomicU64::new(0)),
            serial: 1,
            focus_rev: 0,
            stamp: 0,
            started_at: Instant::now(),
            msg_tx,
            glass_config,
            glass_scroll_worker,
            glass_tile_worker,
            glass_tabs: HashMap::new(),
            glass_loading_tabs: HashMap::new(),
            glass_session_seq: 0,
            escalated_hosts: HashSet::new(),
            native_override_hosts: HashSet::new(),
            glass_backoff_until: None,
            last_logged_scroll: 0,
            active_player: None,
            last_video_seq: 0,
            last_video_pos_s: u32::MAX,
            last_video_status: String::new(),
        };
        b.log_start_loaded();
        b
    }

    fn glass_ready(&self) -> bool {
        self.glass_config.is_some()
            && self
                .glass_backoff_until
                .is_none_or(|until| Instant::now() >= until)
    }

    fn prefer_live_for(&self, url: &Url) -> bool {
        let norm = Store::normalize_host(url.host());
        let user_pinned_live =
            self.store.is_live_host(url.host()) || self.escalated_hosts.contains(&norm);
        let user_pinned_native = self.native_override_hosts.contains(&norm);
        vds::should_prefer_live(url, user_pinned_native, user_pinned_live)
    }

    fn glass_badge_for_current(&self) -> GlassBadge {
        let tab = self.tabs.current();
        if tab.location == Location::Start {
            return GlassBadge::Hidden;
        }
        if let Some(load_gen) = tab.loading_gen
            && self
                .glass_loading_tabs
                .get(&tab.id)
                .is_some_and(|(g, _)| *g == load_gen)
        {
            return GlassBadge::LiveVds;
        }
        if let Some(gs) = self.glass_tabs.get(&tab.id) {
            return match gs.mode {
                GlassMode::Tiles => GlassBadge::LiveVds,
                GlassMode::Canvas => GlassBadge::LiveCanvas,
            };
        }
        if self.glass_config.is_some() {
            GlassBadge::Native
        } else {
            GlassBadge::Hidden
        }
    }

    fn current_is_glass_canvas(&self) -> bool {
        let tab = self.tabs.current();
        tab.location != Location::Start
            && !tab.reader_mode
            && tab.error.is_none()
            && self
                .glass_tabs
                .get(&tab.id)
                .is_some_and(|gs| gs.mode == GlassMode::Canvas)
    }

    fn retire_glass_session_id(&self, session: String) {
        if session.is_empty() {
            return;
        }
        if let Some(cfg) = self.glass_config.clone() {
            std::thread::spawn(move || {
                GlassClient::new(cfg).close(&session);
            });
        }
    }

    fn alloc_glass_session(&mut self, tab_id: u64) -> String {
        let inflight_load_session = self.glass_loading_tabs.remove(&tab_id).map(|(_, s)| s);
        let inflight_tap = self
            .glass_tabs
            .get(&tab_id)
            .is_some_and(|gs| gs.interaction_inflight);
        let superseding_inflight = inflight_load_session.is_some() || inflight_tap;
        if !superseding_inflight
            && let Some(gs) = self.glass_tabs.get(&tab_id)
        {
            return gs.session.clone();
        }
        if let Some(old_sess) = inflight_load_session {
            self.retire_glass_session_id(old_sess);
        } else if inflight_tap
            && let Some(old_sess) = self.glass_tabs.get(&tab_id).map(|gs| gs.session.clone())
        {
            self.retire_glass_session_id(old_sess);
        }
        self.glass_session_seq = self.glass_session_seq.saturating_add(1);
        format!("lb-t{tab_id}-s{}", self.glass_session_seq)
    }

    fn close_glass_session(&mut self, tab_id: u64) {
        self.glass_loading_tabs.remove(&tab_id);
        if self.tabs.current().id == tab_id
            && let Some(tw) = &self.glass_tile_worker
        {
            tw.clear();
        }
        if let Some(gs) = self.glass_tabs.remove(&tab_id) {
            self.retire_glass_session_id(gs.session);
        }
    }

    fn evict_inactive_glass_tiles(&mut self) {
        let active_id = self.tabs.current().id;
        for (&tid, gs) in &mut self.glass_tabs {
            if tid != active_id {
                gs.tiles.clear();
                gs.failed_tiles.clear();
            }
        }
    }

    fn close_all_glass_sessions(&mut self) {
        if let Some(w) = &self.glass_scroll_worker {
            w.shutdown();
        }
        if let Some(tw) = &self.glass_tile_worker {
            tw.shutdown();
        }
        let sessions: Vec<String> = self.glass_tabs.drain().map(|(_, gs)| gs.session).collect();
        if let Some(cfg) = self.glass_config.clone() {
            for session in sessions {
                GlassClient::new(cfg.clone()).close(&session);
            }
        }
    }

    fn log_start_loaded(&self) {
        println!(
            "ladybird: loaded about:home status=200 elements=12 rules=7 links={} height=1200 title=\"Ladybird\" parse=0ms layout=0ms",
            self.store.bookmarks.len()
        );
    }

    fn kb_up(&self) -> f32 {
        if !matches!(self.edit, EditMode::None) || self.keys.moving() {
            self.keys.up()
        } else {
            0.0
        }
    }

    fn view_bottom(&self) -> f32 {
        chrome::view_bottom(self.kb_up(), matches!(self.edit, EditMode::Form(_)))
    }

    fn view_height(&self) -> f32 {
        (self.view_bottom() - VIEW_TOP).max(60.0)
    }

    fn content_height_logical(&self) -> f32 {
        let tab = self.tabs.current();
        if tab.error.is_some() {
            0.0
        } else if tab.location == Location::Start {
            self.start_height
        } else if tab.reader_mode {
            self.reader_height
        } else if let Some(gs) = self.glass_tabs.get(&tab.id) {
            gs.page.h.max(self.view_height())
        } else if let Some(l) = &tab.layout {
            l.height as f32 / fp::SCALE + 20.0
        } else {
            0.0
        }
    }

    fn max_scroll(&self) -> f32 {
        (self.content_height_logical() - self.view_height()).max(0.0)
    }

    fn sync_scroller(&mut self) {
        let view = self.view_height();
        let max = self.max_scroll();
        self.flow.resize(view, max);
        let s = self.tabs.current().scroll.clamp(0.0, max);
        self.tabs.current_mut().scroll = s;
        self.flow.set(s);
    }

    fn notify(&mut self, heading: impl Into<String>, message: impl Into<String>) {
        let now = Instant::now();
        let prev = self.notice.as_ref().map(|n| n.drop);
        self.notice = Some(Notice {
            heading: heading.into(),
            message: message.into(),
            drop: parts::Dropping::new(NOTICE_STAY, prev, now),
        });
    }

    fn save_store(&mut self) {
        let _ = self.store.save(&self.store_path);
    }

    fn close_keyboard(&mut self) {
        if !matches!(self.edit, EditMode::None) {
            if matches!(self.edit, EditMode::Form(_)) {
                self.focus_rev = self.focus_rev.wrapping_add(1);
            }
            self.edit = EditMode::None;
            self.keys.hide();
        }
    }

    fn start_editing_address(&mut self, initial: String) {
        self.sheet = None;
        if matches!(self.edit, EditMode::Form(_)) {
            self.focus_rev = self.focus_rev.wrapping_add(1);
        }
        self.edit = EditMode::Address(initial);
        self.keys = Keyboard::address();
        self.keys.show();
        println!("ladybird: editing address");
    }

    fn start_editing_form(&mut self, form: ActiveForm) {
        self.sheet = None;
        let password = form.password;
        self.edit = EditMode::Form(form);
        self.focus_rev = self.focus_rev.wrapping_add(1);
        self.keys = Keyboard::with_action("go");
        self.keys.exact = password;
        self.keys.show();
    }

    fn navigate(&mut self, to: Location, push_history: bool, restore_scroll: Option<f32>) {
        let tab_id = self.tabs.current().id;
        self.navigate_tab_opts(tab_id, to, push_history, restore_scroll, false, false);
    }

    fn navigate_tab_opts(
        &mut self,
        tab_id: u64,
        to: Location,
        push_history: bool,
        restore_scroll: Option<f32>,
        upgraded_from_bare: bool,
        bypass_cache: bool,
    ) {
        self.navigate_tab_mode(
            tab_id,
            to,
            push_history,
            restore_scroll,
            upgraded_from_bare,
            bypass_cache,
            NavMode::Auto,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn navigate_tab_mode(
        &mut self,
        tab_id: u64,
        to: Location,
        push_history: bool,
        restore_scroll: Option<f32>,
        upgraded_from_bare: bool,
        bypass_cache: bool,
        nav_mode: NavMode,
    ) {
        let to = match to {
            Location::Web(u) => Location::Web(url::unwrap_redirect_url(u)),
            Location::Start => Location::Start,
        };
        let is_active = self.tabs.current().id == tab_id;
        if is_active {
            self.close_keyboard();
            if let Some(tw) = &self.glass_tile_worker {
                tw.clear_pending();
            }
            if let Some(sw) = &self.glass_scroll_worker {
                sw.cancel_pending();
            }
        }
        self.generation += 1;
        let load_gen = self.generation;
        if is_active {
            self.cancel_gen.store(load_gen, Ordering::Relaxed);
        }
        println!("ladybird: navigate {}", to.text());

        let was_glass = self.glass_tabs.contains_key(&tab_id);
        if matches!(to, Location::Start) || nav_mode == NavMode::ForceNative {
            self.close_glass_session(tab_id);
        }

        let glass_cfg = self.glass_config.clone();
        let dark = fp::look().settings.is("appearance", "dark");
        let glass_ready = self.glass_ready();
        let prefer_live = match &to {
            Location::Web(u) => {
                if nav_mode == NavMode::AutoPreferLive {
                    let norm = Store::normalize_host(u.host());
                    let user_pinned_native = self.native_override_hosts.contains(&norm);
                    !vds::is_never_escalate_host(u) && !user_pinned_native
                } else {
                    self.prefer_live_for(u)
                }
            }
            Location::Start => false,
        };
        let try_glass_first = nav_mode == NavMode::ForceGlass
            || (matches!(nav_mode, NavMode::Auto | NavMode::AutoPreferLive)
                && glass_ready
                && prefer_live);
        let can_use_glass = matches!(to, Location::Web(_))
            && glass_cfg.is_some()
            && (try_glass_first
                || (matches!(nav_mode, NavMode::Auto | NavMode::AutoPreferLive) && glass_ready));
        let session = if can_use_glass {
            self.alloc_glass_session(tab_id)
        } else {
            self.glass_loading_tabs.remove(&tab_id);
            String::new()
        };
        if matches!(to, Location::Web(_)) && try_glass_first {
            self.glass_loading_tabs
                .insert(tab_id, (load_gen, session.clone()));
        } else {
            self.glass_loading_tabs.remove(&tab_id);
        }

        let Some(tab) = self.tabs.by_id_mut(tab_id) else { return };
        if push_history {
            let prev_loc = tab.location.clone();
            let prev_scroll = tab.scroll;
            if !was_glass && prev_loc != Location::Start {
                tab.save_current_to_bfcache();
            }
            tab.back_stack.push((prev_loc, prev_scroll));
            tab.forward_stack.clear();
        }

        match &to {
            Location::Start => {
                tab.location = Location::Start;
                tab.title = "Start".into();
                tab.security = SecurityKind::Internal;
                tab.layout = None;
                tab.reader = None;
                tab.reader_mode = false;
                tab.error = None;
                tab.loading_gen = None;
                tab.status.clear();
                tab.scroll = restore_scroll.unwrap_or(0.0);
                if is_active {
                    self.serial += 1;
                    self.band = None;
                    self.sync_scroller();
                    self.log_start_loaded();
                }
            }
            Location::Web(url) => {
                tab.loading_gen = Some(load_gen);
                tab.status = if try_glass_first {
                    format!("Live {}…", url.host())
                } else {
                    format!("Loading {}…", url.host())
                };
                tab.error = None;
                let msg_tx = self.msg_tx.clone();
                let url_clone = url.clone();
                let loc_clone = to.clone();
                let cancel = is_active.then(|| Arc::clone(&self.cancel_gen));
                std::thread::spawn(move || {
                    let cancel_ref = cancel.as_ref();
                    let mut glass_unavailable = false;

                    // 1. Live-First VioletGlass open (when configured, reachable, and preferred,
                    //    or explicitly requested via ForceGlass). Falls back seamlessly to Native
                    //    Zero-JS if Mac companion / PhoneLink proxy is offline!
                    if let Some(cfg) = &glass_cfg
                        && try_glass_first
                    {
                        let started = Instant::now();
                        let client = GlassClient::new(cfg.clone());
                        match client.open(&session, &url_clone.document(), 360, 636, 2, "auto", dark) {
                            Ok(vds_page) => {
                                let (frame, initial_tile) = fetch_glass_frames(&client, &vds_page);
                                let _ = msg_tx.send(MainMsg::Loaded(LoadResult {
                                    tab_id,
                                    generation: load_gen,
                                    location: loc_clone,
                                    restore_scroll,
                                    glass_unavailable: false,
                                    result: Ok(LoadPayload::Glass {
                                        page: vds_page,
                                        frame,
                                        initial_tile,
                                        fetch_ms: started.elapsed().as_millis(),
                                        auto_escalated: false,
                                    }),
                                }));
                                return;
                            }
                            Err(e) => {
                                if nav_mode == NavMode::ForceGlass {
                                    let _ = msg_tx.send(MainMsg::Loaded(LoadResult {
                                        tab_id,
                                        generation: load_gen,
                                        location: loc_clone,
                                        restore_scroll,
                                        glass_unavailable: vds::is_glass_unavailable_error(&e),
                                        result: Err(e),
                                    }));
                                    return;
                                }
                                glass_unavailable = vds::is_glass_unavailable_error(&e);
                                println!("ladybird: VioletGlass unavailable ({e}), falling back to Native");
                            }
                        }
                    }

                    // 2. Native Zero-JS path (for lite/YouTube/LAN hosts, user-pinned Native hosts,
                    //    or seamless offline fallback when Mac VioletGlass is unreachable).
                    let fetched = if bypass_cache {
                        net::load_uncached(&url_clone, net::ResourceKind::Html, cancel_ref, load_gen)
                    } else {
                        net::load_with_fallback(&url_clone, upgraded_from_bare, cancel_ref, load_gen)
                    };
                    let glass_ctx = if matches!(nav_mode, NavMode::Auto | NavMode::AutoPreferLive)
                        && glass_ready
                        && !glass_unavailable
                        && !try_glass_first
                    {
                        glass_cfg.as_ref().map(|c| (c, session.as_str(), dark))
                    } else {
                        None
                    };
                    let result = fetched
                        .map(|loaded| {
                            prepare_or_escalate(
                                &url_clone.document(),
                                loaded,
                                true,
                                cancel_ref,
                                load_gen,
                                glass_ctx,
                            )
                        })
                        .map_err(|e| e.to_string());
                    let _ = msg_tx.send(MainMsg::Loaded(LoadResult {
                        tab_id,
                        generation: load_gen,
                        location: loc_clone,
                        restore_scroll,
                        glass_unavailable,
                        result,
                    }));
                });
            }
        }
    }

    fn apply_loaded(&mut self, loaded: LoadResult) {
        let is_active = self.tabs.current().id == loaded.tab_id;
        let Some(tab) = self.tabs.by_id_mut(loaded.tab_id) else { return };
        if tab.loading_gen != Some(loaded.generation) {
            return;
        }
        tab.loading_gen = None;
        tab.status.clear();
        self.glass_loading_tabs.remove(&loaded.tab_id);

        if loaded.glass_unavailable {
            self.glass_backoff_until = Some(Instant::now() + GLASS_OFFLINE_BACKOFF);
        }

        match loaded.result {
            Ok(LoadPayload::Native(fetched)) => {
                let started = Instant::now();
                let Fetched {
                    page,
                    security: net_sec,
                    from_cache,
                    blocked_trackers,
                    document,
                    styles,
                    rule_count,
                    reader,
                    parse_ms,
                } = fetched;
                let layout = layout::layout(&document, &styles, &self.web_fonts, violet::W as i32);
                let title = document.title();

                let shown_as = page.url.document();
                println!(
                    "ladybird: loaded {} status={} elements={} rules={} links={} height={} title={:?} parse={}ms layout={}ms{}",
                    shown_as,
                    page.status,
                    document.elements(),
                    rule_count,
                    layout.links.len(),
                    layout.height,
                    title,
                    parse_ms,
                    started.elapsed().as_millis(),
                    if from_cache { " cached" } else { "" }
                );

                // Collect unique uncached image URLs with per-slot target widths so all
                // page thumbnails stay comfortably inside the 8 MiB ImageCache budget.
                let mut image_jobs: Vec<(Url, u32)> = Vec::new();
                let mut seen_imgs: Vec<String> = Vec::new();
                for slot in &layout.images {
                    if image_jobs.len() >= MAX_PAGE_IMAGES {
                        break;
                    }
                    let Some(u) = page.url.join(&slot.src) else { continue };
                    let key = u.document();
                    if self.image_cache.peek(&key).is_some() || seen_imgs.contains(&key) {
                        continue;
                    }
                    let slot_w = slot.rect.width().clamp(64, image::MAX_DISPLAY_WIDTH as i32) as u32;
                    let max_w = if image_jobs.len() < ABOVE_FOLD_IMAGES {
                        slot_w
                    } else {
                        slot_w.min(360)
                    };
                    seen_imgs.push(key);
                    image_jobs.push((u, max_w));
                }
                let page_url_for_imgs = page.url.clone();

                let security = map_security(net_sec);
                let scroll = if let Some(s) = loaded.restore_scroll {
                    s
                } else if let Some(frag) = &page.url.fragment {
                    layout.anchors.get(frag).copied().unwrap_or(0) as f32 / fp::SCALE
                } else {
                    0.0
                };

                let url_doc = page.url.document();
                let final_title = if title.trim().is_empty() {
                    host_label(&url_doc)
                } else {
                    title.trim().to_string()
                };

                tab.location = Location::Web(page.url.clone());
                tab.title = final_title.clone();
                tab.security = security;
                tab.blocked_trackers = blocked_trackers;
                tab.layout = Some(layout);
                tab.reader = reader;
                tab.reader_mode = false;
                tab.error = None;
                tab.scroll = scroll;
                tab.form_values.clear();

                // Close any previous VioletGlass session on this tab now that it's Native.
                self.close_glass_session(loaded.tab_id);

                self.store.record_visit(&final_title, &url_doc);
                self.save_store();
                self.tabs.evict_old_layouts();

                self.spawn_image_fetch(
                    loaded.tab_id,
                    image_jobs,
                    page_url_for_imgs,
                    loaded.generation,
                    is_active,
                );

                if is_active {
                    self.serial += 1;
                    self.sync_scroller();
                }
            }
            Ok(LoadPayload::Glass {
                mut page,
                frame,
                initial_tile,
                fetch_ms,
                auto_escalated,
            }) => {
                let started = Instant::now();
                let fallback_url = match &loaded.location {
                    Location::Web(u) => u.clone(),
                    Location::Start => Url::parse("https://about.invalid/").unwrap(),
                };
                let final_url = Url::parse(&page.url).unwrap_or(fallback_url);
                let url_doc = final_url.document();
                if auto_escalated {
                    self.escalated_hosts.insert(Store::normalize_host(final_url.host()));
                    if let Location::Web(orig) = &loaded.location {
                        self.escalated_hosts.insert(Store::normalize_host(orig.host()));
                    }
                }
                let final_title = if page.title.trim().is_empty() {
                    host_label(&url_doc)
                } else {
                    page.title.trim().to_string()
                };
                let security = if final_url.https {
                    SecurityKind::SecureHttps
                } else {
                    SecurityKind::InsecureHttp
                };

                let mut tiles = Vec::new();
                if let Some(t) = initial_tile {
                    if t.doc_h >= page.vh && t.doc_h > page.h {
                        page.h = t.doc_h;
                        page.tile_count = ((page.h / page.tile_h.max(64.0)).ceil() as u32)
                            .clamp(1, vds::MAX_VDS_TILES);
                    }
                    println!(
                        "ladybird: glass tile idx={} {}x{} y={:.0} h={:.0} seq={}",
                        t.idx, t.img.width, t.img.height, t.tile_y, t.tile_h, page.seq
                    );
                    tiles.push(CachedTile {
                        idx: t.idx,
                        y_logical: t.tile_y,
                        img: Rc::new(t.img),
                        stale: false,
                    });
                }

                let reader = vds::vds_to_reader(&page);
                let logged_h = fp::px(page.h).max(1);
                println!(
                    "ladybird: loaded {} status=200 elements={} rules=0 links={} height={} title={:?} parse={}ms layout={}ms glass={} bytes={}",
                    url_doc,
                    page.tile_count,
                    page.links.len(),
                    logged_h,
                    final_title,
                    fetch_ms,
                    started.elapsed().as_millis(),
                    page.mode.as_str(),
                    page.raw_bytes,
                );
                if let Some(ref f) = frame {
                    println!(
                        "ladybird: glass frame {}x{} scroll={:.0} mode={}",
                        f.width,
                        f.height,
                        page.scroll_y,
                        page.mode.as_str()
                    );
                }

                let scroll = loaded.restore_scroll.unwrap_or(page.scroll_y).max(0.0);
                let session = page.session.clone();
                let mode = page.mode;
                let sticky_canvas = page.sticky_canvas;
                let settling = page.settling;
                let page_scroll_y = page.scroll_y;
                let frame_rc = frame.map(Rc::new);

                tab.location = Location::Web(final_url);
                tab.title = final_title.clone();
                tab.security = security;
                tab.blocked_trackers = 0;
                tab.layout = None;
                tab.reader = reader;
                tab.reader_mode = false;
                tab.error = None;
                tab.scroll = scroll;
                tab.form_values.clear();

                self.glass_backoff_until = None;
                self.glass_tabs.insert(
                    loaded.tab_id,
                    GlassTabState {
                        session: session.clone(),
                        nav_gen: loaded.generation,
                        mode,
                        sticky_canvas,
                        page,
                        frame: frame_rc,
                        tiles,
                        failed_tiles: HashMap::new(),
                        frame_scroll_y: page_scroll_y,
                        remote_scroll_y: page_scroll_y,
                        scroll_epoch: 1,
                        min_frame_epoch: 1,
                        scroll_inflight: false,
                        interaction_inflight: false,
                    },
                );

                self.store.record_visit(&final_title, &url_doc);
                self.save_store();
                self.tabs.evict_old_layouts();
                self.evict_inactive_glass_tiles();

                // Progressive 2-phase open: Frame 1 painted immediately; fetch settled Frame 2 async!
                if settling
                    && let Some(cfg) = self.glass_config.clone()
                {
                    let msg_tx = self.msg_tx.clone();
                    let ref_tab = loaded.tab_id;
                    let ref_gen = loaded.generation;
                    let ref_sess = session;
                    std::thread::spawn(move || {
                        let client = GlassClient::new(cfg);
                        let res = client.refresh(&ref_sess).map(|p| {
                            let (f, init_tile) = fetch_glass_frames(&client, &p);
                            (p, f, init_tile)
                        });
                        let _ = msg_tx.send(MainMsg::GlassRefresh(GlassRefreshResult {
                            tab_id: ref_tab,
                            generation: ref_gen,
                            session: ref_sess,
                            result: res,
                        }));
                    });
                }

                if is_active {
                    self.serial += 1;
                    self.sync_scroller();
                    self.ensure_tiles_for_scroll();
                }
            }
            Err(err_msg) => {
                let url_text = loaded.location.text();
                println!("ladybird: failed {} {err_msg}", url_text);
                let lower = err_msg.to_ascii_lowercase();
                let is_tls = lower.contains("tls") || lower.contains("cert") || lower.contains("handshake");
                let title = if is_tls {
                    "Security Warning"
                } else if lower.contains("timeout") || lower.contains("timed out") {
                    "Connection Timed Out"
                } else if lower.contains("dns") || lower.contains("resolve") || lower.contains("lookup") {
                    "Address Not Found"
                } else {
                    "Could Not Load Page"
                };
                tab.location = loaded.location;
                tab.title = title.into();
                tab.security = SecurityKind::Error;
                tab.layout = None;
                tab.reader = None;
                tab.reader_mode = false;
                tab.scroll = 0.0;
                tab.error = Some(ErrorInfo {
                    title: title.into(),
                    url: url_text,
                    reason: err_msg,
                    is_tls,
                });
                self.close_glass_session(loaded.tab_id);
                if is_active {
                    self.serial += 1;
                    self.band = None;
                    self.sync_scroller();
                }
            }
        }
    }

    fn spawn_image_fetch(
        &mut self,
        tab_id: u64,
        image_jobs: Vec<(Url, u32)>,
        page_url_for_imgs: Url,
        load_gen: u64,
        is_active: bool,
    ) {
        if image_jobs.is_empty() || !is_active {
            return;
        }
        self.images_inflight += 1;
        let msg_tx = self.msg_tx.clone();
        let cancel = Arc::clone(&self.cancel_gen);
        std::thread::spawn(move || {
            let jobs = Arc::new(image_jobs);
            let next_idx = Arc::new(AtomicUsize::new(0));
            let workers = jobs.len().min(3);
            std::thread::scope(|s| {
                for _ in 0..workers {
                    let jobs = Arc::clone(&jobs);
                    let next_idx = Arc::clone(&next_idx);
                    let cancel = Arc::clone(&cancel);
                    let msg_tx = msg_tx.clone();
                    let page_url = page_url_for_imgs.clone();
                    s.spawn(move || loop {
                        if cancel.load(Ordering::Relaxed) != load_gen {
                            break;
                        }
                        let i = next_idx.fetch_add(1, Ordering::Relaxed);
                        if i >= jobs.len() {
                            break;
                        }
                        let (ref u, target_w) = jobs[i];
                        let key = u.document();
                        let batch = net::fetch_subresources(
                            std::slice::from_ref(u),
                            net::ResourceKind::Image,
                            Some(&page_url),
                            Some(&cancel),
                            load_gen,
                        );
                        if let Some(item) = batch.items.into_iter().next()
                            && let Some(p) = item.page
                            && p.status == 200
                            && let Some(img) = image::decode(&p.body, target_w)
                        {
                            let _ = msg_tx.send(MainMsg::ImageReady(ImageStreamResult {
                                tab_id,
                                generation: load_gen,
                                key,
                                image: Some(img),
                                done: false,
                            }));
                        }
                    });
                }
            });
            let _ = msg_tx.send(MainMsg::ImageReady(ImageStreamResult {
                tab_id,
                generation: load_gen,
                key: String::new(),
                image: None,
                done: true,
            }));
        });
    }

    /// Ensure all visible Retina tiles + lookahead neighbors (`cur+1`, `cur-1`, `cur+2`)
    /// are cached or queued on the dedicated background `GlassTileWorker`.
    fn ensure_tiles_for_scroll(&mut self) {
        let tab_id = self.tabs.current().id;
        if self.tabs.current().loading_gen.is_some() {
            return;
        }
        let Some(worker) = &self.glass_tile_worker else { return };
        let view_h = self.view_height().max(64.0);
        let scroll_y = self.flow.offset().clamp(0.0, self.max_scroll());
        let Some(gs) = self.glass_tabs.get(&tab_id) else { return };
        if gs.mode != GlassMode::Tiles || gs.interaction_inflight {
            return;
        }
        let tile_h = gs.page.tile_h.max(64.0);
        let tile_count = gs.page.tile_count.max(1);
        let first_idx = ((scroll_y / tile_h).floor() as u32).min(tile_count - 1);
        let last_idx = (((scroll_y + view_h - 1.0) / tile_h).floor() as u32).min(tile_count - 1);

        let mut want: Vec<u32> = Vec::with_capacity(6);
        for idx in first_idx..=last_idx {
            want.push(idx);
        }
        if last_idx + 1 < tile_count {
            want.push(last_idx + 1);
        }
        if first_idx > 0 {
            want.push(first_idx - 1);
        }
        if last_idx + 2 < tile_count {
            want.push(last_idx + 2);
        }

        let mut jobs: Vec<TileJob> = Vec::new();
        for idx in want {
            let has_fresh = gs.tiles.iter().any(|t| t.idx == idx && !t.stale);
            let exhausted = gs.failed_tiles.get(&idx).copied().unwrap_or(0) >= MAX_TILE_RETRIES;
            if has_fresh || exhausted {
                continue;
            }
            jobs.push(TileJob {
                tab_id,
                session: gs.session.clone(),
                seq: gs.page.seq,
                idx,
                tile_h,
            });
        }
        if !jobs.is_empty() {
            worker.sync_desired(jobs);
        } else {
            worker.clear_pending();
        }
    }

    fn apply_glass_tile_ready(&mut self, msg: GlassTileResult) -> bool {
        if let Some(tw) = &self.glass_tile_worker {
            tw.mark_applied(&msg.session, msg.seq, msg.idx);
        }
        let is_active = self.tabs.current().id == msg.tab_id;
        let scroll_y = self.flow.offset().max(0.0);
        let view_h = self.view_height().max(64.0);
        let mut doc_grew = false;
        let mut should_retry = false;
        let overlaps_viewport;
        {
            let Some(gs) = self.glass_tabs.get_mut(&msg.tab_id) else {
                return false;
            };
            // Reject only strictly older seq tiles; accept newer seq tiles seamlessly!
            if gs.session != msg.session || msg.seq < gs.page.seq || gs.mode != GlassMode::Tiles {
                return false;
            }
            if msg.seq > gs.page.seq {
                gs.page.seq = msg.seq;
                for t in &mut gs.tiles {
                    t.stale = true;
                }
                gs.failed_tiles.clear();
            }
            if let Some(img) = msg.frame {
                self.glass_backoff_until = None;
                gs.failed_tiles.remove(&msg.idx);
                let tile_h = gs.page.tile_h.max(64.0);
                let center_idx = ((scroll_y + view_h * 0.5) / tile_h).floor() as i32;

                println!(
                    "ladybird: glass tile idx={} {}x{} y={:.0} h={:.0} seq={}",
                    msg.idx, img.width, img.height, msg.tile_y, msg.tile_h, msg.seq
                );
                gs.tiles.retain(|t| t.idx != msg.idx);
                gs.tiles.push(CachedTile {
                    idx: msg.idx,
                    y_logical: msg.tile_y,
                    img: Rc::new(img),
                    stale: false,
                });
                while gs.tiles.len() > MAX_TILES_PER_TAB {
                    // Evict stale tiles first, then furthest index from current scroll center.
                    if let Some((evict_pos, _)) = gs
                        .tiles
                        .iter()
                        .enumerate()
                        .max_by_key(|(_, t)| (t.stale, (t.idx as i32 - center_idx).abs()))
                    {
                        gs.tiles.remove(evict_pos);
                    } else {
                        break;
                    }
                }
                if msg.doc_h >= gs.page.vh && (msg.doc_h - gs.page.h).abs() > 2.0 {
                    if msg.doc_h > gs.page.h {
                        // Document grew after lazy scroll hydration: clear prior 404/failure markers!
                        gs.failed_tiles.clear();
                    }
                    gs.page.h = msg.doc_h;
                    gs.page.tile_count = ((msg.doc_h / tile_h).ceil() as u32).clamp(1, vds::MAX_VDS_TILES);
                    doc_grew = true;
                }
                overlaps_viewport =
                    msg.tile_y < scroll_y + view_h + 4.0 && msg.tile_y + msg.tile_h > scroll_y - 4.0;
            } else {
                if msg.not_found {
                    gs.failed_tiles.insert(msg.idx, MAX_TILE_RETRIES);
                } else {
                    let count = gs.failed_tiles.entry(msg.idx).or_insert(0);
                    *count = count.saturating_add(1);
                    if *count < MAX_TILE_RETRIES {
                        should_retry = true;
                    }
                }
                overlaps_viewport = false;
            }
        }
        if is_active && doc_grew {
            let view = self.view_height();
            let max = self.max_scroll();
            self.flow.resize(view, max);
            self.ensure_tiles_for_scroll();
        } else if is_active && should_retry {
            self.ensure_tiles_for_scroll();
        }
        is_active && overlaps_viewport
    }

    fn toggle_glass_mode(&mut self) {
        if self.glass_config.is_none() {
            return;
        }
        let tab_id = self.tabs.current().id;
        let Location::Web(url) = self.tabs.current().location.clone() else {
            return;
        };
        let scroll = self.tabs.current().scroll;
        let norm = Store::normalize_host(url.host());
        if self.glass_tabs.contains_key(&tab_id) {
            self.store.set_live_host(url.host(), false);
            self.escalated_hosts.remove(&norm);
            self.native_override_hosts.insert(norm);
            self.save_store();
            self.close_glass_session(tab_id);
            println!("ladybird: glass toggle -> native {}", url.document());
            self.notify("Native Mode", "Local Phone 0-JS");
            self.navigate_tab_mode(
                tab_id,
                Location::Web(url),
                false,
                Some(scroll),
                false,
                false,
                NavMode::ForceNative,
            );
        } else {
            self.native_override_hosts.remove(&norm);
            self.glass_backoff_until = None;
            self.store.set_live_host(url.host(), true);
            self.save_store();
            println!("ladybird: glass toggle -> live {}", url.document());
            self.notify("Live Mode", "Mac WKWebView Companion");
            self.navigate_tab_mode(
                tab_id,
                Location::Web(url),
                false,
                Some(scroll),
                false,
                false,
                NavMode::ForceGlass,
            );
        }
    }

    fn maybe_sync_glass_scroll(&mut self, final_settle: bool) {
        let tab_id = self.tabs.current().id;
        let Some(worker) = &self.glass_scroll_worker else { return };
        let target = self.flow.offset().clamp(0.0, self.max_scroll());
        let Some(gs) = self.glass_tabs.get_mut(&tab_id) else { return };
        if gs.mode != GlassMode::Canvas {
            return;
        }
        let delta = (target - gs.remote_scroll_y).abs();
        if !final_settle && delta < 4.0 {
            return;
        }
        if final_settle && delta < 2.0 && gs.frame.as_ref().is_some_and(|f| f.width >= image::MAX_DISPLAY_WIDTH) {
            // Already have a crisp full-res Retina frame at this scroll position!
            worker.cancel_pending();
            return;
        }
        gs.remote_scroll_y = target;
        gs.scroll_epoch = gs.scroll_epoch.saturating_add(1);
        if final_settle {
            // Drop any older in-flight draft frame results so zero stale frames paint after lift.
            gs.min_frame_epoch = gs.scroll_epoch;
        }
        gs.scroll_inflight = true;
        worker.enqueue(ScrollJob {
            tab_id,
            session: gs.session.clone(),
            scroll_y: target,
            final_quality: final_settle,
            epoch: gs.scroll_epoch,
        });
    }

    fn apply_glass_scroll_frame(&mut self, msg: GlassScrollFrameResult) -> bool {
        let is_active = self.tabs.current().id == msg.tab_id;
        let Some(gs) = self.glass_tabs.get_mut(&msg.tab_id) else {
            return false;
        };
        if gs.session != msg.session {
            return false;
        }
        if msg.epoch >= gs.scroll_epoch {
            gs.scroll_inflight = false;
        }
        // Discard stale draft frames superseded by a drag-end final settle, or error clears.
        if msg.epoch < gs.min_frame_epoch {
            return false;
        }
        let Some(frame) = msg.frame else {
            return false;
        };
        let fw = frame.width;
        let fh = frame.height;
        gs.frame = Some(Rc::new(frame));
        gs.frame_scroll_y = msg.scroll_y;
        gs.mode = msg.mode;
        gs.sticky_canvas = msg.sticky_canvas;
        if msg.doc_h >= gs.page.vh {
            gs.page.h = msg.doc_h;
        }
        gs.page.scroll_y = msg.scroll_y;
        gs.page.seq = msg.seq;
        self.glass_backoff_until = None;
        println!(
            "ladybird: glass frame {}x{} scroll={:.0} mode={} seq={}{}{}",
            fw,
            fh,
            msg.scroll_y,
            msg.mode.as_str(),
            msg.seq,
            if msg.final_quality { " final" } else { " draft" },
            if msg.is_h264 { " h264" } else { "" }
        );
        if is_active {
            let view = self.view_height();
            let max = self.max_scroll();
            self.flow.resize(view, max);
        }
        is_active
    }

    fn send_glass_tap(&mut self, vx: f32, vy: f32) {
        let tab_id = self.tabs.current().id;
        let Some(cfg) = self.glass_config.clone() else { return };
        let scroll_y = self.flow.offset().max(0.0);
        let Some(gs) = self.glass_tabs.get_mut(&tab_id) else { return };
        if gs.interaction_inflight {
            return;
        }
        gs.interaction_inflight = true;
        let session = gs.session.clone();
        let nav_gen = gs.nav_gen;
        let msg_tx = self.msg_tx.clone();
        std::thread::spawn(move || {
            let client = GlassClient::new(cfg);
            let result = client.tap(&session, vx, vy, scroll_y).map(|page| {
                let (frame, canvas_frames) = fetch_glass_frames(&client, &page);
                (page, frame, canvas_frames)
            });
            let _ = msg_tx.send(MainMsg::GlassInteraction(GlassInteractionResult {
                tab_id,
                generation: nav_gen,
                session,
                kind: GlassInteractionKind::Tap,
                result,
            }));
        });
    }

    fn send_glass_input(&mut self, input_id: String, value: String, submit: bool) {
        let tab_id = self.tabs.current().id;
        let Some(cfg) = self.glass_config.clone() else { return };
        let Some(gs) = self.glass_tabs.get_mut(&tab_id) else { return };
        gs.interaction_inflight = true;
        let session = gs.session.clone();
        let nav_gen = gs.nav_gen;
        let msg_tx = self.msg_tx.clone();
        std::thread::spawn(move || {
            let client = GlassClient::new(cfg);
            let result = client.input(&session, &input_id, &value, submit).map(|page| {
                let (frame, canvas_frames) = fetch_glass_frames(&client, &page);
                (page, frame, canvas_frames)
            });
            let _ = msg_tx.send(MainMsg::GlassInteraction(GlassInteractionResult {
                tab_id,
                generation: nav_gen,
                session,
                kind: GlassInteractionKind::Input,
                result,
            }));
        });
    }

    fn apply_glass_interaction(&mut self, msg: GlassInteractionResult) -> bool {
        let is_active = self.tabs.current().id == msg.tab_id;
        let matches_session = self
            .glass_tabs
            .get(&msg.tab_id)
            .is_some_and(|gs| gs.session == msg.session && gs.nav_gen == msg.generation);
        let tab_loading = self
            .tabs
            .by_id_mut(msg.tab_id)
            .is_some_and(|t| t.loading_gen.is_some());
        if !matches_session || tab_loading {
            if let Some(gs) = self.glass_tabs.get_mut(&msg.tab_id)
                && gs.session == msg.session
                && gs.nav_gen == msg.generation
            {
                gs.interaction_inflight = false;
            }
            return false;
        }
        if let Some(gs) = self.glass_tabs.get_mut(&msg.tab_id) {
            gs.interaction_inflight = false;
        }

        match msg.result {
            Ok((mut page, frame, initial_tile)) => {
                self.glass_backoff_until = None;
                let reader = vds::vds_to_reader(&page);
                let mode = page.mode;
                let page_scroll = page.scroll_y;
                let settling = page.settling;
                let focused_id = page.focused_input.clone();
                let focused_inp = focused_id
                    .as_deref()
                    .and_then(|id| page.inputs.iter().enumerate().find(|(_, i)| i.id == id))
                    .map(|(idx, inp)| (idx, inp.clone()));

                if let Some(ref f) = frame {
                    println!(
                        "ladybird: glass frame {}x{} scroll={:.0} mode={} seq={}",
                        f.width,
                        f.height,
                        page_scroll,
                        mode.as_str(),
                        page.seq
                    );
                }

                let mut url_changed = false;
                let mut visit_record: Option<(String, String)> = None;
                if let Some(tab) = self.tabs.by_id_mut(msg.tab_id) {
                    if let Some(new_url) = Url::parse(&page.url) {
                        let new_loc = Location::Web(new_url.clone());
                        if tab.location != new_loc {
                            url_changed = true;
                            if tab.location != Location::Start && !tab.location.same_document(&new_loc) {
                                let prev_loc = tab.location.clone();
                                let prev_scroll = tab.scroll;
                                tab.back_stack.push((prev_loc, prev_scroll));
                                tab.forward_stack.clear();
                            }
                            tab.location = new_loc;
                            tab.security = if new_url.https {
                                SecurityKind::SecureHttps
                            } else {
                                SecurityKind::InsecureHttp
                            };
                            let url_doc = new_url.document();
                            let title = if page.title.trim().is_empty() {
                                host_label(&url_doc)
                            } else {
                                page.title.trim().to_string()
                            };
                            visit_record = Some((title, url_doc));
                        }
                    }
                    if !page.title.trim().is_empty() {
                        tab.title = page.title.trim().to_string();
                    } else if let Some((ref title, _)) = visit_record {
                        tab.title = title.clone();
                    }
                    tab.layout = None;
                    tab.reader = reader;
                    if url_changed {
                        tab.scroll = page_scroll;
                    }
                }
                if let Some((title, url_doc)) = visit_record {
                    let logged_h = fp::px(page.h).max(1);
                    println!(
                        "ladybird: loaded {} status=200 elements={} rules=0 links={} height={} title={:?} parse=0ms layout=0ms glass={} bytes={}",
                        url_doc,
                        page.tile_count,
                        page.links.len(),
                        logged_h,
                        title,
                        mode.as_str(),
                        page.raw_bytes,
                    );
                    self.store.record_visit(&title, &url_doc);
                    self.save_store();
                }

                let mut seq_bumped = false;
                if let Some(gs) = self.glass_tabs.get_mut(&msg.tab_id) {
                    let seq_changed = page.seq != gs.page.seq || gs.mode != mode;
                    if seq_changed {
                        seq_bumped = true;
                        if url_changed || gs.mode != mode {
                            gs.tiles.clear();
                        } else {
                            // Keep previous tiles as zero-flash visual fallback while fresh tiles arrive!
                            for t in &mut gs.tiles {
                                t.stale = true;
                            }
                        }
                        gs.failed_tiles.clear();
                    }
                    if let Some(t) = initial_tile {
                        if t.doc_h >= page.vh && t.doc_h > page.h {
                            page.h = t.doc_h;
                            page.tile_count = ((page.h / page.tile_h.max(64.0)).ceil() as u32)
                                .clamp(1, vds::MAX_VDS_TILES);
                        }
                        println!(
                            "ladybird: glass tile idx={} {}x{} y={:.0} h={:.0} seq={}",
                            t.idx, t.img.width, t.img.height, t.tile_y, t.tile_h, page.seq
                        );
                        gs.tiles.retain(|c| c.idx != t.idx);
                        gs.tiles.push(CachedTile {
                            idx: t.idx,
                            y_logical: t.tile_y,
                            img: Rc::new(t.img),
                            stale: false,
                        });
                    }
                    gs.mode = mode;
                    gs.sticky_canvas = page.sticky_canvas;
                    if let Some(f) = frame {
                        gs.frame = Some(Rc::new(f));
                        gs.frame_scroll_y = page_scroll;
                    }
                    gs.page = page;
                }

                if url_changed
                    && settling
                    && let Some(cfg) = self.glass_config.clone()
                {
                    let msg_tx = self.msg_tx.clone();
                    let ref_tab = msg.tab_id;
                    let ref_gen = msg.generation;
                    let ref_sess = msg.session;
                    std::thread::spawn(move || {
                        let client = GlassClient::new(cfg);
                        let res = client.refresh(&ref_sess).map(|p| {
                            let (f, init_tile) = fetch_glass_frames(&client, &p);
                            (p, f, init_tile)
                        });
                        let _ = msg_tx.send(MainMsg::GlassRefresh(GlassRefreshResult {
                            tab_id: ref_tab,
                            generation: ref_gen,
                            session: ref_sess,
                            result: res,
                        }));
                    });
                }

                if is_active {
                    if seq_bumped
                        && let Some(tw) = &self.glass_tile_worker
                    {
                        tw.clear();
                    }
                    self.serial += 1;
                    self.band = None;
                    let view = self.view_height();
                    let max = self.max_scroll();
                    self.flow.resize(view, max);
                    if url_changed {
                        self.sync_scroller();
                    }
                    self.ensure_tiles_for_scroll();
                    if msg.kind == GlassInteractionKind::Tap
                        && let Some((idx, inp)) = focused_inp
                    {
                        self.start_editing_form(ActiveForm {
                            password: inp.kind == "password",
                            form_idx: idx,
                            form_id: idx + 1,
                            action: format!("glass:{}", inp.id),
                            method: "GLASS".into(),
                            name: inp.id.clone(),
                            placeholder: inp.ph,
                            value: inp.val,
                            hidden_inputs: Vec::new(),
                            glass_input_id: Some(inp.id),
                        });
                    }
                }
                true
            }
            Err(e) => {
                println!("ladybird: glass interaction error: {e}");
                if is_active {
                    self.ensure_tiles_for_scroll();
                }
                false
            }
        }
    }

    /// Apply asynchronous Frame 2 from `POST /v1/refresh` after a progressive `settling: true` open,
    /// preserving the user's current scroll position and never interrupting active form/address edits.
    fn apply_glass_refresh(&mut self, msg: GlassRefreshResult) -> bool {
        let is_active = self.tabs.current().id == msg.tab_id;
        if is_active && !matches!(self.edit, EditMode::None) {
            return false;
        }
        let matches_session = self
            .glass_tabs
            .get(&msg.tab_id)
            .is_some_and(|gs| gs.session == msg.session && gs.nav_gen == msg.generation);
        if !matches_session {
            return false;
        }
        let Ok((mut page, frame, initial_tile)) = msg.result else {
            return false;
        };
        self.glass_backoff_until = None;
        let mode = page.mode;
        let sticky_canvas = page.sticky_canvas;
        let page_scroll = page.scroll_y;
        let reader = vds::vds_to_reader(&page);
        let logged_h = fp::px(page.h).max(1);
        println!(
            "ladybird: glass refreshed {} tiles={} links={} height={} mode={} seq={}",
            page.url,
            page.tile_count,
            page.links.len(),
            logged_h,
            mode.as_str(),
            page.seq,
        );

        if let Some(tab) = self.tabs.by_id_mut(msg.tab_id) {
            if let Some(new_url) = Url::parse(&page.url) {
                let new_loc = Location::Web(new_url.clone());
                if tab.location != new_loc {
                    tab.location = new_loc;
                    tab.security = if new_url.https {
                        SecurityKind::SecureHttps
                    } else {
                        SecurityKind::InsecureHttp
                    };
                }
            }
            if !page.title.trim().is_empty() {
                tab.title = page.title.trim().to_string();
            }
            tab.layout = None;
            tab.reader = reader;
        }
        let mut seq_bumped = false;
        if let Some(gs) = self.glass_tabs.get_mut(&msg.tab_id) {
            if page.seq != gs.page.seq || gs.mode != mode {
                seq_bumped = true;
                if gs.mode != mode {
                    gs.tiles.clear();
                } else {
                    // Preserve scrolled tiles as visual fallback until fresh seq tiles arrive!
                    for t in &mut gs.tiles {
                        t.stale = true;
                    }
                }
                gs.failed_tiles.clear();
            }
            if let Some(t) = initial_tile {
                if t.doc_h >= page.vh && t.doc_h > page.h {
                    page.h = t.doc_h;
                    page.tile_count = ((page.h / page.tile_h.max(64.0)).ceil() as u32)
                        .clamp(1, vds::MAX_VDS_TILES);
                }
                gs.tiles.retain(|c| c.idx != t.idx);
                gs.tiles.push(CachedTile {
                    idx: t.idx,
                    y_logical: t.tile_y,
                    img: Rc::new(t.img),
                    stale: false,
                });
            }
            gs.mode = mode;
            gs.sticky_canvas = sticky_canvas;
            if let Some(f) = frame {
                gs.frame = Some(Rc::new(f));
                gs.frame_scroll_y = page_scroll;
            }
            gs.page = page;
        }

        if is_active {
            if seq_bumped
                && let Some(tw) = &self.glass_tile_worker
            {
                tw.clear();
            }
            self.serial += 1;
            self.band = None;
            let view = self.view_height();
            let max = self.max_scroll();
            self.flow.resize(view, max);
            self.tabs.current_mut().scroll = self.flow.offset();
            self.ensure_tiles_for_scroll();
        }
        is_active
    }

    fn restore_from_bfcache(&mut self, target: &Location, restore_scroll: f32) -> bool {
        let tab_id = self.tabs.current().id;
        if let Location::Web(u) = target
            && self.glass_ready()
            && self.prefer_live_for(u)
        {
            // Never regress Back/Forward to a stale Native bfcache snapshot when this host
            // should load in `• Live` (unless the user explicitly pinned Native).
            let _ = self.tabs.current_mut().take_bfcache(target);
            return false;
        }
        let Some(entry) = self.tabs.current_mut().take_bfcache(target) else {
            return false;
        };
        self.close_glass_session(tab_id);
        let url_doc = entry.location.text();
        let links = entry.layout.links.len();
        let height = entry.layout.height;
        let title = entry.title.clone();
        let tab = self.tabs.current_mut();
        tab.location = entry.location;
        tab.title = entry.title;
        tab.security = entry.security;
        tab.layout = Some(entry.layout);
        tab.reader = entry.reader;
        tab.reader_mode = false;
        tab.error = None;
        tab.loading_gen = None;
        tab.status.clear();
        tab.blocked_trackers = entry.blocked_trackers;
        tab.scroll = restore_scroll;
        tab.form_values.clear();
        println!(
            "ladybird: loaded {} status=200 elements=0 rules=0 links={} height={} title={:?} parse=0ms layout=0ms bfcache",
            url_doc, links, height, title
        );
        self.serial += 1;
        self.sync_scroller();
        true
    }

    fn go_back(&mut self) {
        let Some((prev_loc, prev_scroll)) = self.tabs.current_mut().back_stack.pop() else {
            return;
        };
        let tab_id = self.tabs.current().id;
        let was_glass = self.glass_tabs.contains_key(&tab_id);
        let cur_loc = self.tabs.current().location.clone();
        let cur_scroll = self.tabs.current().scroll;
        self.tabs.current_mut().forward_stack.push((cur_loc.clone(), cur_scroll));
        if let Location::Web(u) = &prev_loc {
            println!("ladybird: back to {}", u.document());
        }
        if cur_loc.same_document(&prev_loc) && self.tabs.current().layout.is_some() {
            self.tabs.current_mut().scroll = prev_scroll;
            self.sync_scroller();
            return;
        }
        if !was_glass && cur_loc != Location::Start {
            self.tabs.current_mut().save_current_to_bfcache();
        }
        if self.restore_from_bfcache(&prev_loc, prev_scroll) {
            return;
        }
        self.navigate(prev_loc, false, Some(prev_scroll));
    }

    fn go_forward(&mut self) {
        let Some((next_loc, next_scroll)) = self.tabs.current_mut().forward_stack.pop() else {
            return;
        };
        let tab_id = self.tabs.current().id;
        let was_glass = self.glass_tabs.contains_key(&tab_id);
        let cur_loc = self.tabs.current().location.clone();
        let cur_scroll = self.tabs.current().scroll;
        self.tabs.current_mut().back_stack.push((cur_loc.clone(), cur_scroll));
        if cur_loc.same_document(&next_loc) && self.tabs.current().layout.is_some() {
            self.tabs.current_mut().scroll = next_scroll;
            self.sync_scroller();
            return;
        }
        if !was_glass && cur_loc != Location::Start {
            self.tabs.current_mut().save_current_to_bfcache();
        }
        if self.restore_from_bfcache(&next_loc, next_scroll) {
            return;
        }
        self.navigate(next_loc, false, Some(next_scroll));
    }

    fn reload_or_stop(&mut self) {
        if self.tabs.current().loading_gen.is_some() {
            let tab_id = self.tabs.current().id;
            self.generation += 1;
            self.cancel_gen.store(self.generation, Ordering::Relaxed);
            self.glass_loading_tabs.remove(&tab_id);
            let tab = self.tabs.current_mut();
            tab.loading_gen = None;
            tab.status.clear();
            self.notify("Stopped", "");
            return;
        }
        let tab_id = self.tabs.current().id;
        let loc = self.tabs.current().location.clone();
        let scroll = self.tabs.current().scroll;
        if loc != Location::Start {
            self.navigate_tab_opts(tab_id, loc, false, Some(scroll), false, true);
        }
    }

    fn resolve_href(&self, href: &str) -> Option<Url> {
        let base = match &self.tabs.current().location {
            Location::Web(u) => u.clone(),
            Location::Start => Url::parse("http://start/").unwrap(),
        };
        base.join(href).map(url::unwrap_redirect_url)
    }

    fn follow_href(&mut self, href: &str) {
        let Some(target) = self.resolve_href(href) else {
            self.notify("Unsupported link", "Only http and https open here");
            return;
        };
        if let Some(src) = extract_video_source(&target, &self.tabs.current().title) {
            self.open_video(src);
            return;
        }
        println!("ladybird: link {href} -> {}", target.document());
        if let Location::Web(base) = &self.tabs.current().location
            && target.document() == base.document()
            && let Some(frag) = &target.fragment
            && let Some(y) = self
                .tabs
                .current()
                .layout
                .as_ref()
                .and_then(|l| l.anchors.get(frag).copied())
        {
            let cur_loc = self.tabs.current().location.clone();
            let cur_scroll = self.tabs.current().scroll;
            self.tabs.current_mut().back_stack.push((cur_loc, cur_scroll));
            self.tabs.current_mut().scroll = y as f32 / fp::SCALE;
            self.sync_scroller();
            return;
        }
        // Keep links clicked inside an active `• Live` page in `• Live` (while still
        // keeping YouTube / LAN / user-pinned-Native hosts Native and falling back
        // gracefully to Native if the Mac companion is offline).
        let tab_id = self.tabs.current().id;
        let nav_mode = if self.glass_tabs.contains_key(&tab_id) {
            NavMode::AutoPreferLive
        } else {
            NavMode::Auto
        };
        self.navigate_tab_mode(tab_id, Location::Web(target), true, None, false, false, nav_mode);
    }

    fn open_video(&mut self, source: VideoSource) {
        self.close_video();
        self.close_keyboard();
        self.sheet = None;
        if !VideoPlayer::is_supported() {
            println!("ladybird: video requested (not supported on this host build)");
        } else {
            println!("ladybird: video start");
        }
        let player = VideoPlayer::start(source.clone());
        self.last_video_seq = 0;
        self.last_video_pos_s = u32::MAX;
        self.last_video_status.clear();
        self.active_player = Some((player, source, PlayerUi::new()));
    }

    fn close_video(&mut self) {
        if let Some((player, _, _)) = self.active_player.take() {
            player.stop();
            println!("ladybird: video closed");
        }
    }

    fn open_url_string(&mut self, url_str: &str) {
        if let Some((u, upgraded)) = interpret(url_str) {
            if let Some(src) = extract_video_source(&u, &host_label(&u.document())) {
                self.open_video(src);
                return;
            }
            let tab_id = self.tabs.current().id;
            self.navigate_tab_opts(tab_id, Location::Web(u), true, None, upgraded, false);
        } else {
            self.notify("Unsupported address", "Only http and https open here");
        }
    }

    fn submit_active_form(&mut self) {
        let form = match std::mem::replace(&mut self.edit, EditMode::None) {
            EditMode::Form(f) => f,
            other => {
                self.edit = other;
                return;
            }
        };
        self.keys.hide();
        self.tabs.current_mut().form_values.insert(form.form_idx, form.value.clone());
        if let Some(glass_id) = form.glass_input_id {
            self.send_glass_input(glass_id, form.value, true);
            return;
        }
        self.submit_form_by_id(form.form_id, &form.action, &form.method, &form.hidden_inputs, Some((&form.name, &form.value)));
    }

    fn submit_form_by_id(
        &mut self,
        form_id: usize,
        action: &str,
        method: &str,
        hidden_inputs: &[(String, String)],
        primary: Option<(&str, &str)>,
    ) {
        let mut params: Vec<(String, String)> = hidden_inputs.to_vec();
        let mut seen_names: Vec<String> = Vec::new();
        if let Some((name, val)) = primary
            && !name.is_empty()
        {
            params.push((name.to_string(), val.to_string()));
            seen_names.push(name.to_string());
        }
        if let Some(layout) = &self.tabs.current().layout {
            for (idx, ctrl) in layout.forms.iter().enumerate() {
                if ctrl.form_id != form_id || ctrl.name.is_empty() || seen_names.contains(&ctrl.name) {
                    continue;
                }
                if matches!(ctrl.kind, FieldKind::Text | FieldKind::Search | FieldKind::Password | FieldKind::Textarea | FieldKind::Select) {
                    let val = self
                        .tabs
                        .current()
                        .form_values
                        .get(&idx)
                        .cloned()
                        .unwrap_or_else(|| ctrl.value.clone());
                    params.push((ctrl.name.clone(), val));
                    seen_names.push(ctrl.name.clone());
                }
            }
        }
        let base = match &self.tabs.current().location {
            Location::Web(u) => u.clone(),
            Location::Start => Url::parse("https://lite.duckduckgo.com/lite/").unwrap(),
        };
        if method.eq_ignore_ascii_case("post") {
            let Some(target) = (if action.trim().is_empty() {
                Some(base)
            } else {
                base.join(action)
            }) else {
                self.notify("Blocked form", "Invalid form target");
                return;
            };
            let tab_id = self.tabs.current().id;
            self.generation += 1;
            let load_gen = self.generation;
            self.cancel_gen.store(load_gen, Ordering::Relaxed);
            if let Some(tab) = self.tabs.by_id_mut(tab_id) {
                let prev = (tab.location.clone(), tab.scroll);
                tab.back_stack.push(prev);
                tab.forward_stack.clear();
                tab.loading_gen = Some(load_gen);
                tab.status = format!("Submitting to {}…", target.host());
                tab.error = None;
            }
            let msg_tx = self.msg_tx.clone();
            let cancel = Arc::clone(&self.cancel_gen);
            let loc = Location::Web(target.clone());
            std::thread::spawn(move || {
                let result = net::post_form(&target, &params, Some(&cancel), load_gen)
                    .map(|loaded| LoadPayload::Native(prepare(&target.document(), loaded, true, Some(&cancel), load_gen)))
                    .map_err(|e| e.to_string());
                let _ = msg_tx.send(MainMsg::Loaded(LoadResult {
                    tab_id,
                    generation: load_gen,
                    location: loc,
                    restore_scroll: None,
                    glass_unavailable: false,
                    result,
                }));
            });
            return;
        }
        if let Some(u) = url::build_get_form_url(&base, action, &params) {
            self.navigate(Location::Web(u), true, None);
        }
    }

    fn apply_image_ready(&mut self, msg: ImageStreamResult) -> bool {
        if msg.done {
            self.images_inflight = self.images_inflight.saturating_sub(1);
            return false;
        }
        let Some(img) = msg.image else {
            return false;
        };
        let key = msg.key;
        self.image_cache.insert(key.clone(), Rc::new(img));

        let is_active = self.tabs.current().id == msg.tab_id && self.generation == msg.generation;
        if !is_active {
            return false;
        }

        // Keep top above-the-fold images MRU and invalidate BandCache ONLY if the newly
        // arrived image intersects the active raster band (zero off-screen band churn!).
        let mut touches_band = self.band.is_none();
        if let Location::Web(base) = &self.tabs.current().location
            && let Some(layout) = &self.tabs.current().layout
        {
            if let Some(band) = &self.band {
                let b_top = band.origin_y - 64;
                let b_bot = band.origin_y + band.band_h + 64;
                for slot in &layout.images {
                    if slot.rect.y1 >= b_top && slot.rect.y0 <= b_bot {
                        let slot_key = base.join(&slot.src).map(|u| u.document());
                        if slot.src == key || slot_key.as_deref() == Some(key.as_str()) {
                            touches_band = true;
                            break;
                        }
                    }
                }
            }
            let top_keys: Vec<String> = layout
                .images
                .iter()
                .take(ABOVE_FOLD_IMAGES)
                .filter_map(|slot| base.join(&slot.src).map(|u| u.document()))
                .collect();
            for tk in top_keys.into_iter().rev() {
                let _ = self.image_cache.get(&tk);
            }
        }
        if touches_band {
            self.serial += 1;
        }
        touches_band
    }

    // ------------------------------------------------------------ painting

    fn draw_web_page(&mut self, cv: &mut Canvas, view_top: f32, view_bottom: f32) {
        let vp_top = fp::px(view_top);
        let vp_bot = fp::px(view_bottom);
        let vp_h = (vp_bot - vp_top).max(1);
        let scroll_dev = fp::px(self.flow.shown());

        // VioletGlass mode: either WebKit Retina Tiles (60 FPS direct memcpy) or Live Canvas (H.264/JPEG).
        let tab_id = self.tabs.current().id;
        if let Some(gs) = self.glass_tabs.get(&tab_id) {
            let bg = gs.page.bg;
            let clip = cv.clip();
            let vp_rect = Rect::new(0, vp_top, violet::W as i32, vp_bot);
            cv.set_clip(clip.intersect(vp_rect));

            if gs.mode == GlassMode::Tiles {
                // Sort cached tile indices by logical Y (at most MAX_TILES_PER_TAB=8 entries)
                // to check full viewport coverage and skip unnecessary background fill when covered.
                let mut order: [usize; MAX_TILES_PER_TAB] = [0; MAX_TILES_PER_TAB];
                let count = gs.tiles.len().min(MAX_TILES_PER_TAB);
                for (k, slot) in order.iter_mut().take(count).enumerate() {
                    *slot = k;
                }
                order[..count].sort_unstable_by(|&a, &b| {
                    gs.tiles[a]
                        .y_logical
                        .total_cmp(&gs.tiles[b].y_logical)
                });

                let mut covered = vp_top;
                for &k in &order[..count] {
                    let t = &gs.tiles[k];
                    let fw = t.img.width as usize;
                    let fh = t.img.height as usize;
                    if fw == 0 || fh == 0 {
                        continue;
                    }
                    let t_top = vp_top + fp::px(t.y_logical) - scroll_dev;
                    let t_h = if fw == cv.w {
                        fh as i32
                    } else {
                        ((fh as u64 * violet::W as u64) / fw as u64).max(1) as i32
                    };
                    if t_top <= covered && t_top + t_h > covered {
                        covered = t_top + t_h;
                    }
                }
                if covered < vp_bot {
                    cv.fill(vp_rect, bg);
                }

                for &k in &order[..count] {
                    let t = &gs.tiles[k];
                    let fw = t.img.width as usize;
                    let fh = t.img.height as usize;
                    if fw == 0 || fh == 0 {
                        continue;
                    }
                    let dst_top = vp_top + fp::px(t.y_logical) - scroll_dev;
                    if fw == cv.w {
                        let vis_y0 = dst_top.max(vp_top);
                        let vis_y1 = (dst_top + fh as i32).min(vp_bot);
                        if vis_y1 > vis_y0 {
                            let rows = (vis_y1 - vis_y0) as usize;
                            let src_row0 = (vis_y0 - dst_top) as usize;
                            let dst0 = vis_y0 as usize * cv.w;
                            let src0 = src_row0 * fw;
                            cv.px[dst0..dst0 + rows * cv.w]
                                .copy_from_slice(&t.img.pixels[src0..src0 + rows * fw]);
                        }
                    } else {
                        let dst_w = violet::W as i32;
                        let dst_h = ((fh as u64 * dst_w as u64) / fw as u64).max(1) as i32;
                        if dst_top + dst_h > vp_top && dst_top < vp_bot {
                            let dst = Rect::new(0, dst_top, dst_w, dst_top + dst_h);
                            image::blit_opaque(cv, &t.img, dst);
                        }
                    }
                }
            } else {
                cv.fill(vp_rect, bg);
                if let Some(frame) = &gs.frame {
                    let fw = frame.width as usize;
                    let fh = frame.height as usize;
                    // On non-sticky scrolling canvases, shift the cached frame vertically at
                    // locked 60 FPS between Mac frames; keep sticky/fixed canvases anchored.
                    let dy = if gs.sticky_canvas {
                        0
                    } else {
                        (fp::px(gs.frame_scroll_y) - scroll_dev).clamp(-vp_h, vp_h)
                    };
                    if fw == cv.w && fh > 0 {
                        let dst_top = vp_top + dy;
                        let vis_y0 = dst_top.max(vp_top);
                        let vis_y1 = (dst_top + fh as i32).min(vp_bot);
                        if vis_y1 > vis_y0 {
                            let rows = (vis_y1 - vis_y0) as usize;
                            let src_row0 = (vis_y0 - dst_top) as usize;
                            let dst0 = vis_y0 as usize * cv.w;
                            let src0 = src_row0 * fw;
                            cv.px[dst0..dst0 + rows * cv.w]
                                .copy_from_slice(&frame.pixels[src0..src0 + rows * fw]);
                        }
                    } else if fw > 0 && fh > 0 {
                        let dst_w = violet::W as i32;
                        let dst_h = ((fh as u64 * dst_w as u64) / fw as u64).max(1) as i32;
                        let dst = Rect::new(0, vp_top + dy, dst_w, vp_top + dy + dst_h);
                        image::blit_opaque(cv, frame, dst);
                    }
                }
            }

            let total_h_dev = fp::px(gs.page.h).max(vp_h);
            if total_h_dev > vp_h {
                let track = vp_h - 24;
                let thumb = (track * vp_h / total_h_dev).max(44);
                let max_s = (total_h_dev - vp_h).max(1);
                let at = vp_top + 12 + (track - thumb) * scroll_dev.clamp(0, max_s) / max_s;
                let lum = ((bg >> 16) & 0xff) * 3 + ((bg >> 8) & 0xff) * 6 + (bg & 0xff);
                let thumb_target = if lum < 1280 { rgb(255, 255, 255) } else { rgb(0, 0, 0) };
                let ink = mix(bg, thumb_target, 0.35);
                cv.round_rect(
                    Rect::new(violet::W as i32 - 8, at, violet::W as i32 - 3, at + thumb),
                    2.5,
                    ink,
                );
            }

            cv.set_clip(clip);
            return;
        }

        let Some(layout) = &self.tabs.current().layout else {
            cv.fill(Rect::new(0, vp_top, violet::W as i32, vp_bot), fp::g().chassis);
            return;
        };

        let bg = layout.background;
        let content_h = (layout.height + 40).max(vp_h);
        let base_url = match &self.tabs.current().location {
            Location::Web(u) => Some(u.clone()),
            Location::Start => None,
        };
        let focused_form: Option<(usize, String)> = match &self.edit {
            EditMode::Form(f) => Some((f.form_idx, f.value.clone())),
            _ => None,
        };

        // Reuse or refresh the 2-viewport band cache for <1ms 60fps scrolling.
        // Only rebuild on focus_rev change (keystroke / focus transition), never on idle frames!
        let need_band = match &self.band {
            Some(b) => {
                b.serial != self.serial
                    || b.focus_rev != self.focus_rev
                    || scroll_dev < b.origin_y
                    || scroll_dev + vp_h > b.origin_y + b.band_h
            }
            None => true,
        };
        if need_band {
            let band_h = (vp_h * 2).min(content_h).max(vp_h);
            let max_origin = (content_h - band_h).max(0);
            let origin_y = (scroll_dev - (band_h - vp_h) / 2).clamp(0, max_origin);
            let img_cache = &self.image_cache;
            let focus_ref = focused_form.as_ref().map(|(i, v)| (*i, v.as_str()));

            let old_band = self.band.take();
            let can_slide = old_band.as_ref().is_some_and(|b| {
                b.serial == self.serial
                    && b.focus_rev == self.focus_rev
                    && b.band_h == band_h
                    && b.canvas.h == band_h as usize
                    && b.canvas.w == violet::W
            });

            let mut canvas = if can_slide {
                let mut old = old_band.unwrap();
                let ov_top = origin_y.max(old.origin_y);
                let ov_bot = (origin_y + band_h).min(old.origin_y + old.band_h);
                if ov_bot > ov_top {
                    // Incremental BandCache slide: shift already-rasterized rows with copy_within
                    // and rasterize ONLY the newly exposed top/bottom strip (2-4x faster on Cortex-A53!).
                    let ov_h = (ov_bot - ov_top) as usize;
                    let src_y = (ov_top - old.origin_y) as usize;
                    let dst_y = (ov_top - origin_y) as usize;
                    let stride = old.canvas.w;
                    old.canvas
                        .px
                        .copy_within(src_y * stride..(src_y + ov_h) * stride, dst_y * stride);
                    if dst_y > 0 {
                        let strip = Rect::new(0, 0, stride as i32, dst_y as i32);
                        old.canvas.set_clip(strip);
                        old.canvas.fill(strip, bg);
                        layout::paint_page(
                            &mut old.canvas,
                            &self.web_fonts,
                            layout,
                            |src| {
                                let resolved = base_url.as_ref().and_then(|u| u.join(src)).map(|u| u.document());
                                let img = resolved
                                    .as_deref()
                                    .and_then(|k| img_cache.peek(k))
                                    .or_else(|| img_cache.peek(src))?;
                                Some((img.width, img.height, img.pixels.as_slice()))
                            },
                            focus_ref,
                            -origin_y,
                            origin_y - 200,
                            origin_y + dst_y as i32 + 200,
                        );
                        old.canvas.reset_clip();
                    }
                    let bot_y = (dst_y + ov_h) as i32;
                    if bot_y < band_h {
                        let strip = Rect::new(0, bot_y, stride as i32, band_h);
                        old.canvas.set_clip(strip);
                        old.canvas.fill(strip, bg);
                        layout::paint_page(
                            &mut old.canvas,
                            &self.web_fonts,
                            layout,
                            |src| {
                                let resolved = base_url.as_ref().and_then(|u| u.join(src)).map(|u| u.document());
                                let img = resolved
                                    .as_deref()
                                    .and_then(|k| img_cache.peek(k))
                                    .or_else(|| img_cache.peek(src))?;
                                Some((img.width, img.height, img.pixels.as_slice()))
                            },
                            focus_ref,
                            -origin_y,
                            origin_y + bot_y - 200,
                            origin_y + band_h + 200,
                        );
                        old.canvas.reset_clip();
                    }
                    old.canvas
                } else {
                    old.canvas.reset_clip();
                    old.canvas.fill(old.canvas.bounds(), bg);
                    layout::paint_page(
                        &mut old.canvas,
                        &self.web_fonts,
                        layout,
                        |src| {
                            let resolved = base_url.as_ref().and_then(|u| u.join(src)).map(|u| u.document());
                            let img = resolved
                                .as_deref()
                                .and_then(|k| img_cache.peek(k))
                                .or_else(|| img_cache.peek(src))?;
                            Some((img.width, img.height, img.pixels.as_slice()))
                        },
                        focus_ref,
                        -origin_y,
                        origin_y - 200,
                        origin_y + band_h + 200,
                    );
                    old.canvas
                }
            } else {
                let mut c = old_band
                    .map(|b| b.canvas)
                    .filter(|c| c.h == band_h as usize && c.w == violet::W)
                    .unwrap_or_else(|| Canvas::new(violet::W, band_h as usize));
                c.reset_clip();
                c.fill(c.bounds(), bg);
                layout::paint_page(
                    &mut c,
                    &self.web_fonts,
                    layout,
                    |src| {
                        let resolved = base_url.as_ref().and_then(|u| u.join(src)).map(|u| u.document());
                        let img = resolved
                            .as_deref()
                            .and_then(|k| img_cache.peek(k))
                            .or_else(|| img_cache.peek(src))?;
                        Some((img.width, img.height, img.pixels.as_slice()))
                    },
                    focus_ref,
                    -origin_y,
                    origin_y - 200,
                    origin_y + band_h + 200,
                );
                c
            };
            canvas.reset_clip();
            self.band = Some(BandCache {
                serial: self.serial,
                focus_rev: self.focus_rev,
                origin_y,
                band_h,
                canvas,
            });
        }

        let clip = cv.clip();
        let vp_rect = Rect::new(0, vp_top, violet::W as i32, vp_bot);
        cv.set_clip(clip.intersect(vp_rect));

        if let Some(band) = &self.band {
            // Blit visible rows from band cache into screen canvas; single contiguous memcpy when in-band!
            let first_by = scroll_dev - band.origin_y;
            let last_by = (vp_bot - 1 - vp_top) + scroll_dev - band.origin_y;
            if first_by >= 0 && last_by < band.band_h && cv.w == band.canvas.w {
                let rows = (vp_bot - vp_top) as usize;
                let dst0 = vp_top as usize * cv.w;
                let src0 = first_by as usize * band.canvas.w;
                cv.px[dst0..dst0 + rows * cv.w]
                    .copy_from_slice(&band.canvas.px[src0..src0 + rows * cv.w]);
            } else {
                cv.fill(vp_rect, bg);
                for sy in vp_top..vp_bot {
                    let by = sy - vp_top + first_by;
                    if by >= 0 && by < band.band_h {
                        let dst = sy as usize * cv.w;
                        let src = by as usize * band.canvas.w;
                        cv.px[dst..dst + cv.w].copy_from_slice(&band.canvas.px[src..src + cv.w]);
                    }
                }
            }
        } else {
            cv.fill(vp_rect, bg);
        }

        // Subtle tap highlight on pressed link
        if let Some(d) = &self.down
            && !d.moved
            && let Some((_, _, lr)) = &d.down_link
        {
            let screen_r = lr.offset(0, vp_top - scroll_dev).inset(-4);
            cv.round_rect_alpha(screen_r, 8.0, fp::b().link, 0.22);
        }

        // Scroll indicator
        if layout.height > vp_h {
            let track = vp_h - 24;
            let thumb = (track * vp_h / layout.height).max(44);
            let max_s = (layout.height - vp_h + 40).max(1);
            let at = vp_top + 12 + (track - thumb) * scroll_dev.clamp(0, max_s) / max_s;
            let ink = mix(bg, rgb(0, 0, 0), 0.32);
            cv.round_rect(Rect::new(violet::W as i32 - 8, at, violet::W as i32 - 3, at + thumb), 2.5, ink);
        }

        cv.set_clip(clip);
    }

    /// Redraw ONLY the 2.5px loading progress strip (eliminates 99% of loading-state pixel traffic).
    fn draw_loading_strip(&self, cv: &mut Canvas) -> Rect {
        let g = fp::g();
        let b = fp::b();
        let strip = fp::bounds(fp::tokens::layout::MARGIN, PROGRESS_Y - 1.0, parts::FULL, PROGRESS_H + 2.0);
        let track = fp::bounds(fp::tokens::layout::MARGIN, PROGRESS_Y, parts::FULL, PROGRESS_H);
        cv.fill(strip, g.chassis);
        if self.tabs.current().loading_gen.is_some() {
            let loading_phase = (self.started_at.elapsed().as_millis() % 1100) as f32 / 1100.0;
            cv.round_rect(track, PROGRESS_H * fp::SCALE / 2.0, b.recess);
            let seg_w = parts::FULL * 0.36;
            let travel = parts::FULL + seg_w;
            let sx = fp::tokens::layout::MARGIN + loading_phase.fract() * travel - seg_w;
            let clipped = fp::bounds(sx, PROGRESS_Y, seg_w, PROGRESS_H).intersect(track);
            if !clipped.is_empty() {
                cv.round_rect(clipped, PROGRESS_H * fp::SCALE / 2.0, b.accent);
            }
        }
        strip
    }

    fn can_viewport_only_redraw(&self) -> bool {
        let tab = self.tabs.current();
        self.active_player.is_none()
            && self.sheet.is_none()
            && self.notice.is_none()
            && matches!(self.edit, EditMode::None)
            && !self.keys.moving()
            && !self.presses.moving()
            && tab.error.is_none()
            && tab.location != Location::Start
            && !tab.reader_mode
            && tab.loading_gen.is_none()
    }

    /// Dirty-rect aware paint entry point: returns the exact device-pixel Rect to present.
    fn draw_dirty(&mut self, cv: &mut Canvas, dirty: Dirty) -> Rect {
        match dirty {
            Dirty::None => Rect::new(0, 0, 0, 0),
            Dirty::LoadingStrip
                if self.active_player.is_none()
                    && self.sheet.is_none()
                    && self.notice.is_none()
                    && matches!(self.edit, EditMode::None)
                    && self.tabs.current().loading_gen.is_some() =>
            {
                self.draw_loading_strip(cv)
            }
            Dirty::Viewport if self.can_viewport_only_redraw() => {
                let vb = self.view_bottom();
                self.draw_web_page(cv, VIEW_TOP, vb);
                Rect::new(0, fp::px(VIEW_TOP), violet::W as i32, fp::px(vb))
            }
            _ => {
                self.draw(cv);
                Rect::new(0, 0, violet::W as i32, violet::H as i32)
            }
        }
    }

    fn draw(&mut self, cv: &mut Canvas) {
        if let Some((player, _, ui)) = &mut self.active_player {
            let snap = player.snapshot();
            self.last_video_seq = snap.frame_seq;
            self.last_video_pos_s = snap.position_ms / 1000;
            self.last_video_status = snap.status.clone();
            ui.draw(cv, &self.fp_fonts, &snap, self.pressed, &self.presses);
            return;
        }

        let view_bottom = self.view_bottom();
        let scroll = self.flow.shown();

        // 1. Viewport content
        let is_error = self.tabs.current().error.is_some();
        let is_start = self.tabs.current().location == Location::Start;
        let is_reader = self.tabs.current().reader_mode && self.tabs.current().reader.is_some();

        self.start_hits.clear();
        self.reader_links.clear();
        self.error_btns = None;

        let blocked_total = net::blocked_count();
        if is_error {
            let err = self.tabs.current().error.clone().unwrap();
            let btns = chrome::draw_error_page(
                cv,
                &self.fp_fonts,
                &err,
                VIEW_TOP,
                view_bottom,
                self.pressed,
                &self.presses,
            );
            self.error_btns = Some(btns);
        } else if is_start {
            let elapsed_ms = self.started_at.elapsed().as_secs_f64() * 1000.0;
            let globe_frame = fp::film_frame("browser", elapsed_ms, false);
            let res = start::draw(
                cv,
                &self.fp_fonts,
                &self.store,
                blocked_total,
                VIEW_TOP,
                view_bottom,
                scroll,
                self.pressed,
                &self.presses,
                globe_frame,
            );
            self.start_height = res.height;
            self.start_hits = res.hits;
        } else if is_reader {
            let article = self.tabs.current().reader.clone().unwrap();
            let base_url = match &self.tabs.current().location {
                Location::Web(u) => Some(u.clone()),
                Location::Start => None,
            };
            let res = reader_view::draw(
                cv,
                &self.fp_fonts,
                &article,
                base_url.as_ref(),
                &self.image_cache,
                VIEW_TOP,
                view_bottom,
                scroll,
            );
            self.reader_height = res.height;
            self.reader_links = res.links;
        } else {
            self.draw_web_page(cv, VIEW_TOP, view_bottom);
        }

        // 2. Top chrome bar + progress
        let loading_phase = (self.started_at.elapsed().as_millis() % 1100) as f32 / 1100.0;
        let editing_addr = match &self.edit {
            EditMode::Address(s) => Some(s.as_str()),
            _ => None,
        };
        let glass_badge = self.glass_badge_for_current();
        chrome::draw_top_bar(
            cv,
            &self.fp_fonts,
            self.tabs.current(),
            editing_addr,
            glass_badge,
            self.pressed,
            &self.presses,
            loading_phase,
        );

        // 3. Bottom dock or form bar + keyboard
        let kb_up = self.kb_up();
        if let EditMode::Form(f) = &self.edit {
            chrome::draw_form_bar(
                cv,
                &self.fp_fonts,
                &f.placeholder,
                &f.value,
                kb_up,
                self.pressed,
                &self.presses,
            );
        } else {
            chrome::draw_dock(cv, &self.fp_fonts, &self.tabs, self.pressed, &self.presses, kb_up);
        }

        if self.keys.in_view() && (!matches!(self.edit, EditMode::None) || self.keys.moving()) {
            self.keys.draw(cv, &self.legacy_fonts);
        }

        // 4. Overlay Sheet
        self.sheet_hits.clear();
        if let Some(sheet) = &self.sheet {
            let glass_host = self.glass_config.as_ref().map(GlassConfig::display_host);
            self.sheet_hits = chrome::draw_sheet(
                cv,
                &self.fp_fonts,
                sheet,
                &self.tabs,
                &self.store,
                blocked_total,
                glass_badge,
                glass_host.as_deref(),
                self.pressed,
                &self.presses,
            );
        }

        // 5. Floating Notice (sits cleanly above the bottom dock so it never covers
        // the address bar or top article header!)
        if let Some(notice) = &self.notice {
            let progress = ((notice.drop.top() + parts::NOTICE_HIGH) / (parts::NOTICE_TOP + parts::NOTICE_HIGH)).clamp(0.0, 1.0);
            let rest_y = view_bottom - parts::NOTICE_HIGH - 12.0;
            let hidden_y = view_bottom + 8.0;
            let ny = hidden_y + (rest_y - hidden_y) * progress;
            let clip = cv.clip();
            cv.set_clip(clip.intersect(fp::bounds(0.0, VIEW_TOP, parts::W, view_bottom - VIEW_TOP)));
            parts::notice(
                cv,
                &self.fp_fonts,
                &notice.heading,
                &notice.message,
                None,
                false,
                ny,
            );
            cv.set_clip(clip);
        }
    }

    // ------------------------------------------------------------ input handling

    fn press_id_at(&self, x: i32, y: i32) -> Option<u64> {
        if self.sheet.is_some() {
            return self
                .sheet_hits
                .iter()
                .find(|h| h.rect.contains(x, y))
                .map(|h| h.press_id)
                .filter(|&id| id != 0);
        }
        let has_web = self.tabs.current().location != Location::Start;
        let has_reader = self.tabs.current().reader.is_some();
        let has_glass = self.glass_badge_for_current().is_visible();
        if let Some(k) = chrome::hit_chrome(
            x,
            y,
            matches!(self.edit, EditMode::Address(_)),
            matches!(self.edit, EditMode::Form(_)),
            self.kb_up(),
            has_web,
            has_reader,
            has_glass,
        ) {
            return Some(k.press_id());
        }
        if let Some((retry_r, home_r)) = self.error_btns {
            if retry_r.contains(x, y) {
                return Some(ChromeKey::ErrorRetry.press_id());
            }
            if home_r.contains(x, y) {
                return Some(ChromeKey::ErrorHome.press_id());
            }
        }
        if self.tabs.current().location == Location::Start {
            if let Some(h) = self.start_hits.iter().find(|h| h.rect.contains(x, y)) {
                return Some(h.press_id);
            }
        }
        None
    }

    fn web_form_at(&self, x: i32, y: i32) -> Option<usize> {
        let tab = self.tabs.current();
        if tab.location == Location::Start || tab.reader_mode || tab.error.is_some() {
            return None;
        }
        let vp_top = fp::px(VIEW_TOP);
        let vp_bot = fp::px(self.view_bottom());
        if y < vp_top || y >= vp_bot {
            return None;
        }
        let scroll_dev = fp::px(self.flow.shown());
        let (px, py) = (x, y - vp_top + scroll_dev);
        let layout = tab.layout.as_ref()?;
        layout
            .forms
            .iter()
            .enumerate()
            .filter(|(_, f)| f.rect.inset(-8).contains(px, py))
            .min_by_key(|(_, f)| {
                let (cx, cy) = ((f.rect.x0 + f.rect.x1) / 2, (f.rect.y0 + f.rect.y1) / 2);
                (cx - px).abs() + (cy - py).abs()
            })
            .map(|(idx, _)| idx)
    }

    fn web_link_at(&self, x: i32, y: i32) -> Option<(String, String, Rect)> {
        let tab = self.tabs.current();
        if tab.location == Location::Start || tab.reader_mode || tab.error.is_some() {
            return None;
        }
        let vp_top = fp::px(VIEW_TOP);
        let vp_bot = fp::px(self.view_bottom());
        if y < vp_top || y >= vp_bot {
            return None;
        }
        let scroll_dev = fp::px(self.flow.shown());
        let (px, py) = (x, y - vp_top + scroll_dev);
        if let Some(gs) = self.glass_tabs.get(&tab.id)
            && gs.mode == GlassMode::Tiles
        {
            let lx = x as f32 / fp::SCALE;
            let doc_y = (y - vp_top + scroll_dev) as f32 / fp::SCALE;
            let lk = gs
                .page
                .links
                .iter()
                .filter(|l| {
                    lx >= l.x - 4.0
                        && lx <= l.x + l.w + 4.0
                        && doc_y >= l.y - 4.0
                        && doc_y <= l.y + l.h + 4.0
                        && !l.href.starts_with('#')
                })
                .min_by_key(|l| {
                    let cx = l.x + l.w * 0.5;
                    let cy = l.y + l.h * 0.5;
                    (((cx - lx).abs() * 0.25 + (cy - doc_y).abs()) * 10.0) as i32
                })?;
            let r = Rect::new(
                fp::px(lk.x),
                fp::px(lk.y),
                fp::px(lk.x + lk.w),
                fp::px(lk.y + lk.h),
            );
            let resolved = self
                .resolve_href(&lk.href)
                .map(|u| u.document())
                .unwrap_or_else(|| lk.href.clone());
            return Some((lk.href.clone(), resolved, r));
        }
        let layout = tab.layout.as_ref()?;
        let (r, href) = layout
            .links
            .iter()
            .filter(|(r, _)| r.inset(-10).contains(px, py))
            .min_by_key(|(r, _)| {
                let (cx, cy) = ((r.x0 + r.x1) / 2, (r.y0 + r.y1) / 2);
                (cx - px).abs() / 4 + (cy - py).abs()
            })?;
        let resolved = self
            .resolve_href(href)
            .map(|u| u.document())
            .unwrap_or_else(|| href.clone());
        Some((href.clone(), resolved, *r))
    }

    fn apply_key(&mut self, key: Key) {
        if self.keys.emoji_search_input(key) { return; }
        match &mut self.edit {
            EditMode::Address(text) => {
                if key == Key::Go {
                    let typed = std::mem::take(text);
                    self.edit = EditMode::None;
                    self.keys.hide();
                    println!("ladybird: go {typed:?}");
                    if let Some((u, upgraded)) = interpret(&typed) {
                        if let Some(src) = extract_video_source(&u, &host_label(&u.document())) {
                            self.open_video(src);
                        } else {
                            let tab_id = self.tabs.current().id;
                            self.navigate_tab_opts(tab_id, Location::Web(u), true, None, upgraded, false);
                        }
                    } else if !typed.trim().is_empty() {
                        self.notify("Blocked address", "Only http and https are allowed");
                    }
                } else {
                    self.keys.press(key, text, 512);
                }
            }
            EditMode::Form(form) => {
                if key == Key::Go {
                    self.submit_active_form();
                } else {
                    self.keys.press(key, &mut form.value, 512);
                    let idx = form.form_idx;
                    let val = form.value.clone();
                    self.tabs.current_mut().form_values.insert(idx, val);
                    self.focus_rev = self.focus_rev.wrapping_add(1);
                }
            }
            EditMode::None => {}
        }
    }

    fn handle_chrome_tap(&mut self, key: ChromeKey) {
        match key {
            ChromeKey::Address => {
                if !matches!(self.edit, EditMode::Address(_)) {
                    self.start_editing_address(String::new());
                }
            }
            ChromeKey::ClearAddress => {
                if let EditMode::Address(s) = &mut self.edit {
                    if s.is_empty() {
                        self.close_keyboard();
                    } else {
                        s.clear();
                    }
                }
            }
            ChromeKey::Security => {
                fp::feel::haptic("press");
                self.close_keyboard();
                self.sheet = Some(Sheet::Security);
            }
            ChromeKey::ReaderToggle => {
                if self.tabs.current().reader.is_some() {
                    fp::feel::haptic("press");
                    let next = !self.tabs.current().reader_mode;
                    self.tabs.current_mut().reader_mode = next;
                    self.tabs.current_mut().scroll = 0.0;
                    self.sync_scroller();
                    self.notify(if next { "Reader Mode" } else { "Web View" }, "");
                }
            }
            ChromeKey::GlassToggle => {
                fp::feel::haptic("press");
                self.toggle_glass_mode();
            }
            ChromeKey::ReloadStop => {
                fp::feel::haptic("press");
                self.reload_or_stop();
            }
            ChromeKey::Back => {
                if self.tabs.current().can_back() {
                    fp::feel::haptic("press");
                    self.go_back();
                }
            }
            ChromeKey::Forward => {
                if self.tabs.current().can_forward() {
                    fp::feel::haptic("press");
                    self.go_forward();
                }
            }
            ChromeKey::Home => {
                fp::feel::haptic("press");
                if self.tabs.current().location != Location::Start {
                    self.navigate(Location::Start, true, None);
                } else {
                    self.tabs.current_mut().scroll = 0.0;
                    self.sync_scroller();
                }
            }
            ChromeKey::Tabs => {
                fp::feel::haptic("press");
                self.close_keyboard();
                self.sheet = Some(Sheet::Tabs);
            }
            ChromeKey::Menu => {
                fp::feel::haptic("press");
                self.close_keyboard();
                self.sheet = Some(Sheet::Menu(MenuTab::Actions));
            }
            ChromeKey::FormClose => {
                self.close_keyboard();
            }
            ChromeKey::FormSubmit => {
                fp::feel::haptic("press");
                self.submit_active_form();
            }
            ChromeKey::ErrorRetry => {
                fp::feel::haptic("press");
                self.reload_or_stop();
            }
            ChromeKey::ErrorHome => {
                fp::feel::haptic("press");
                self.navigate(Location::Start, false, None);
            }
        }
    }

    fn handle_sheet_action(&mut self, action: SheetAction) {
        match action {
            SheetAction::CloseSheet => {
                self.sheet = None;
            }
            SheetAction::SwitchTab(idx) => {
                fp::feel::haptic("press");
                self.sheet = None;
                if self.tabs.switch_to(idx) {
                    self.serial += 1;
                    self.band = None;
                    self.evict_inactive_glass_tiles();
                    let cur_id = self.tabs.current().id;
                    let needs_reload = self.tabs.current().location != Location::Start
                        && self.tabs.current().layout.is_none()
                        && !self.glass_tabs.contains_key(&cur_id)
                        && self.tabs.current().error.is_none()
                        && self.tabs.current().loading_gen.is_none();
                    if needs_reload {
                        let loc = self.tabs.current().location.clone();
                        let s = self.tabs.current().scroll;
                        self.navigate(loc, false, Some(s));
                    } else {
                        self.sync_scroller();
                        self.ensure_tiles_for_scroll();
                    }
                }
            }
            SheetAction::CloseTab(idx) => {
                fp::feel::haptic("tick");
                if let Some(closing_id) = self.tabs.tabs.get(idx).map(|t| t.id) {
                    self.close_glass_session(closing_id);
                }
                self.tabs.close_tab(idx);
                self.serial += 1;
                self.band = None;
                self.evict_inactive_glass_tiles();
                self.sync_scroller();
                self.ensure_tiles_for_scroll();
            }
            SheetAction::NewTab => {
                fp::feel::haptic("press");
                self.sheet = None;
                self.tabs.add_tab(true);
                self.serial += 1;
                self.band = None;
                self.evict_inactive_glass_tiles();
                self.sync_scroller();
                self.log_start_loaded();
            }
            SheetAction::MenuSwitch(mt) => {
                fp::feel::haptic("tick");
                self.sheet = Some(Sheet::Menu(mt));
            }
            SheetAction::ToggleBookmark => {
                self.sheet = None;
                let loc = self.tabs.current().location.text();
                let title = self.tabs.current().label();
                if loc != "about:home" {
                    let added = self.store.toggle_bookmark(&title, &loc);
                    self.save_store();
                    fp::feel::haptic("success");
                    self.notify(if added { "Bookmarked" } else { "Bookmark removed" }, host_label(&loc));
                }
            }
            SheetAction::ToggleReader => {
                self.sheet = None;
                self.handle_chrome_tap(ChromeKey::ReaderToggle);
            }
            SheetAction::ToggleGlass => {
                self.sheet = None;
                self.handle_chrome_tap(ChromeKey::GlassToggle);
            }
            SheetAction::Reload => {
                self.sheet = None;
                self.reload_or_stop();
            }
            SheetAction::OpenSecurity => {
                self.sheet = Some(Sheet::Security);
            }
            SheetAction::ClearHistoryAndCache => {
                self.sheet = None;
                self.store.clear_history();
                self.save_store();
                net::clear_cache();
                self.image_cache.clear();
                self.serial += 1;
                self.band = None;
                fp::feel::haptic("success");
                self.notify("Cleared", "History and cache removed");
            }
            SheetAction::OpenUrl(url) => {
                self.sheet = None;
                self.open_url_string(&url);
            }
            SheetAction::RemoveBookmark(idx) => {
                if idx < self.store.bookmarks.len() {
                    self.store.bookmarks.remove(idx);
                    self.save_store();
                    fp::feel::haptic("tick");
                }
            }
            SheetAction::LinkOpen(url) => {
                self.sheet = None;
                self.open_url_string(&url);
            }
            SheetAction::LinkOpenNewTab(url) => {
                self.sheet = None;
                let new_id = self.tabs.add_tab(false);
                if let Some((u, upgraded)) = interpret(&url) {
                    self.navigate_tab_opts(new_id, Location::Web(u), false, None, upgraded, false);
                    fp::feel::haptic("success");
                    self.notify("Opened in new tab", format!("{} tabs", self.tabs.tabs.len()));
                }
            }
            SheetAction::LinkBookmark(url) => {
                self.sheet = None;
                self.store.add_bookmark(&host_label(&url), &url);
                self.save_store();
                fp::feel::haptic("success");
                self.notify("Bookmarked", host_label(&url));
            }
            SheetAction::LinkEdit(url) => {
                self.start_editing_address(url);
            }
        }
    }

    fn touch_video(&mut self, kind: u16, x: i32, y: i32) -> bool {
        let mut action: Option<PlayerAction> = None;
        if let Some((player, _, ui)) = &mut self.active_player {
            match kind {
                TOUCH_DOWN => {
                    if ui.timeline_contains(x, y) {
                        ui.scrubbing = true;
                        ui.scrub_ms = ui.ms_for_x(x);
                        ui.show_hud();
                        self.pressed = None;
                    } else {
                        self.pressed = ui.press_id_at(x, y);
                    }
                    return true;
                }
                TOUCH_MOVE => {
                    if ui.scrubbing {
                        ui.scrub_ms = ui.ms_for_x(x);
                        ui.show_hud();
                    }
                    return true;
                }
                TOUCH_UP => {
                    self.pressed = None;
                    if ui.scrubbing {
                        ui.scrubbing = false;
                        let target_ms = ui.scrub_ms;
                        player.seek_ms(target_ms);
                        fp::feel::haptic("tick");
                        return true;
                    }
                    action = ui.tap(x, y);
                }
                _ => return false,
            }
        }
        if let Some(act) = action {
            match act {
                PlayerAction::Close => {
                    fp::feel::haptic("press");
                    self.close_video();
                }
                PlayerAction::TogglePause => {
                    fp::feel::haptic("press");
                    if let Some((player, _, _)) = &self.active_player {
                        let snap = player.snapshot();
                        if snap.ended {
                            player.seek_ms(0);
                            player.set_paused(false);
                        } else {
                            player.toggle_pause();
                        }
                    }
                }
                PlayerAction::SeekBack10 => {
                    fp::feel::haptic("tick");
                    if let Some((player, _, _)) = &self.active_player {
                        player.seek_rel_ms(-10_000);
                    }
                }
                PlayerAction::SeekForward10 => {
                    fp::feel::haptic("tick");
                    if let Some((player, _, _)) = &self.active_player {
                        player.seek_rel_ms(10_000);
                    }
                }
                PlayerAction::ToggleLandscape => {
                    fp::feel::haptic("press");
                }
                PlayerAction::SeekToMs(ms) => {
                    fp::feel::haptic("tick");
                    if let Some((player, _, _)) = &self.active_player {
                        player.seek_ms(ms);
                    }
                }
                PlayerAction::Retry => {
                    fp::feel::haptic("press");
                    if let Some((_, src, _)) = &self.active_player {
                        let cloned = src.clone();
                        self.open_video(cloned);
                    }
                }
            }
        }
        true
    }

    fn touch(&mut self, kind: u16, x: i32, y: i32) -> Dirty {
        if self.active_player.is_some() {
            return if self.touch_video(kind, x, y) { Dirty::Full } else { Dirty::None };
        }
        let now = Instant::now();
        let ly = y as f32 / fp::SCALE;
        let lx = x as f32 / fp::SCALE;

        // 1. Route touches on keyboard tray while editing
        if !matches!(self.edit, EditMode::None) && self.sheet.is_none() {
            let kb_top_dev = keyboard::TOP;
            let on_tray = match kind {
                TOUCH_DOWN => y >= kb_top_dev,
                _ => self.down.as_ref().is_some_and(|d| d.on_keys),
            };
            if on_tray {
                if kind == TOUCH_DOWN {
                    self.down = Some(TouchState {
                        x0: x,
                        y0: y,
                        down_at: now,
                        moved: false,
                        scrolling: false,
                        caught_scroll: false,
                        on_keys: true,
                        long_fired: false,
                        down_link: None,
                        down_start_url: None,
                    });
                }
                let context = match &self.edit {
                    EditMode::Address(s) => s.clone(),
                    EditMode::Form(f) => f.value.clone(),
                    EditMode::None => String::new(),
                };
                let pressed_keys = self.keys.touch(kind, x, y, &context);
                for k in pressed_keys {
                    self.apply_key(k);
                }
                if kind == TOUCH_UP {
                    self.down = None;
                }
                return Dirty::Full;
            }
        }

        match kind {
            TOUCH_DOWN => {
                // Dismiss notice on tap
                let vb_for_notice = self.view_bottom();
                if let Some(n) = &mut self.notice {
                    let progress = ((n.drop.top() + parts::NOTICE_HIGH) / (parts::NOTICE_TOP + parts::NOTICE_HIGH)).clamp(0.0, 1.0);
                    let rest_y = vb_for_notice - parts::NOTICE_HIGH - 12.0;
                    let hidden_y = vb_for_notice + 8.0;
                    let ny = hidden_y + (rest_y - hidden_y) * progress;
                    if ly >= ny && ly <= ny + parts::NOTICE_HIGH {
                        n.drop.leave(now);
                        return Dirty::Full;
                    }
                }

                let pid = self.press_id_at(x, y);
                self.pressed = pid;
                let in_viewport = self.sheet.is_none() && ly >= VIEW_TOP && ly < self.view_bottom();
                let caught = if in_viewport && self.tabs.current().error.is_none() {
                    self.flow.resize(self.view_height(), self.max_scroll());
                    self.flow.down(ly, fp::scroll::stamp(self.stamp, now), now)
                } else {
                    false
                };
                let down_link = if in_viewport && !caught {
                    self.web_link_at(x, y)
                } else {
                    None
                };
                let down_start_url = if in_viewport && !caught && self.tabs.current().location == Location::Start {
                    self.start_hits.iter().find(|h| h.rect.contains(x, y)).and_then(|h| match &h.target {
                        StartTarget::Bookmark(u) | StartTarget::History(u) => Some(u.clone()),
                        StartTarget::ShieldInfo => None,
                    })
                } else {
                    None
                };
                let has_link = down_link.is_some();

                self.down = Some(TouchState {
                    x0: x,
                    y0: y,
                    down_at: now,
                    moved: false,
                    scrolling: caught,
                    caught_scroll: caught,
                    on_keys: false,
                    long_fired: false,
                    down_link,
                    down_start_url,
                });
                if pid.is_none() && in_viewport && self.can_viewport_only_redraw() {
                    if has_link || caught { Dirty::Viewport } else { Dirty::None }
                } else {
                    Dirty::Full
                }
            }
            TOUCH_MOVE => {
                let vb = self.view_bottom();
                let Some(d) = self.down.as_mut() else { return Dirty::None };
                let dx = (x - d.x0) as f32 / fp::SCALE;
                let dy = (y - d.y0) as f32 / fp::SCALE;
                let dist = dx.hypot(dy);
                let prev_pressed = self.pressed.is_some();
                if dist > gesture::SLOP {
                    d.moved = true;
                    self.pressed = None;
                }
                let in_vp = self.sheet.is_none() && (d.y0 as f32 / fp::SCALE) >= VIEW_TOP && (d.y0 as f32 / fp::SCALE) < vb;
                if in_vp && self.tabs.current().error.is_none() {
                    if d.scrolling || (d.moved && dy.abs() >= dx.abs()) {
                        d.scrolling = true;
                        self.flow.moved(ly, fp::scroll::stamp(self.stamp, now));
                        self.tabs.current_mut().scroll = self.flow.offset();
                        self.maybe_sync_glass_scroll(false);
                        self.ensure_tiles_for_scroll();
                        return if prev_pressed { Dirty::Full } else { Dirty::Viewport };
                    } else {
                        self.flow.sample(ly, fp::scroll::stamp(self.stamp, now));
                    }
                }
                if prev_pressed && self.pressed.is_none() {
                    Dirty::Full
                } else {
                    Dirty::None
                }
            }
            TOUCH_UP => {
                let Some(d) = self.down.take() else { return Dirty::None };
                let had_pressed = self.pressed.is_some();
                self.pressed = None;
                if d.scrolling {
                    self.flow.up(fp::scroll::stamp(self.stamp, now), now);
                    self.tabs.current_mut().scroll = self.flow.offset();
                    self.maybe_log_scroll();
                    self.maybe_sync_glass_scroll(!self.flow.moving());
                    self.ensure_tiles_for_scroll();
                    return if had_pressed { Dirty::Full } else { Dirty::Viewport };
                }
                if d.moved || d.caught_scroll || d.long_fired {
                    return if had_pressed { Dirty::Full } else { Dirty::Viewport };
                }

                // Sheet tap
                if self.sheet.is_some() {
                    if let Some(hit) = self.sheet_hits.iter().find(|h| h.rect.contains(x, y)).cloned() {
                        self.handle_sheet_action(hit.action);
                    }
                    return Dirty::Full;
                }

                // Chrome tap
                let has_web = self.tabs.current().location != Location::Start;
                let has_reader = self.tabs.current().reader.is_some();
                let has_glass = self.glass_badge_for_current().is_visible();
                if let Some(ck) = chrome::hit_chrome(
                    x,
                    y,
                    matches!(self.edit, EditMode::Address(_)),
                    matches!(self.edit, EditMode::Form(_)),
                    self.kb_up(),
                    has_web,
                    has_reader,
                    has_glass,
                ) {
                    self.handle_chrome_tap(ck);
                    return Dirty::Full;
                }

                // Tapping outside address bar/keyboard dismisses editing
                if !matches!(self.edit, EditMode::None) {
                    self.close_keyboard();
                    return Dirty::Full;
                }

                // Error page buttons
                if let Some((retry_r, home_r)) = self.error_btns {
                    if retry_r.contains(x, y) {
                        self.handle_chrome_tap(ChromeKey::ErrorRetry);
                        return Dirty::Full;
                    }
                    if home_r.contains(x, y) {
                        self.handle_chrome_tap(ChromeKey::ErrorHome);
                        return Dirty::Full;
                    }
                }

                // Start page hit
                if self.tabs.current().location == Location::Start {
                    if let Some(hit) = self.start_hits.iter().find(|h| h.rect.contains(x, y)).cloned() {
                        match hit.target {
                            StartTarget::Bookmark(url) | StartTarget::History(url) => {
                                fp::feel::haptic("press");
                                self.open_url_string(&url);
                            }
                            StartTarget::ShieldInfo => {
                                fp::feel::haptic("press");
                                self.sheet = Some(Sheet::Security);
                            }
                        }
                        return Dirty::Full;
                    }
                }

                // Reader Mode link tap
                if self.tabs.current().reader_mode {
                    if let Some((_, href)) = self.reader_links.iter().find(|(r, _)| r.contains(x, y)).cloned() {
                        fp::feel::haptic("tick");
                        self.follow_href(&href);
                        return Dirty::Full;
                    }
                    return Dirty::Full;
                }

                // VioletGlass Tiles & Canvas tap handling:
                // 1) Hit-test inputs -> open native Faceplate keyboard (`/v1/input`)
                // 2) On Tiles: hit-test navigating links -> follow href
                // 3) Otherwise: universal `/v1/tap` at exact viewport (vx, vy) + scroll_y
                let tab_id = self.tabs.current().id;
                if self.glass_tabs.contains_key(&tab_id) && ly >= VIEW_TOP && ly < self.view_bottom() {
                    let vx = lx;
                    let vy = (ly - VIEW_TOP).max(0.0);
                    let scroll_y = self.flow.offset().max(0.0);
                    let hit_input = self.glass_tabs.get(&tab_id).and_then(|gs| {
                        let base_y = if gs.mode == GlassMode::Canvas {
                            gs.frame_scroll_y
                        } else {
                            scroll_y
                        };
                        let doc_y = vy + base_y;
                        gs.page
                            .inputs
                            .iter()
                            .enumerate()
                            .find(|(_, inp)| {
                                vx >= inp.x - 4.0
                                    && vx <= inp.x + inp.w + 4.0
                                    && doc_y >= inp.y - 4.0
                                    && doc_y <= inp.y + inp.h + 4.0
                            })
                            .map(|(i, inp)| (i, inp.clone()))
                    });
                    if let Some((idx, inp)) = hit_input {
                        fp::feel::haptic("tick");
                        self.start_editing_form(ActiveForm {
                            password: inp.kind == "password",
                            form_idx: idx,
                            form_id: idx + 1,
                            action: format!("glass:{}", inp.id),
                            method: "GLASS".into(),
                            name: inp.id.clone(),
                            placeholder: inp.ph,
                            value: inp.val,
                            hidden_inputs: Vec::new(),
                            glass_input_id: Some(inp.id),
                        });
                    } else if let Some((href, _, _)) = d.down_link
                        && !self.current_is_glass_canvas()
                        && !href.starts_with('#')
                    {
                        let same_doc = self.resolve_href(&href).is_some_and(|target| {
                            matches!(&self.tabs.current().location, Location::Web(cur) if target.document() == cur.document())
                        });
                        fp::feel::haptic("tick");
                        if same_doc {
                            // Same-document anchor / JS toggle wrapped in <a href>: forward tap to live WKWebView!
                            self.send_glass_tap(vx, vy);
                        } else {
                            self.follow_href(&href);
                        }
                    } else {
                        fp::feel::haptic("tick");
                        self.send_glass_tap(vx, vy);
                    }
                    return Dirty::Full;
                }

                // Web page interactive form control tap
                let is_glass_tab = self.glass_tabs.contains_key(&self.tabs.current().id);
                if let Some(form_idx) = self.web_form_at(x, y) {
                    if let Some(ctrl) = self.tabs.current().layout.as_ref().and_then(|l| l.forms.get(form_idx)).cloned() {
                        let glass_input_id = if is_glass_tab && ctrl.form_method == "GLASS" {
                            Some(ctrl.name.clone())
                        } else {
                            None
                        };
                        match ctrl.kind {
                            FieldKind::Text | FieldKind::Search | FieldKind::Password | FieldKind::Textarea => {
                                fp::feel::haptic("tick");
                                let current_val = self
                                    .tabs
                                    .current()
                                    .form_values
                                    .get(&form_idx)
                                    .cloned()
                                    .unwrap_or_else(|| ctrl.value.clone());
                                self.start_editing_form(ActiveForm {
                                    password: ctrl.kind == FieldKind::Password,
                                    form_idx,
                                    form_id: ctrl.form_id,
                                    action: ctrl.form_action,
                                    method: ctrl.form_method,
                                    name: ctrl.name,
                                    placeholder: ctrl.placeholder,
                                    value: current_val,
                                    hidden_inputs: ctrl.hidden_inputs,
                                    glass_input_id,
                                });
                                return Dirty::Full;
                            }
                            FieldKind::Submit | FieldKind::Button => {
                                fp::feel::haptic("press");
                                if is_glass_tab && ly >= VIEW_TOP && ly < self.view_bottom() {
                                    self.send_glass_tap(lx, (ly - VIEW_TOP).max(0.0));
                                } else {
                                    self.submit_form_by_id(
                                        ctrl.form_id,
                                        &ctrl.form_action,
                                        &ctrl.form_method,
                                        &ctrl.hidden_inputs,
                                        None,
                                    );
                                }
                                return Dirty::Full;
                            }
                            _ => {}
                        }
                    }
                }

                // Web page link tap
                if let Some((href, _, _)) = d.down_link {
                    fp::feel::haptic("tick");
                    self.follow_href(&href);
                    return Dirty::Full;
                }

                // In VioletGlass VDS mode, forward non-link/non-form taps to WKWebView for JS buttons/toggles.
                if is_glass_tab && ly >= VIEW_TOP && ly < self.view_bottom() {
                    fp::feel::haptic("tick");
                    self.send_glass_tap(lx, (ly - VIEW_TOP).max(0.0));
                    return Dirty::Full;
                }

                let _ = (lx, ly);
                if had_pressed { Dirty::Full } else { Dirty::Viewport }
            }
            _ => Dirty::None,
        }
    }

    fn maybe_log_scroll(&mut self) {
        let px = fp::px(self.flow.offset()).max(0);
        if (px - self.last_logged_scroll).abs() >= 20 {
            self.last_logged_scroll = px;
            println!("ladybird: scrolled to {px}");
        }
    }

    /// Advance animations, kinetic scroll, keyboard repeat/glide, long-press, notices.
    fn step(&mut self) -> Dirty {
        let now = violet::frame::time();
        let mut dirty = Dirty::None;

        if let Some((player, _, ui)) = &mut self.active_player {
            let snap = player.snapshot();
            if snap.frame_seq != self.last_video_seq
                || snap.position_ms / 1000 != self.last_video_pos_s
                || snap.status != self.last_video_status
            {
                dirty.merge(Dirty::Full);
            }
            if ui.tick(snap.paused) {
                dirty.merge(Dirty::Full);
            }
            if self.presses.moving() {
                dirty.merge(Dirty::Full);
            }
            return dirty;
        }

        if self.flow.moving() {
            self.flow.step(now);
            self.tabs.current_mut().scroll = self.flow.offset();
            if !self.flow.moving() {
                self.maybe_log_scroll();
                self.maybe_sync_glass_scroll(true);
            } else {
                self.maybe_sync_glass_scroll(false);
            }
            self.ensure_tiles_for_scroll();
            dirty.merge(Dirty::Viewport);
        }

        if self.keys.moving() {
            self.keys.advance(now);
            dirty.merge(Dirty::Full);
        }
        if !matches!(self.edit, EditMode::None) {
            let (rep_keys, kb_redraw) = self.keys.tick();
            for k in rep_keys {
                self.apply_key(k);
                dirty.merge(Dirty::Full);
            }
            if kb_redraw {
                dirty.merge(Dirty::Full);
            }
        }

        if self.presses.moving() {
            dirty.merge(Dirty::Full);
        }

        if let Some(n) = self.notice.as_mut() {
            n.drop.step(Instant::now(), false);
            if n.drop.moving() {
                dirty.merge(Dirty::Full);
            }
            if n.drop.gone() {
                self.notice = None;
                dirty.merge(Dirty::Full);
            }
        }

        // Long-press link detection (500ms)
        if let Some(d) = self.down.as_mut()
            && !d.moved
            && !d.scrolling
            && !d.long_fired
            && !d.on_keys
            && self.sheet.is_none()
            && d.down_at.elapsed().as_secs_f32() * 1000.0 >= gesture::LONG_PRESS
        {
            if let Some((href, resolved, _)) = d.down_link.clone() {
                d.long_fired = true;
                self.pressed = None;
                fp::feel::haptic("commit");
                self.sheet = Some(Sheet::Link { href, resolved });
                dirty.merge(Dirty::Full);
            } else if let Some(url) = d.down_start_url.clone() {
                d.long_fired = true;
                self.pressed = None;
                fp::feel::haptic("commit");
                self.sheet = Some(Sheet::Link { href: url.clone(), resolved: url });
                dirty.merge(Dirty::Full);
            }
        }

        if self.tabs.current().loading_gen.is_some() {
            dirty.merge(Dirty::LoadingStrip);
        }

        dirty
    }

    fn wait(&self) -> Option<Duration> {
        if let Some((player, _, _)) = &self.active_player {
            let snap = player.snapshot();
            if self.presses.moving() || (!snap.paused && !snap.ended && snap.error.is_none()) {
                return Some(violet::frame::due());
            }
            return Some(Duration::from_millis(100));
        }
        if self.flow.moving()
            || self.keys.moving()
            || self.presses.moving()
            || self.notice.as_ref().is_some_and(|n| n.drop.moving())
        {
            // Lock onto the absolute 60.0 Hz monotonic panel grid instead of sleeping a relative 16ms!
            return Some(violet::frame::due());
        }
        // Animate the 2.5px loading strip at ~30fps (33ms); unified MainMsg wakes immediately on Loaded!
        if self.tabs.current().loading_gen.is_some() {
            return Some(Duration::from_millis(33));
        }
        let mut soonest: Option<Duration> = None;
        let mut consider = |d: Duration| {
            soonest = Some(match soonest {
                Some(cur) => cur.min(d),
                None => d,
            });
        };
        if let Some(n) = &self.notice
            && let Some(due) = n.drop.due(Instant::now())
        {
            consider(due);
        }
        if let Some(at) = self.keys.next_tick() {
            consider(at.saturating_duration_since(Instant::now()));
        }
        if let Some(d) = &self.down
            && !d.moved
            && !d.scrolling
            && !d.long_fired
            && (d.down_link.is_some() || d.down_start_url.is_some())
        {
            let target = Duration::from_millis(gesture::LONG_PRESS as u64);
            consider(target.saturating_sub(d.down_at.elapsed()));
        }
        soonest
    }

    fn let_go(&mut self) {
        self.keys.cancel_emoji_touch();
        self.down = None;
        self.pressed = None;
        self.presses.clear();
        self.flow.cancel(Instant::now());
    }
}

/// Fill in the tag and attribute names the tree builder compares against.
pub fn register_names() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| names::register(&mut ak_runtime::intern_str));
}

/// On the Mac only: lay out an HTML file and write what the screen would show
/// as a PPM image, for checking layout without booting QEMU.
#[cfg(target_os = "macos")]
fn render_to_file(input: &str, output: &str, scroll: i32) {
    fp::refresh();
    let (msg_tx, _msg_rx) = mpsc::channel::<MainMsg>();
    let mut b = Browser::new(msg_tx, "/tmp/ladybird-render.json".into());
    let body = std::fs::read(input).expect("input");
    let url = Url::parse("http://localhost/").unwrap();
    let sheets: Vec<String> = std::env::args()
        .skip(5)
        .map(|p| std::fs::read_to_string(p).expect("style sheet"))
        .collect();
    let mut fetched = prepare(
        input,
        net::LoadedPage {
            page: net::Page {
                url: url.clone(),
                status: 200,
                content_type: "text/html".into(),
                body,
            },
            security: net::SecurityState::InsecureHttp,
            from_cache: false,
            downgraded: false,
            stripped_params: 0,
        },
        false,
        None,
        0,
    );
    if !sheets.is_empty() {
        let sheet = style::Sheet::from_document(&fetched.document, &sheets);
        fetched.rule_count = sheet.rule_count();
        fetched.styles = style::compute(&fetched.document, &sheet);
    }
    let tab_id = b.tabs.current().id;
    b.tabs.current_mut().loading_gen = Some(1);
    b.apply_loaded(LoadResult {
        tab_id,
        generation: 1,
        location: Location::Web(url),
        restore_scroll: Some(scroll as f32 / fp::SCALE),
        glass_unavailable: false,
        result: Ok(LoadPayload::Native(fetched)),
    });
    let mut cv = Canvas::new(violet::W, violet::H);
    b.draw(&mut cv);
    let mut ppm = format!("P6 {} {} 255\n", violet::W, violet::H).into_bytes();
    for p in &cv.px {
        ppm.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, *p as u8]);
    }
    std::fs::write(output, ppm).expect("output");
}

fn main() {
    #[cfg(target_os = "macos")]
    {
        let args: Vec<String> = std::env::args().collect();
        if args.len() >= 4 && args[1] == "--render" {
            render_to_file(&args[2], &args[3], args.get(4).and_then(|s| s.parse().ok()).unwrap_or(0));
            return;
        }
    }

    fp::refresh();
    let mut screen = Screen::open().expect("no screen");
    let mut cv = screen.canvas();
    let input = violet::events().expect("no events");
    let (msg_tx, msg_rx) = mpsc::channel::<MainMsg>();
    {
        let input_tx = msg_tx.clone();
        std::thread::spawn(move || {
            while let Ok(e) = input.recv() {
                if input_tx.send(MainMsg::Input(e)).is_err() {
                    return;
                }
            }
            let _ = input_tx.send(MainMsg::InputClosed);
        });
    }

    println!("ladybird: starting (Ladybird HTML parser {})", env!("LADYBIRD_COMMIT"));
    let mut b = Browser::new(msg_tx, BASE_PATH.into());
    b.draw(&mut cv);
    screen.show_all(&cv);
    println!("ladybird: ready");

    let mut pending: Option<Duration> = None;
    let mut pending_dirty = Dirty::None;
    loop {
        let timeout = pending.or_else(|| b.wait()).unwrap_or(Duration::from_millis(80));
        let mut next = match msg_rx.recv_timeout(timeout) {
            Ok(m) => Some(m),
            Err(mpsc::RecvTimeoutError::Timeout) => None,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                b.close_all_glass_sessions();
                return;
            }
        };

        let mut dirty = pending_dirty;
        pending_dirty = Dirty::None;
        pending = None;
        dirty.merge(b.step());

        while let Some(msg) = next {
            match msg {
                MainMsg::InputClosed => {
                    b.close_all_glass_sessions();
                    return;
                }
                MainMsg::Loaded(res) => {
                    b.apply_loaded(res);
                    dirty.merge(Dirty::Full);
                }
                MainMsg::ImageReady(img) => {
                    if b.apply_image_ready(img) {
                        dirty.merge(Dirty::Viewport);
                    }
                }
                MainMsg::GlassInteraction(gres) => {
                    if b.apply_glass_interaction(gres) {
                        dirty.merge(Dirty::Full);
                    }
                }
                MainMsg::GlassRefresh(rres) => {
                    if b.apply_glass_refresh(rres) {
                        dirty.merge(Dirty::Full);
                    }
                }
                MainMsg::GlassTileReady(tres) => {
                    if b.apply_glass_tile_ready(tres) {
                        dirty.merge(Dirty::Viewport);
                    }
                }
                MainMsg::GlassScrollFrame(fres) => {
                    if b.apply_glass_scroll_frame(fres) {
                        dirty.merge(Dirty::Viewport);
                    }
                }
                MainMsg::Input(e) => {
                    if e.kind == LIFECYCLE {
                        b.let_go();
                        if e.focus_gained() {
                            if fp::refresh() {
                                b.serial += 1;
                                b.band = None;
                            }
                            dirty.merge(Dirty::Full);
                        } else if e.low_memory() {
                            b.tabs.clear_memory_caches();
                            b.image_cache.clear();
                            for gs in b.glass_tabs.values_mut() {
                                gs.tiles.clear();
                                gs.failed_tiles.clear();
                            }
                            if let Some(tw) = &b.glass_tile_worker {
                                tw.clear();
                            }
                            net::clear_cache();
                            b.band = None;
                            b.serial += 1;
                        } else {
                            // Release /dev/violet/audio immediately when leaving to Home or another app.
                            b.close_video();
                        }
                    } else if matches!(e.kind, TOUCH_DOWN | TOUCH_MOVE | TOUCH_UP) {
                        b.stamp = e.t_us;
                        dirty.merge(b.touch(e.kind, e.x, e.y));
                    } else if let Some(k) = keyboard::from_event(&e) {
                        if !matches!(b.edit, EditMode::None) {
                            b.apply_key(k);
                            dirty.merge(Dirty::Full);
                        }
                    }
                }
            }
            next = msg_rx.try_recv().ok();
        }

        if dirty != Dirty::None {
            let due = violet::frame::due();
            if !due.is_zero() {
                pending = Some(due);
                pending_dirty = dirty;
                continue;
            }
            let rect = b.draw_dirty(&mut cv, dirty);
            if !rect.is_empty() {
                screen.show(&cv, rect);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Exercise the same touch and form paths as on the phone. No network or form submission.
    fn check_password_spaces(payload: LoadPayload, url: Url, glass: bool) {
        let (tx, _rx) = mpsc::channel::<MainMsg>();
        let mut b = Browser::new(tx, "/dev/null".into());
        let tab_id = b.tabs.current().id;
        b.tabs.current_mut().loading_gen = Some(1);
        b.apply_loaded(LoadResult {
            tab_id,
            generation: 1,
            location: Location::Web(url),
            restore_scroll: Some(0.0),
            glass_unavailable: false,
            result: Ok(payload),
        });
        let (x, y) = if glass {
            let input = &b.glass_tabs[&tab_id].page.inputs[0];
            assert_eq!(input.kind, "password");
            (fp::px(input.x + input.w / 2.), fp::px(VIEW_TOP + input.y + input.h / 2.))
        } else {
            let ctrl = &b.tabs.current().layout.as_ref().unwrap().forms[0];
            assert_eq!(ctrl.kind, FieldKind::Password);
            let r = ctrl.rect;
            ((r.x0 + r.x1) / 2, fp::px(VIEW_TOP) + (r.y0 + r.y1) / 2)
        };
        b.touch(TOUCH_DOWN, x, y);
        b.touch(TOUCH_UP, x, y);
        assert!(matches!(b.edit, EditMode::Form(_)));
        b.keys.stand();
        // Logical centers on the letter page, measured from the top of the keyboard.
        for (x, y, key) in [
            (304., 39., Key::Char('o')),
            (286., 88., Key::Char('k')),
            (180., 184., Key::Space),
            (180., 184., Key::Space),
            (109., 136., Key::Char('x')),
        ] {
            let (x, y) = (fp::px(x), keyboard::TOP + fp::px(y));
            assert_eq!(b.keys.key_at(x, y), Some(key));
            b.touch(TOUCH_DOWN, x, y);
            b.touch(TOUCH_UP, x, y);
        }
        assert_eq!(b.tabs.current().form_values[&0], "ok  x");
    }

    #[test]
    fn native_password_preserves_fast_spaces() {
        let url = Url::parse("https://example.test/login").unwrap();
        let fetched = prepare(
            "login",
            net::LoadedPage {
                page: net::Page {
                    url: url.clone(),
                    status: 200,
                    content_type: "text/html".into(),
                    body: br#"<!DOCTYPE html><form><input name="sample" type="password"></form>"#.to_vec(),
                },
                security: net::SecurityState::SecureHttps,
                from_cache: false,
                downgraded: false,
                stripped_params: 0,
            },
            false,
            None,
            0,
        );
        check_password_spaces(LoadPayload::Native(fetched), url, false);
    }

    #[test]
    fn glass_password_preserves_fast_spaces() {
        let url = Url::parse("https://example.test/login").unwrap();
        let json = br##"{
            "v":2, "session":"sample", "url":"https://example.test/login", "title":"login",
            "bg":"#ffffff", "w":360, "h":636, "vw":360, "vh":636, "scroll_y":0,
            "seq":1, "mode":"tiles", "tile_h":636, "tile_count":1, "links":[],
            "inputs":[{"id":"pw","x":16,"y":64,"w":328,"h":42,"kind":"password","val":"","ph":""}]
        }"##;
        let payload = LoadPayload::Glass {
            page: vds::parse_vds_json(json).unwrap(),
            frame: None,
            initial_tile: None,
            fetch_ms: 0,
            auto_escalated: false,
        };
        check_password_spaces(payload, url, true);
    }

    #[test]
    fn start_page_respects_system_band_in_both_themes() {
        use violet::faceplate::look::{settings_from, wear};
        for pairs in [&[][..], &[("theme", "anthracite"), ("appearance", "dark")][..]] {
            wear(settings_from(pairs));
            let (msg_tx, _msg_rx) = mpsc::channel::<MainMsg>();
            let mut b = Browser::new(msg_tx, "/tmp/ladybird-test-band.json".into());
            let mut cv = Canvas::new(violet::W, violet::H);
            b.draw(&mut cv);
            let ground = fp::g().chassis | 0xff00_0000;
            // Top 72 device pixels (system band) must be pure ground, zero controls!
            for y in 0..72 {
                for x in 0..violet::W as i32 {
                    assert_eq!(cv.get(x, y) | 0xff00_0000, ground, "intrusion at {x},{y}");
                }
            }
            assert!(!b.start_hits.is_empty(), "start page must have quick-access tiles");
        }
        wear(settings_from(&[]));
    }

    #[test]
    fn incremental_band_cache_slide_is_pixel_identical_to_full_paint() {
        let mut html = String::from("<!doctype html><html><body>");
        for i in 0..120 {
            html.push_str(&format!(
                "<div style='padding:12px;margin:8px;background:#f2f2f6;border-radius:8px'><h3>Item {i}</h3><p>Paragraph text for band slide verification {i}.</p></div>"
            ));
        }
        html.push_str("</body></html>");
        let url = Url::parse("https://example.com/long").unwrap();
        let fetched = prepare(
            "long",
            net::LoadedPage {
                page: net::Page {
                    url: url.clone(),
                    status: 200,
                    content_type: "text/html".into(),
                    body: html.into_bytes(),
                },
                security: net::SecurityState::SecureHttps,
                from_cache: false,
                downgraded: false,
                stripped_params: 0,
            },
            false,
            None,
            0,
        );
        let (msg_tx, _msg_rx) = mpsc::channel::<MainMsg>();
        let mut b = Browser::new(msg_tx, "/tmp/ladybird-test-slide.json".into());
        let tab_id = b.tabs.current().id;
        b.tabs.current_mut().loading_gen = Some(1);
        b.apply_loaded(LoadResult {
            tab_id,
            generation: 1,
            location: Location::Web(url),
            restore_scroll: Some(0.0),
            glass_unavailable: false,
            result: Ok(LoadPayload::Native(fetched)),
        });

        let mut cv_slide = Canvas::new(violet::W, violet::H);
        // Initial paint at scroll = 0 builds band at origin_y = 0.
        b.draw(&mut cv_slide);
        // Scroll down past the band boundary to trigger incremental slide!
        b.flow.set(800.0);
        b.draw(&mut cv_slide);
        // Scroll back up to test upward incremental slide too!
        b.flow.set(200.0);
        b.draw(&mut cv_slide);

        // Fresh full paint at scroll = 200 with cleared band cache must match pixel-for-pixel!
        b.band = None;
        let mut cv_fresh = Canvas::new(violet::W, violet::H);
        b.draw(&mut cv_fresh);
        assert_eq!(&*cv_slide.px, &*cv_fresh.px, "incremental BandCache slide drifted from fresh paint");
    }

    #[test]
    fn retina_tiles_stitch_without_seams_and_evict_furthest_over_budget() {
        let (msg_tx, _msg_rx) = mpsc::channel::<MainMsg>();
        let mut b = Browser::new(msg_tx, "/tmp/ladybird-test-tiles.json".into());
        let tab_id = b.tabs.current().id;
        let url = Url::parse("https://www.tesla.com/").unwrap();
        let json = r##"{"v":2,"session":"s-tile","url":"https://www.tesla.com/","title":"Tesla","bg":"#101012","w":360,"h":6360,"vw":360,"vh":636,"scroll_y":0,"seq":1,"mode":"tiles","tile_h":636,"tile_count":10,"links":[],"inputs":[]}"##;
        let page = vds::parse_vds_json(json.as_bytes()).unwrap();
        let red = rgb(0xcc, 0x22, 0x22);
        let blue = rgb(0x22, 0x44, 0xcc);

        b.tabs.current_mut().loading_gen = Some(1);
        b.apply_loaded(LoadResult {
            tab_id,
            generation: 1,
            location: Location::Web(url),
            restore_scroll: Some(0.0),
            glass_unavailable: false,
            result: Ok(LoadPayload::Glass {
                page,
                frame: None,
                initial_tile: Some(InitialTile {
                    idx: 0,
                    tile_y: 0.0,
                    tile_h: 636.0,
                    doc_h: 6360.0,
                    img: DecodedImage {
                        width: 720,
                        height: 1272,
                        pixels: vec![red; 720 * 1272],
                    },
                }),
                fetch_ms: 10,
                auto_escalated: true,
            }),
        });

        // Deliver tile 1 (blue) and scroll halfway (318 logical px = 636 dev px) to test seam stitching!
        b.flow.set(318.0);
        let repainted = b.apply_glass_tile_ready(GlassTileResult {
            tab_id,
            session: "s-tile".into(),
            seq: 1,
            idx: 1,
            tile_y: 636.0,
            tile_h: 636.0,
            doc_h: 6360.0,
            frame: Some(DecodedImage {
                width: 720,
                height: 1272,
                pixels: vec![blue; 720 * 1272],
            }),
            not_found: false,
        });
        assert!(repainted, "visible tile 1 must trigger viewport repaint");

        let mut cv = Canvas::new(violet::W, violet::H);
        b.draw(&mut cv);
        let vp_top = fp::px(VIEW_TOP);
        // Row vp_top + 635 is last row of tile 0 (red); row vp_top + 636 is first row of tile 1 (blue): zero seam!
        assert_eq!(cv.get(100, vp_top + 635), red);
        assert_eq!(cv.get(100, vp_top + 636), blue);

        // Push tiles 2..10 while scrolled at tile 0/1: cache must stay <= MAX_TILES_PER_TAB (8)
        // and keep tile 0/1 while evicting furthest high-index tiles!
        for idx in 2..10u32 {
            b.apply_glass_tile_ready(GlassTileResult {
                tab_id,
                session: "s-tile".into(),
                seq: 1,
                idx,
                tile_y: idx as f32 * 636.0,
                tile_h: 636.0,
                doc_h: 6360.0,
                frame: Some(DecodedImage {
                    width: 4,
                    height: 4,
                    pixels: vec![blue; 16],
                }),
                not_found: false,
            });
        }
        let gs = b.glass_tabs.get(&tab_id).unwrap();
        assert!(gs.tiles.len() <= MAX_TILES_PER_TAB);
        assert!(gs.tiles.iter().any(|t| t.idx == 0), "near tile 0 must be retained");
        assert!(gs.tiles.iter().any(|t| t.idx == 1), "near tile 1 must be retained");
    }

    #[test]
    fn stale_tile_fallback_transient_retry_doc_growth_and_seq_upgrade() {
        let (msg_tx, _msg_rx) = mpsc::channel::<MainMsg>();
        let mut b = Browser::new(msg_tx, "/tmp/ladybird-test-stale.json".into());
        let tab_id = b.tabs.current().id;
        let url = Url::parse("https://www.ford.com/").unwrap();
        let json1 = r##"{"v":2,"session":"s-ford","url":"https://www.ford.com/","title":"Ford","bg":"#ffffff","w":360,"h":2544,"vw":360,"vh":636,"scroll_y":0,"seq":1,"mode":"tiles","tile_h":636,"tile_count":4,"settling":true,"links":[],"inputs":[]}"##;
        let page1 = vds::parse_vds_json(json1.as_bytes()).unwrap();
        let green = rgb(0x11, 0x88, 0x33);

        b.generation = 1;
        b.tabs.current_mut().loading_gen = Some(1);
        b.apply_loaded(LoadResult {
            tab_id,
            generation: 1,
            location: Location::Web(url),
            restore_scroll: Some(0.0),
            glass_unavailable: false,
            result: Ok(LoadPayload::Glass {
                page: page1,
                frame: None,
                initial_tile: Some(InitialTile {
                    idx: 0,
                    tile_y: 0.0,
                    tile_h: 636.0,
                    doc_h: 2544.0,
                    img: DecodedImage { width: 720, height: 1272, pixels: vec![green; 720 * 1272] },
                }),
                fetch_ms: 5,
                auto_escalated: false,
            }),
        });
        // User scrolls to tile 2 before refresh arrives; tile 2 is cached.
        b.flow.set(1272.0);
        b.apply_glass_tile_ready(GlassTileResult {
            tab_id,
            session: "s-ford".into(),
            seq: 1,
            idx: 2,
            tile_y: 1272.0,
            tile_h: 636.0,
            doc_h: 2544.0,
            frame: Some(DecodedImage { width: 720, height: 1272, pixels: vec![green; 720 * 1272] }),
            not_found: false,
        });

        // 1. Refresh bumps seq 1 -> 2 and delivers only tile 0: tile 2 MUST remain as stale fallback (zero blank flash!).
        let json2 = r##"{"v":2,"session":"s-ford","url":"https://www.ford.com/","title":"Ford","bg":"#ffffff","w":360,"h":2544,"vw":360,"vh":636,"scroll_y":0,"seq":2,"mode":"tiles","tile_h":636,"tile_count":4,"settling":false,"links":[],"inputs":[]}"##;
        let page2 = vds::parse_vds_json(json2.as_bytes()).unwrap();
        assert!(b.apply_glass_refresh(GlassRefreshResult {
            tab_id,
            generation: 1,
            session: "s-ford".into(),
            result: Ok((page2, None, None)),
        }));
        {
            let gs = b.glass_tabs.get(&tab_id).unwrap();
            let t2 = gs.tiles.iter().find(|t| t.idx == 2).expect("tile 2 kept as stale fallback");
            assert!(t2.stale, "tile 2 must be marked stale for background refresh");
        }

        // 2. Transient failure on tile 3 allows retry (< MAX_TILE_RETRIES); hard 404 exhausts until doc_h grows.
        b.apply_glass_tile_ready(GlassTileResult {
            tab_id,
            session: "s-ford".into(),
            seq: 2,
            idx: 3,
            tile_y: 1908.0,
            tile_h: 636.0,
            doc_h: 0.0,
            frame: None,
            not_found: false,
        });
        assert_eq!(b.glass_tabs.get(&tab_id).unwrap().failed_tiles.get(&3), Some(&1));

        b.apply_glass_tile_ready(GlassTileResult {
            tab_id,
            session: "s-ford".into(),
            seq: 2,
            idx: 4,
            tile_y: 2544.0,
            tile_h: 636.0,
            doc_h: 0.0,
            frame: None,
            not_found: true,
        });
        assert_eq!(b.glass_tabs.get(&tab_id).unwrap().failed_tiles.get(&4), Some(&MAX_TILE_RETRIES));

        // 3. Newer seq=3 tile arrives with doc_h growth (3816) -> accepted, seq upgraded, failed_tiles cleared!
        let painted = b.apply_glass_tile_ready(GlassTileResult {
            tab_id,
            session: "s-ford".into(),
            seq: 3,
            idx: 2,
            tile_y: 1272.0,
            tile_h: 636.0,
            doc_h: 3816.0,
            frame: Some(DecodedImage { width: 720, height: 1272, pixels: vec![green; 720 * 1272] }),
            not_found: false,
        });
        assert!(painted);
        let gs = b.glass_tabs.get(&tab_id).unwrap();
        assert_eq!(gs.page.seq, 3);
        assert_eq!(gs.page.tile_count, 6);
        assert!(gs.failed_tiles.is_empty(), "doc growth must clear prior 404/failure markers");
        assert!(!gs.tiles.iter().find(|t| t.idx == 2).unwrap().stale);
    }

    #[test]
    fn interpret_handles_urls_hosts_and_search_queries() {
        assert_eq!(interpret("https://example.com/a").unwrap().0.document(), "https://example.com/a");
        assert_eq!(interpret("example.com").unwrap().0.document(), "https://example.com/");
        assert!(interpret("javascript:alert(1)").is_none());
        assert_eq!(
            interpret("violet os browser").unwrap().0.document(),
            "https://lite.duckduckgo.com/lite/?q=violet+os+browser"
        );
    }

    #[test]
    fn live_first_loading_pill_bfcache_skip_and_tap_history() {
        let (msg_tx, _msg_rx) = mpsc::channel::<MainMsg>();
        let mut b = Browser::new(msg_tx, "/tmp/ladybird-test-live-nav.json".into());
        b.glass_config = Some(GlassConfig {
            base_url: "http://127.0.0.1:7842".into(),
            token: None,
        });
        let tab_id = b.tabs.current().id;

        // 1. Loaded Native DDG Lite page shows `Native` pill; resolving DDG redirect unwraps directly.
        let ddg_url = Url::parse("https://lite.duckduckgo.com/lite/?q=ford+bronco").unwrap();
        b.tabs.current_mut().location = Location::Web(ddg_url.clone());
        assert_eq!(b.glass_badge_for_current(), GlassBadge::Native);
        let unwrapped = b
            .resolve_href("//duckduckgo.com/l/?uddg=https%3A%2F%2Fwww.ford.com%2Fsuvs%2Fbronco%2F&rut=123")
            .unwrap();
        assert_eq!(unwrapped.document(), "https://www.ford.com/suvs/bronco/");

        // 2. While a Live-First load is in progress from a Native page, pill shows `• Live` (never flashes `Native`).
        b.tabs.current_mut().loading_gen = Some(7);
        b.glass_loading_tabs.insert(tab_id, (7, "lb-t1-s1".into()));
        assert_eq!(b.glass_badge_for_current(), GlassBadge::LiveVds);

        // Stopping reverts pill cleanly back to `Native`.
        b.reload_or_stop();
        assert_eq!(b.glass_badge_for_current(), GlassBadge::Native);
        assert!(b.glass_loading_tabs.is_empty());

        // 3. Stale Native bfcache for a Live-First host is skipped when Glass is ready,
        //    but honored when the user explicitly pinned Native OR for a Native-default host.
        let ford_loc = Location::Web(Url::parse("https://www.ford.com/").unwrap());
        let hn_loc = Location::Web(Url::parse("https://news.ycombinator.com/").unwrap());
        {
            let tab = b.tabs.current_mut();
            tab.location = ford_loc.clone();
            tab.layout = Some(layout::Layout::default());
            tab.save_current_to_bfcache();
            tab.location = hn_loc.clone();
            tab.layout = Some(layout::Layout::default());
            tab.save_current_to_bfcache();
        }
        assert!(
            !b.restore_from_bfcache(&ford_loc, 0.0),
            "stale Native bfcache for Live-First host must be skipped when Glass is ready"
        );
        assert!(
            b.restore_from_bfcache(&hn_loc, 0.0),
            "Native-default host must still restore instant bfcache"
        );

        // Re-save ford.com in bfcache and pin Native -> bfcache restores cleanly.
        {
            let tab = b.tabs.current_mut();
            tab.location = ford_loc.clone();
            tab.layout = Some(layout::Layout::default());
            tab.save_current_to_bfcache();
        }
        b.native_override_hosts.insert(Store::normalize_host("www.ford.com"));
        assert!(
            b.restore_from_bfcache(&ford_loc, 0.0),
            "user-pinned Native host must honor bfcache"
        );
        b.native_override_hosts.remove(&Store::normalize_host("www.ford.com"));

        // 4. Live page `/v1/tap` navigation pushes back_stack, clears forward_stack & backoff,
        //    and ignores stale generation responses.
        let tesla_url = Url::parse("https://www.tesla.com/").unwrap();
        let page1 = vds::parse_vds_json(
            br##"{"v":2,"session":"lb-t1-s2","url":"https://www.tesla.com/","title":"Tesla","bg":"#000000","w":360,"h":2000,"vw":360,"vh":636,"scroll_y":0,"seq":1,"mode":"tiles","tile_h":636,"tile_count":4,"links":[],"inputs":[]}"##,
        )
        .unwrap();
        b.tabs.current_mut().loading_gen = Some(10);
        b.apply_loaded(LoadResult {
            tab_id,
            generation: 10,
            location: Location::Web(tesla_url.clone()),
            restore_scroll: Some(0.0),
            glass_unavailable: false,
            result: Ok(LoadPayload::Glass {
                page: page1,
                frame: None,
                initial_tile: None,
                fetch_ms: 12,
                auto_escalated: false,
            }),
        });
        b.tabs.current_mut().back_stack.clear();
        b.tabs
            .current_mut()
            .forward_stack
            .push((Location::Web(Url::parse("https://example.com/old").unwrap()), 0.0));
        b.glass_backoff_until = Some(Instant::now() + GLASS_OFFLINE_BACKOFF);

        // Stale generation tap must be ignored.
        let stale_page = vds::parse_vds_json(
            br##"{"v":2,"session":"lb-t1-s2","url":"https://www.tesla.com/stale","title":"Stale","bg":"#000000","w":360,"h":1200,"vw":360,"vh":636,"scroll_y":0,"seq":2,"mode":"tiles","tile_h":636,"tile_count":2,"links":[],"inputs":[]}"##,
        )
        .unwrap();
        assert!(!b.apply_glass_interaction(GlassInteractionResult {
            tab_id,
            generation: 9,
            session: "lb-t1-s2".into(),
            kind: GlassInteractionKind::Tap,
            result: Ok((stale_page, None, None)),
        }));
        assert_eq!(b.tabs.current().location, Location::Web(tesla_url.clone()));

        // Current generation tap navigating to /modely updates location, pushes back_stack, clears forward_stack & backoff.
        let modely_page = vds::parse_vds_json(
            br##"{"v":2,"session":"lb-t1-s2","url":"https://www.tesla.com/modely","title":"Model Y | Tesla","bg":"#000000","w":360,"h":2400,"vw":360,"vh":636,"scroll_y":0,"seq":2,"mode":"tiles","tile_h":636,"tile_count":4,"links":[],"inputs":[]}"##,
        )
        .unwrap();
        assert!(b.apply_glass_interaction(GlassInteractionResult {
            tab_id,
            generation: 10,
            session: "lb-t1-s2".into(),
            kind: GlassInteractionKind::Tap,
            result: Ok((modely_page, None, None)),
        }));
        assert_eq!(
            b.tabs.current().location,
            Location::Web(Url::parse("https://www.tesla.com/modely").unwrap())
        );
        assert_eq!(b.tabs.current().title, "Model Y | Tesla");
        assert_eq!(b.tabs.current().back_stack.len(), 1);
        assert_eq!(b.tabs.current().back_stack[0].0, Location::Web(tesla_url));
        assert!(b.tabs.current().forward_stack.is_empty());
        assert!(b.glass_backoff_until.is_none());

        // 5. Idle session reuse vs superseding in-flight session allocates a fresh session ID.
        assert_eq!(b.alloc_glass_session(tab_id), "lb-t1-s2");
        b.glass_loading_tabs.insert(tab_id, (11, "lb-t1-s2".into()));
        let fresh_sess = b.alloc_glass_session(tab_id);
        assert_ne!(fresh_sess, "lb-t1-s2", "superseding an in-flight load must allocate a fresh session");
    }

    #[test]
    fn tile_worker_deduplicates_jobs_and_handles_bumped_seq_applied() {
        let state = Arc::new((
            Mutex::new(TileQueueState {
                pending: VecDeque::new(),
                in_flight: Some(("s1".into(), 1, 0)),
                recent_done: VecDeque::from([("s1".into(), 1, 1)]),
                shutdown: true,
            }),
            Condvar::new(),
        ));
        let worker = GlassTileWorker { state: Arc::clone(&state) };
        let make = |idx| TileJob {
            tab_id: 1,
            session: "s1".into(),
            seq: 1,
            idx,
            tile_h: 636.0,
        };
        worker.sync_desired(vec![make(0), make(1), make(2), make(2), make(3)]);
        {
            let guard = state.0.lock().unwrap();
            let idxs: Vec<u32> = guard.pending.iter().map(|j| j.idx).collect();
            assert_eq!(idxs, vec![2, 3], "in-flight idx=0, recent_done idx=1, and duplicate idx=2 must be skipped");
        }
        // Server returning bumped seq=2 for idx=1 must still clear recent_done (seq=1 <= 2).
        worker.mark_applied("s1", 2, 1);
        {
            let guard = state.0.lock().unwrap();
            assert!(guard.recent_done.is_empty());
        }
        worker.clear_pending();
        {
            let guard = state.0.lock().unwrap();
            assert!(guard.pending.is_empty());
        }
    }
}
