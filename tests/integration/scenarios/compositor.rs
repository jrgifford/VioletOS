//! The compositor cut-over: an open app's frames reach the screen only
//! through Display (the shipped system/compositor, crate::display), the band
//! and the lock screen are out of the Open Runtime's reach, and the lock
//! screen's touches never reach it. The Open Runtime has no mapping of
//! scanout on the phone (supervisor.c); here it can only call Display, as
//! there. targets/qemu/test_system.py checks the same on the real kernel.
use crate::display::{self, scene::H, trusted::BAND_H, ui};
use crate::kernel::{self, WIDTH};
use crate::protocol::*;
use crate::open::sysui::Mode;
use crate::world::*;

const RED: u32 = 0xffe0_1020;

fn phone() -> World {
    World::boot(Image::new().app("probe", ""))
}
fn set_passcode(w: &mut World, pin: &str) {
    let settings = w.open_app("settings");
    assert_eq!(w.app(settings).sys("passcode set"), "ok");
    w.settle();
    w.enter(pin);
    w.enter(pin);
    assert_eq!(w.logged("trusted ui: passcode set"), 1, "{}", w.log());
    w.front(None);
}
fn frames() -> u32 {
    display::with(|d, _| d.comp.budget.frames)
}

#[test]
fn fixed_trust_ring_ignores_every_shipped_theme_and_scrim() {
    use crate::open::sysui::resolve_band_look;
    let _w = phone();
    let themes = ["ivory", "signal", "grey", "paper", "sand", "sage", "slate", "concrete",
        "fog", "ash", "bone", "neutral", "aluminium", "anthracite", "plan", "navy",
        "internet", "print", "mint", "fern", "celadon", "studio"];
    let grounds = [None, Some("0"), Some("50"), Some("100"), Some("200"), Some("300"),
        Some("400"), Some("500"), Some("600"), Some("700"), Some("800"), Some("850"),
        Some("900"), Some("950")];
    let mut looks = 0;
    display::with(|_, board| {
        for theme in themes {
            for form in ["faceplate", "studio"] {
                for appearance in ["light", "dark"] {
                    for depth in ["deep", "lifted"] {
                        for ground in grounds {
                            let look = resolve_band_look(Some(form), Some(theme), Some(appearance),
                                ground, None, Some(depth), false);
                            let bg = look.ground.expect("shipped theme has a ground");
                            looks += 1;
                            for dim in 0..=46 {
                                let at = 8 * WIDTH + 360;
                                board.screen[at] = ui::scrim_pixel(bg, dim);
                                let mut pen = ui::Pen::new(board, display::scene::Rect::new(360, 8, 361, 9));
                                ui::trust_ring(&mut pen, false);
                                assert_eq!(pen.hw.screen[at], ui::BG,
                                    "{theme}/{form}/{appearance}/{depth}/{ground:?}, scrim={dim}");
                                ui::trust_ring(&mut pen, true);
                                assert_eq!(pen.hw.screen[at], ui::ACCENT);
                            }
                        }
                    }
                }
            }
        }
    });
    assert_eq!(looks, 2464);
}

#[test]
fn an_open_apps_frame_is_composed_by_display_below_the_band() {
    let mut w = phone();
    let probe = w.open_app("probe");
    let before = frames();
    assert_eq!(w.present(probe, RED), OK);
    assert!(frames() > before, "Display composed it");
    // Its rows are shown, and not one of the band's, though it drew there too.
    assert!((BAND_H as usize..H as usize).step_by(97).all(|y| w.screen.pixel(360, y) == RED));
    assert!(display::with(|_, b| b.surface[5] == RED), "the app's pixels are in the surface's band rows");
    assert!(!w.screen.any(0, BAND_H as usize, RED), "they reached the band");
    assert!(w.screen.pixel(700, 2) == ui::BAND_BG || w.screen.pixel(700, 2) == ui::INK);
    // The rows shown were timed against the frame budget and named for the viewer.
    display::with(|d, b| {
        assert!(d.comp.budget.last <= d.comp.budget.budget());
        assert_eq!(b.screen[display::display::PIXELS], 0x5452_4944);
    });
    // Behind Home it is not in front: nothing of it is shown.
    w.front(None);
    assert_eq!(w.present(probe, 0xff00_ff00), INVALID);
    assert!(!w.screen.any(BAND_H as usize, H as usize, 0xff00_ff00));
}

#[test]
fn a_rectangle_is_clipped_to_the_screen_and_never_reaches_system_rows() {
    let mut w = phone();
    w.open_app("probe");
    display::with(|_, b| b.surface.fill(RED));
    let show = |r: [u32; 4]| {
        let mut m = Message::new(EXECUTE, SCREEN_SHOW, r[0] | r[1] << 16);
        m.arg = r[2] | r[3] << 16;
        crate::open::trusted_ui::call(m).op
    };
    // Only band rows: nothing is the app's to show (and nothing is drawn).
    assert_eq!(show([0, 0, WIDTH as u32, BAND_H]), OK);
    assert!(!w.screen.any(0, H as usize, RED));
    // Across the band: only its part below.
    assert_eq!(show([100, 10, 200, BAND_H + 28]), OK);
    let below = BAND_H as usize;
    assert!(w.screen.pixel(150, below) == RED && w.screen.pixel(150, below + 27) == RED && w.screen.pixel(250, below + 18) != RED);
    assert!(!w.screen.any(0, BAND_H as usize, RED));
    // Outside the surface, or upside down: refused whole.
    for r in [[0, 0, WIDTH as u32 + 1, 10], [0, 1590, 10, H + 1], [10, 700, 5, 800]] {
        assert_eq!(show(r), INVALID, "{r:?}");
    }
    assert_ne!(w.screen.pixel(150, 700), RED);
}

#[test]
fn the_lock_screen_is_beyond_the_open_runtimes_reach() {
    let mut w = phone();
    set_passcode(&mut w, "1357");
    let probe = w.open_app("probe");
    // The app on screen may lock the phone (sysui.rs `may`); then it presents.
    assert_eq!(w.app(probe).sys("lock"), "ok");
    w.settle();
    assert!(w.locked());
    let drawn: Vec<u32> = display::with(|_, b| b.screen[..display::display::PIXELS].to_vec());
    assert_eq!(w.present(probe, RED), BUSY, "a present over the lock screen is refused");
    assert!(!w.screen.any(0, H as usize, RED));
    assert!(display::with(|_, b| b.screen[..display::display::PIXELS] == drawn[..]), "the lock screen changed");
    assert_eq!(w.screen.pixel(2, 2), ui::ACCENT);
    // None of the pad's touches, nor any other, is handed to the Open Runtime.
    let calls = kernel::ipc::calls().len();
    for (x, y) in [(140, 870), (360, 870), (580, 1350), (360, 10), (360, 400)] {
        assert_eq!(w.tap(x, y), None, "a touch at {x},{y} on the lock screen reached the Open Runtime");
    }
    // It asked (one SCREEN_TOUCH a report and more), and was given nothing.
    assert!(kernel::ipc::calls()[calls..].iter().any(|(_, m)| m.key == SCREEN_TOUCH));
    w.enter("1357");
    assert!(!w.locked());
    // Unlocked, the app's rows come back and its touches reach it.
    assert_eq!(w.present(probe, RED), OK);
    assert_eq!(w.screen.pixel(360, 800), RED);
    assert_eq!(w.tap(360, 800), Some(probe));
}

#[test]
fn only_display_may_try_a_passcode_with_storage() {
    let mut w = phone();
    set_passcode(&mut w, "2468");
    let mut w = w.reboot();
    assert!(w.locked());
    // The Open Runtime's own request with a secret (as an older one sent
    // them) is refused by Storage, and not counted against the passcode.
    use crate::storage::writeback;
    let mut data = [0u8; 96 + 32];
    data[96..].copy_from_slice(&[7; 32]);
    assert_eq!(writeback::key_call(&mut crate::storage::Port, writeback::proto::UNLOCK, &data).err(), Some(writeback::proto::EACCES));
    let mut setpin = [0u8; writeback::proto::SETPIN_LEN];
    setpin[96] = writeback::proto::KEY_NEW as u8;
    assert_eq!(writeback::key_call(&mut crate::storage::Port, writeback::proto::SETPIN, &setpin).err(), Some(writeback::proto::EACCES));
    // Display sends nothing but the key block's requests.
    let r = writeback::proto::Req { op: writeback::proto::LIST, ..Default::default() };
    let mut win = vec![0u8; 4096];
    let n = writeback::proto::encode(&mut win, &r, b"", b"", b"", b"").unwrap();
    assert_eq!(crate::storage::serve_display(&mut win, n), DENIED);
    // The passcode typed on Display's pad still opens it.
    w.enter("2468");
    assert!(!w.locked());
    assert_eq!(w.logged("trusted ui: volume open"), 1);
}

#[test]
fn holding_the_band_goes_home_and_no_app_sees_the_press() {
    let mut w = phone();
    let probe = w.open_app("probe");
    assert_eq!(w.finger(360, 8, true), None);
    w.advance_ms(1200);
    assert_eq!(w.finger(360, 8, false), None);
    assert_eq!(w.rt.foreground, w.rt.home, "back on Home");
    assert_ne!(w.rt.foreground, Some(probe));
}

#[test]
fn the_screen_going_off_locks_in_display() {
    let mut w = phone();
    set_passcode(&mut w, "1357");
    assert!(!w.locked());
    crate::open::trusted_ui::screen_off();
    assert!(w.locked());
    crate::open::trusted_ui::screen_on();
    w.settle();
    assert_eq!(w.screen.pixel(45, 805), ui::PANEL, "the lock screen is what comes back");
}

#[test]
fn an_interrupted_question_is_cancelled_without_recording_a_user_answer() {
    let mut w = phone();
    w.install("myapp", "caps: net\n");
    let app = w.open_app("myapp");
    w.present(app, RED);
    assert!(w.app(app).sys("consent net").starts_with("pending"));
    w.settle();
    assert_eq!(w.mode(), Mode::Prompt);
    let before = crate::open::trusted_ui::with(|s| s.answers);
    crate::open::trusted_ui::screen_off();
    crate::open::trusted_ui::screen_on();
    w.settle();
    assert_eq!(w.mode(), Mode::App);
    assert_eq!(crate::open::trusted_ui::with(|s| s.answers), before);
    assert!(crate::open::trusted_ui::with(|s| s.consent.prompt.is_none()));
    assert!(w.app(app).sys("consent net").starts_with("pending"), "the next request asks again");
    w.settle();
    w.answer_prompt(false);
    assert_eq!(w.mode(), Mode::App);
}

#[test]
fn the_idle_lock_runs_on_displays_own_timer() {
    let mut w = phone();
    set_passcode(&mut w, "1357");
    let probe = w.open_app("probe");
    assert!(!w.locked());
    // Five minutes with no touch, and nothing from the Open Runtime at all:
    // Display's timer (services/display/process.rs) locks.
    crate::kernel::clock::advance_ns(display::trusted::AUTO_LOCK_NS + 1);
    let calls = kernel::ipc::calls().len();
    display::with(|d, b| d.tick(b));
    assert_eq!(kernel::ipc::calls().len(), calls, "the Open Runtime was asked for nothing");
    assert!(display::with(|d, b| d.state(b) & ST_LOCKED != 0));
    assert_eq!(w.screen.pixel(45, 805), ui::PANEL, "the lock screen is drawn");
    assert_eq!(w.present(probe, RED), BUSY);
    // The Open Runtime hears of it on its next pass, and why.
    w.settle();
    assert!(w.locked());
    assert_eq!(w.logged("trusted ui: idle"), 1, "{}", w.log());
}

#[test]
fn multi_touch_slots_respect_prompt_and_lock_screen_boundaries() {
    let mut w = phone();
    w.install("recorder", "caps: mic\n");
    let app = w.open_app("recorder");

    let slot = |id: u8, x: i32, y: i32, ev: u8, down: bool| display::server::TouchSlot {
        id,
        x,
        y,
        ev,
        p: if down { 32 } else { 0 },
        down,
    };
    let sample = |x: i32, y: i32, down: bool, any_down: bool, primary_id: u8, s: &[display::server::TouchSlot]| {
        let mut slots = [display::server::TouchSlot::default(); TOUCH_SLOTS];
        for (dst, src) in slots.iter_mut().zip(s.iter()) {
            *dst = *src;
        }
        display::with(|_, b| {
            b.mt_sample = Some(display::server::TouchSample { x, y, down, any_down, primary_id, count: s.len(), slots });
        });
        crate::open::trusted_ui::call(Message::new(EXECUTE, SCREEN_TOUCH, TOUCH_SAMPLE))
    };
    let read_slots = || -> Vec<(u8, i32, i32, bool, u8)> {
        let r = crate::open::trusted_ui::call(Message::new(EXECUTE, SCREEN_TOUCH_SLOTS, 0));
        assert_eq!(r.op, OK);
        let n = (r.arg as usize & 0xff).min(TOUCH_SLOTS);
        let t = r.text();
        (0..n)
            .map(|k| {
                let b = &t[k * 6..k * 6 + 6];
                (
                    b[4],
                    u16::from_le_bytes([b[0], b[1]]) as i32,
                    u16::from_le_bytes([b[2], b[3]]) as i32,
                    b[5] & 1 != 0,
                    (b[5] >> 1) & 7,
                )
            })
            .collect()
    };

    // Single finger keeps ST_MULTI off.
    let r = sample(200, 700, true, true, 0, &[slot(0, 200, 700, 1, true)]);
    assert_ne!(r.value & ST_DOWN, 0);
    assert_eq!(r.value & ST_MULTI, 0);

    // Two fingers light ST_MULTI and deliver both slots over SCREEN_TOUCH_SLOTS.
    let r = sample(205, 705, true, true, 0, &[slot(0, 205, 705, 2, true), slot(1, 520, 920, 1, true)]);
    assert_ne!(r.value & (ST_DOWN | ST_MULTI), 0);
    assert_eq!(read_slots(), vec![(0, 205, 705, true, 2), (1, 520, 920, true, 1)]);

    // Primary lifts (suppressed single-touch down=false while any_down=true): Display keeps ST_DOWN & ST_MULTI latched across 2 -> 1.
    let r = sample(205, 705, false, true, 0, &[slot(0, 205, 705, 3, false), slot(1, 530, 930, 2, true)]);
    assert_ne!(r.value & ST_DOWN, 0);
    assert_ne!(r.value & ST_MULTI, 0);
    assert_eq!(read_slots(), vec![(0, 205, 705, false, 3), (1, 530, 930, true, 2)]);

    // Remaining finger lifts (1 -> 0): UP drain preserves ST_MULTI, next empty poll clears both.
    let r = sample(530, 930, false, false, 1, &[slot(1, 530, 930, 3, false)]);
    assert_eq!(r.value & ST_DOWN, 0);
    assert_ne!(r.value & ST_MULTI, 0);
    assert_eq!(read_slots(), vec![(1, 530, 930, false, 3)]);
    let r = sample(0, 0, false, false, 0, &[]);
    assert_eq!(r.value & (ST_DOWN | ST_MULTI), 0);

    // System band grab (slot 0 at y=8) blocks all client multi-touch slots.
    let r = sample(360, 8, true, true, 0, &[slot(0, 360, 8, 1, true), slot(1, 400, 820, 1, true)]);
    assert!(read_slots().is_empty());
    assert_eq!(r.value & ST_MULTI, 0);
    let _ = sample(0, 0, false, false, 0, &[]);

    // Conversely, an active client touch eats any secondary finger on the band (Grab::Dead).
    let r = sample(400, 820, true, true, 0, &[slot(0, 400, 820, 1, true), slot(1, 360, 8, 1, true)]);
    assert_eq!(read_slots(), vec![(0, 400, 820, true, 1)]);
    assert_eq!(r.value & ST_MULTI, 0);
    let _ = sample(0, 0, false, false, 0, &[]);

    // Trusted UI consent prompt takes the screen and withholds multi-touch slots.
    assert_eq!(w.app(app).sys("consent mic"), "pending");
    w.settle();
    let r = sample(220, 740, true, true, 0, &[slot(0, 220, 740, 1, true), slot(1, 500, 900, 1, true)]);
    assert_eq!(r.value & (ST_DOWN | ST_MULTI), 0);
    assert!(read_slots().is_empty());
    let _ = sample(0, 0, false, false, 0, &[]);
    display::with(|_, b| b.mt_sample = None);
    w.answer_prompt(false);

    // Lock screen also withholds multi-touch slots from the Open Runtime.
    set_passcode(&mut w, "1357");
    w.front(Some(app));
    assert_eq!(w.app(app).sys("lock"), "ok");
    w.settle();
    assert!(w.locked());
    let r = sample(220, 740, true, true, 0, &[slot(0, 220, 740, 1, true), slot(1, 500, 900, 1, true)]);
    assert_eq!(r.value & (ST_DOWN | ST_MULTI), 0);
    assert!(read_slots().is_empty());
    display::with(|_, b| b.mt_sample = None);
}

#[test]
fn active_voice_screen_off_and_idle_lock_keep_mic_while_prompts_and_entry_stop_it() {
    use crate::open::mic_policy;
    use crate::open::policy::Cap;
    use crate::open::sysui::Mode;

    let mut w = phone();
    set_passcode(&mut w, "1357");
    let agent = w.open_app("agent");
    assert!(w.app(agent).open("/dev/violet/mic", O_RDONLY).is_ok());
    let agent_bg = mic_policy::allow_background_mic(w.app(agent).holds(Cap::System), w.app(agent).holds(Cap::Mic));
    assert!(agent_bg, "shipped Agent has system + mic");
    assert_eq!(mic_policy::mic_listen_arg(agent_bg), MIC_KEEP_ASLEEP);

    // An ordinary installed app with mic consent has no system capability and
    // must never receive MIC_KEEP_ASLEEP or survive lock/screen-off.
    w.install("recorder", "caps: mic\n");
    let rec = w.open_app("recorder");
    assert_eq!(w.app(rec).sys("consent mic"), "pending");
    w.settle();
    assert_eq!(w.mode(), Mode::Prompt);
    // Permission prompt stops even an authorized background listener.
    assert!(!mic_policy::keep_mic_on_ui_switch(w.mode() as u32, agent_bg));
    assert!(!mic_policy::may_resume_mic(1, w.mode() as u32, agent_bg));
    w.answer_prompt(true);
    let rec_bg = mic_policy::allow_background_mic(w.app(rec).holds(Cap::System), w.app(rec).holds(Cap::Mic));
    assert!(!rec_bg);
    assert_eq!(mic_policy::mic_listen_arg(rec_bg), 0);

    // Power-button screen-off locks Display while Agent's active voice keeps mic running.
    w.front(Some(agent));
    crate::open::trusted_ui::screen_off();
    assert!(w.locked());
    assert_eq!(w.mode(), Mode::Lock);
    assert!(mic_policy::keep_mic_on_ui_switch(w.mode() as u32, agent_bg));
    assert!(mic_policy::may_resume_mic(1, w.mode() as u32, agent_bg));
    assert!(!mic_policy::keep_mic_on_ui_switch(w.mode() as u32, rec_bg));
    assert_eq!(w.present(agent, RED), DENIED, "blanked screen refuses app presents while voice is active");
    crate::open::trusted_ui::screen_on();
    w.settle();
    assert_eq!(w.mode(), Mode::Lock);
    assert_eq!(w.present(agent, RED), BUSY, "lock screen protects pixels while voice is active");
    w.enter("1357");
    assert_eq!(w.mode(), Mode::App);

    // Idle auto-lock on Display's own timer also keeps Agent's voice alive while locking.
    crate::kernel::clock::advance_ns(display::trusted::AUTO_LOCK_NS + 1);
    display::with(|d, b| d.tick(b));
    w.settle();
    assert!(w.locked());
    assert_eq!(w.mode(), Mode::Lock);
    assert!(mic_policy::keep_mic_on_ui_switch(w.mode() as u32, agent_bg));
    w.enter("1357");
    assert_eq!(w.mode(), Mode::App);

    // Passcode entry (Mode::Entry) always stops capture, even for Agent.
    let settings = w.open_app("settings");
    assert_eq!(w.app(settings).sys("passcode off"), "ok");
    w.settle();
    assert_eq!(w.mode(), Mode::Entry);
    assert!(!mic_policy::keep_mic_on_ui_switch(w.mode() as u32, agent_bg));
    assert!(!mic_policy::may_resume_mic(1, w.mode() as u32, agent_bg));
}
