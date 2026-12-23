//! Host tests for the trusted system UI's rules (runtime/open/sysui.rs, and
//! Display's half, system/compositor/trusted.rs, which it includes), run
//! by `make test-unit`: the band, the anti-tapjacking taps, the keypad and
//! the keyboard, the passcode (PBKDF2 known answers, the key block deciding,
//! the back-off), secure prompts, notifications and the sys command table.
//! Storage's key block is a model here (`Model`); tests/integration runs the
//! same rules against the shipped Storage.
#![allow(dead_code)]
extern crate alloc;

#[path = "../sysui.rs"]
mod sysui;
use sysui::*;

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

const S: u64 = 1_000_000_000;
/// Iterations the tests' passcodes get (kdf::MIN_ITERATIONS would be slow here).
const N: u32 = 1000;

/// Storage's key block as a model: the secret that opens it, its salt and
/// count, and the wrong attempts, counted before they are checked.
#[derive(Default)]
struct Model {
    pin: Option<([u8; 32], [u8; 16], u32, bool)>,
    failures: u32,
    /// The disk fails: every answer is Closed.
    broken: bool,
    calls: u32,
}
impl Model {
    fn info(&self, state: State) -> Info {
        let (pin_set, salt, iterations, alnum) = match self.pin {
            Some((_, salt, n, a)) => (true, salt, n, a),
            None => (false, [0; 16], 0, false),
        };
        Info { state, pin_set, alnum, failures: self.failures, iterations, wait: backoff_secs(self.failures), salt, usb: false }
    }
    fn check(&mut self, secret: Option<&[u8; 32]>) -> Result<(), Info> {
        if self.broken {
            return Err(Info { state: State::Closed, ..Info::default() });
        }
        let Some((want, ..)) = self.pin else { return Ok(()) };
        self.failures += 1;
        if secret != Some(&want) {
            return Err(self.info(State::Wrong));
        }
        self.failures = 0;
        Ok(())
    }
}
impl Vault for Model {
    fn unlock(&mut self, secret: &[u8; 32]) -> Info {
        self.calls += 1;
        match self.check(Some(secret)) {
            Ok(()) => self.info(State::Open),
            Err(i) => i,
        }
    }
    fn set(&mut self, old: Option<&[u8; 32]>, new: Option<&NewSecret>) -> Info {
        if let Err(i) = self.check(old) {
            return i;
        }
        self.pin = new.map(|n| (n.secret, n.salt, n.iterations, n.alnum));
        self.info(State::Open)
    }
}

fn drive(p: &mut Pass, now: u64, v: &mut Model) -> u8 {
    let mut acts = 0;
    while p.busy() {
        acts |= p.work(5000, now, v);
    }
    acts
}

/// Type on the pad (digits) or, for anything else, on the keyboard.
fn enter(p: &mut Pass, code: &str, now: u64) -> u8 {
    let mut acts = 0;
    for c in code.bytes() {
        if c.is_ascii_digit() {
            acts |= p.key(c - b'0', now);
        } else {
            if !p.keyboard {
                acts |= p.key(SWITCH, now);
            }
            if c.is_ascii_uppercase() {
                acts |= p.key(SHIFT, now);
            }
            acts |= p.key(c.to_ascii_lowercase(), now);
        }
    }
    acts | p.key(OK, now)
}

/// Set a passcode through the pad as Settings would start it.
fn set_new(p: &mut Pass, v: &mut Model, code: &str) {
    p.new_iterations = N;
    assert!(p.begin(Some([5; 16])));
    assert_eq!(p.step, Some(Step::New));
    enter(p, code, 0);
    assert_eq!(p.step, Some(Step::Confirm));
    enter(p, code, 0);
    let acts = drive(p, 0, v);
    assert_eq!(acts & (CHANGED | DONE), CHANGED | DONE);
}
/// A phone with no passcode, the volume open.
fn open() -> (Pass, Model) {
    let mut p = Pass::new();
    p.boot(Some(Info::default()), 0);
    assert!(p.opened && !p.locked);
    (p, Model::default())
}
/// A restart: the first UNLOCK with no secret, as Storage answers it.
fn reboot(v: &Model, now: u64) -> Pass {
    let mut p = Pass::new();
    p.boot(Some(v.info(if v.pin.is_some() { State::Locked } else { State::Open })), now);
    p
}

#[test]
fn band_rows() {
    if cfg!(band_over_app) {
        // the handset: the app's top rows are shown, the band printed over them
        assert_eq!(app_rows(0, 1600, false), Some((0, 1600)));
        assert_eq!(app_rows(10, 20, false), Some((10, 20)));
    } else {
        assert_eq!(app_rows(0, 1600, false), Some((BAND_H, 1600)));
        assert_eq!(app_rows(0, BAND_H, false), None);
        assert_eq!(app_rows(10, 20, false), None);
    }
    assert_eq!(app_rows(100, 200, false), Some((100, 200)));
    assert_eq!(app_rows(100, 200, true), None);
    assert_eq!(app_rows(0, 1600, true), None);
}

#[test]
fn the_passcode_kdf_is_storages_pbkdf2() {
    // Python's hashlib.pbkdf2_hmac("sha256", ...), as crypt/tests/host.rs.
    let salt: [u8; 16] = core::array::from_fn(|i| i as u8);
    assert_eq!(hex(&kdf::pbkdf2(b"1357", &salt, 1000)), "67dcb00c7b1232cb6dbf35a6c47f4b735d33c541e792a1cf1136fddd063ac0a7");
    assert_eq!(hex(&kdf::pbkdf2(b"password", b"salt", 4096)), "c5e478d59288c841aa530db6845c4c8d962893a001ce4e11a4963873aa98134a");
    // A new passcode gets about a second of iterations, never fewer than before.
    assert!(kdf::iterations_for(u64::MAX) == kdf::MIN_ITERATIONS && kdf::MIN_ITERATIONS == 100_000);
    assert_eq!(Pass::new().new_iterations, kdf::MIN_ITERATIONS);
}

#[test]
fn backoff_schedule() {
    assert_eq!((0..5).map(backoff_secs).collect::<Vec<_>>(), [0, 0, 0, 0, 0]);
    assert_eq!(backoff_secs(5), 30);
    assert_eq!(backoff_secs(6), 60);
    assert_eq!(backoff_secs(7), 120);
    assert_eq!(backoff_secs(11), 1920);
    assert_eq!(backoff_secs(12), 3600);
    assert_eq!(backoff_secs(u32::MAX), 3600);
}

#[test]
fn a_volume_storage_cannot_open_keeps_the_phone_locked() {
    let mut p = Pass::new();
    p.boot(Some(Info { state: State::Closed, ..Info::default() }), 0);
    assert!(p.locked && p.stored == Stored::Damaged && !p.opened, "fail closed");
    assert_eq!(p.note, "STORAGE UNREADABLE - RESTART");
    assert!(!p.begin(None) && !p.begin(Some([1; 16])), "and the passcode cannot be changed either");
    for k in [1, 2, 3, 4, OK] {
        p.key(k, 10 * S);
    }
    assert!(p.locked && !p.busy(), "nothing is even tried");
    // No disk at all: nothing was ever kept, nothing locks.
    let mut none = Pass::new();
    none.boot(None, 0);
    assert!(!none.locked && !none.lock() && none.opened);
}

#[test]
fn set_lock_unlock_with_backoff() {
    let (mut p, mut v) = open();
    set_new(&mut p, &mut v, "2468");
    let (secret, salt, n, alnum) = v.pin.unwrap();
    assert_eq!((salt, n, alnum), ([5; 16], N, false));
    assert_eq!(secret, kdf::pbkdf2(b"2468", &[5; 16], N), "the key block gets the PBKDF2 value, nothing else");
    assert_eq!(p.stored, Stored::Set { salt: [5; 16], iterations: N, alnum: false });

    // A restart: locked, /data closed, and the pad asks.
    let mut p = reboot(&v, 0);
    assert!(p.locked && p.step == Some(Step::Unlock) && !p.opened && !p.keyboard);
    assert!(!p.begin(Some([1; 16])), "no passcode change while locked");
    assert_eq!(p.key(CANCEL, 0), 0, "the lock screen cannot be cancelled");
    // Too short: not an attempt.
    enter(&mut p, "12", 0);
    assert_eq!((p.note, p.busy(), v.calls), ("AT LEAST 4", false, 0));
    let mut now = 0;
    for n in 1..=5u32 {
        enter(&mut p, "1111", now);
        assert!(p.busy());
        assert_eq!(drive(&mut p, now, &mut v) & (UNLOCKED | OPENED), 0);
        assert_eq!((p.note, v.failures), ("WRONG PASSCODE", n));
        now += S;
    }
    // Five wrong: thirty seconds before anything is checked, even the right one.
    assert_eq!(p.not_before, 4 * S + 30 * S);
    assert_eq!(enter(&mut p, "2468", 10 * S), REDRAW);
    assert!(p.locked && !p.busy() && p.note == "WAIT");
    assert_eq!(v.failures, 5, "an attempt refused for the delay is not sent");
    // A restart does not shorten the wait: Storage's count starts it again.
    let q = reboot(&v, 100 * S);
    assert_eq!(q.not_before, 130 * S);
    // After the wait, a sixth wrong one doubles it.
    now = 40 * S;
    enter(&mut p, "9999", now);
    drive(&mut p, now, &mut v);
    assert_eq!(p.not_before, now + 60 * S);
    now += 61 * S;
    enter(&mut p, "2468", now);
    let acts = drive(&mut p, now, &mut v);
    assert_eq!(acts & (UNLOCKED | OPENED), UNLOCKED | OPENED, "the first right passcode opens /data");
    assert!(!p.locked && p.step.is_none() && p.opened);
    assert_eq!(v.failures, 0, "the right passcode resets the count");
    // Locked again (the screen went off): the same check, /data is already open.
    assert!(p.lock());
    enter(&mut p, "2468", now);
    assert_eq!(drive(&mut p, now, &mut v) & (UNLOCKED | OPENED), UNLOCKED);
}

#[test]
fn a_key_block_that_fails_later_does_not_unlock() {
    let (mut p, mut v) = open();
    set_new(&mut p, &mut v, "1357");
    p.lock();
    v.broken = true;
    enter(&mut p, "1357", 0);
    assert_eq!(drive(&mut p, 0, &mut v) & UNLOCKED, 0);
    assert!(p.locked && p.note.starts_with("STORAGE UNREADABLE"));
    // A new passcode Storage could not take is not in force.
    let (mut q, mut w) = open();
    q.new_iterations = N;
    assert!(q.begin(Some([2; 16])));
    enter(&mut q, "4444", 0);
    enter(&mut q, "4444", 0);
    w.broken = true;
    assert_eq!(drive(&mut q, 0, &mut w) & CHANGED, 0);
    assert_eq!((q.stored, q.note), (Stored::None, "CANNOT SAVE - TRY AGAIN"));
}

#[test]
fn change_and_turn_off() {
    let (mut p, mut v) = open();
    assert!(!p.begin(None), "nothing to turn off");
    set_new(&mut p, &mut v, "1234");
    // Change: the current one first; a mismatch on confirm starts over.
    assert!(p.begin(Some([3; 16])));
    assert_eq!(p.step, Some(Step::Current(true)));
    enter(&mut p, "0000", 0);
    drive(&mut p, 0, &mut v);
    assert_eq!((p.step, p.note), (Some(Step::Current(true)), "WRONG PASSCODE"));
    enter(&mut p, "1234", 0);
    drive(&mut p, 0, &mut v);
    assert_eq!(p.step, Some(Step::New));
    enter(&mut p, "5678", 0);
    enter(&mut p, "5679", 0);
    assert_eq!((p.step, p.note), (Some(Step::New), "DID NOT MATCH"));
    enter(&mut p, "5678", 0);
    enter(&mut p, "5678", 0);
    assert_eq!(drive(&mut p, 0, &mut v) & (CHANGED | DONE), CHANGED | DONE);
    assert_eq!(v.pin.unwrap().0, kdf::pbkdf2(b"5678", &[3; 16], N), "rewrapped under the new passcode");
    // Cancel leaves it as it is.
    let before = p.stored;
    assert!(p.begin(Some([4; 16])));
    assert_eq!(p.key(CANCEL, 0) & DONE, DONE);
    assert!(p.step.is_none() && p.stored == before);
    // Off: the current passcode, then the key block wraps with the root key alone.
    assert!(p.begin(None));
    enter(&mut p, "5678", 0);
    assert_eq!(drive(&mut p, 0, &mut v) & (CHANGED | DONE), CHANGED | DONE);
    assert_eq!((p.stored, v.pin.is_none()), (Stored::None, true));
    assert!(!p.lock());
}

#[test]
fn a_long_alphanumeric_passcode_on_the_keyboard() {
    let (mut p, mut v) = open();
    let code = "Violet-pass.2026/x:Y";
    set_new(&mut p, &mut v, code);
    let (secret, _, _, alnum) = v.pin.unwrap();
    assert!(alnum, "flagged in the key block: the lock screen opens on the keyboard");
    assert_eq!(secret, kdf::pbkdf2(code.as_bytes(), &[5; 16], N), "case and signs as typed");
    let mut p = reboot(&v, 0);
    assert!(p.locked && p.keyboard);
    // The same letters in the other case are another passcode.
    enter(&mut p, "violet-pass.2026/x:y", 0);
    drive(&mut p, 0, &mut v);
    assert_eq!(p.note, "WRONG PASSCODE");
    enter(&mut p, code, 0);
    assert_eq!(drive(&mut p, 0, &mut v) & OPENED, OPENED);
    // Up to MAX_LEN characters are kept, the rest ignored.
    assert!(p.lock());
    for _ in 0..40 {
        p.key(b'q', 0);
    }
    assert_eq!(p.digits.len, MAX_LEN);
    // SHIFT applies to one letter only.
    p.digits.clear();
    p.key(SHIFT, 0);
    p.key(b'a', 0);
    p.key(b'b', 0);
    assert_eq!(p.digits.get(), b"Ab");
}

#[test]
fn taps_need_arming_lift_and_same_button() {
    // A finger already down when the overlay appears must lift first.
    let mut t = Taps::new(0, true);
    assert_eq!(t.touch(Some(1), true, S), None);
    assert_eq!(t.touch(Some(1), false, S), None, "the press began before the overlay");
    // Too soon after it appeared.
    let mut t = Taps::new(0, false);
    assert_eq!(t.touch(Some(1), true, ARM_NS - 1), None);
    assert_eq!(t.touch(Some(1), false, ARM_NS + 10), None);
    // Armed: down and up on the same button.
    assert_eq!(t.touch(Some(1), true, ARM_NS + 20), None);
    assert_eq!(t.touch(Some(1), false, ARM_NS + 30), Some(1));
    // Sliding to another button cancels.
    t.touch(Some(0), true, S);
    t.touch(Some(1), true, S);
    assert_eq!(t.touch(Some(1), false, S), None);
    // Lifting off any button does nothing.
    t.touch(Some(1), true, 2 * S);
    assert_eq!(t.touch(None, false, 2 * S), None);
}

#[test]
fn keypad_layout() {
    for n in 0..14 {
        let r = pad_rect(n);
        let (cx, cy) = ((r[0] + r[2] / 2) as i32, (r[1] + r[3] / 2) as i32);
        assert_eq!(pad_hit(cx, cy, true), Some(pad_key(n)));
        assert!(r[1] >= BAND_H && r[1] + r[3] <= HEIGHT && r[0] + r[2] <= WIDTH);
    }
    let c = pad_rect(12);
    assert_eq!(pad_hit((c[0] + 5) as i32, (c[1] + 5) as i32, false), None, "no Cancel on the lock screen");
    assert_eq!(pad_hit(10, 10, true), None);
    // The keyboard: every key where it says, none overlapping, all on screen.
    let keys: Vec<(u8, [u32; 4])> = (0..KB_KEYS + 2).map(kb_key).collect();
    for (k, r) in &keys {
        let (cx, cy) = ((r[0] + r[2] / 2) as i32, (r[1] + r[3] / 2) as i32);
        assert_eq!(kb_hit(cx, cy, true), Some(*k), "{k}");
        assert!(r[1] >= BAND_H && r[1] + r[3] <= HEIGHT && r[0] + r[2] <= WIDTH);
        for (j, o) in &keys {
            let apart = r[0] + r[2] <= o[0] || o[0] + o[2] <= r[0] || r[1] + r[3] <= o[1] || o[1] + o[3] <= r[1];
            assert!(j == k || apart, "{k} and {j} overlap");
        }
    }
    let typed: Vec<u8> = keys.iter().map(|k| k.0).filter(|k| *k > SHIFT).collect();
    assert_eq!(typed.len(), 26 + 4, "26 letters and - . / :");
    assert_eq!(keys.iter().filter(|k| k.0 < 10).count(), 10);
    assert_eq!(prompt_hit(150, (PROMPT_Y + PROMPT_H - 120) as i32), Some(DENY));
    assert_eq!(prompt_hit(500, (PROMPT_Y + PROMPT_H - 120) as i32), Some(ALLOW));
    assert_eq!(prompt_hit(360, 600), None);
}

/// (9 Dec) Why an app asks, from its manifest's `why:` line, as Studio's prompt prints it, and
/// Display's words (trusted.rs `Words`) taking it in pieces of 32 for that app alone.
#[test]
fn why_an_app_asks_comes_from_its_manifest() {
    let text = "caps: location\ndata: lastbook-map.vmap\nwhy: It shows the way to water and to places near you.\n";
    let (why, n) = manifest_why(text);
    assert_eq!(&why[..n], b"It shows the way to water and to places near you.");
    assert_eq!(manifest_why("caps: net\n").1, 0);
    // ’ and · as the prompt's type has them; anything else left out; at most WHY
    let (why, n) = manifest_why("why: It\u{2019}s on \u{b7} caf\u{e9}");
    assert_eq!(&why[..n], b"It\x92s on \xb7 caf");
    assert_eq!(manifest_why(&format!("why: {}", "a".repeat(200))).1, WHY);
    // Display takes the pieces in turn, for the app the name piece began
    let (why, n) = manifest_why(text);
    let mut words = Words::NONE;
    let mut piece = [0u8; 32];
    piece[..7].copy_from_slice(b"compass");
    assert!(words.take(9, 0, &piece));
    for (k, chunk) in why[..n].chunks(32).enumerate() {
        let mut piece = [0u8; 32];
        piece[..chunk.len()].copy_from_slice(chunk);
        assert!(!words.take(8, k as u32 + 1, &piece), "another app's");
        assert!(words.take(9, k as u32 + 1, &piece));
    }
    assert!(!words.take(9, 1, &piece), "out of turn");
    let mut ask = trusted::Ask::new(9, CAP_LOCATION, b"Compass", false);
    ask.words = words;
    assert_eq!(ask.why(), &why[..n]);
    assert_eq!(ask.picture(), Some(&b"compass"[..]));
    // a picture's name is a folder's: nothing else of it is kept
    assert!(words.take(9, 0, b"../x Y\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0"));
    assert_eq!(&words.picture[..words.picture_len], b"x");
}

#[test]
fn consent_rules() {
    let mut c = Consent::default();
    // Not in front, locked, or not a promptable capability: no prompt.
    assert_eq!(c.request(7, "spy", Cap::MIC, false, false), Decision::Deny);
    assert_eq!(c.request(7, "spy", Cap::MIC, true, true), Decision::Deny);
    assert_eq!(c.request(7, "spy", Cap(1 << 20), true, false), Decision::Deny);
    assert!(c.prompt.is_none());
    assert_eq!(c.request(7, "notes", Cap::MIC, true, false), Decision::Prompt);
    assert_eq!(c.request(7, "notes", Cap::MIC, true, false), Decision::Prompt, "still asking");
    assert_eq!(c.request(8, "other", Cap::CAMERA, true, false), Decision::Deny, "one prompt at a time");
    assert_eq!(c.request(7, "notes", Cap::CAMERA, true, false), Decision::Deny);
    c.answer(false);
    assert!(c.prompt.is_none());
    assert_eq!(c.request(7, "notes", Cap::MIC, true, false), Decision::Deny, "a denied app cannot nag");
    assert_eq!(c.decided("notes", Cap::MIC), Some(false));
    assert_eq!(c.request(9, "music", Cap::MIC, true, false), Decision::Prompt);
    assert!(!c.cancel(7) && c.cancel(9));
    assert_eq!(c.decided("music", Cap::MIC), None, "a cancelled prompt keeps no answer");
    c.request(9, "music", Cap::MIC, true, false);
    c.answer(true);
    assert_eq!(c.request(10, "music", Cap::MIC, false, false), Decision::Allow, "kept for the boot");
}

#[test]
fn overlay_routes_touches() {
    let mut ui = Ui::new();
    assert_eq!(ui.mode(), Mode::App);
    assert_eq!(ui.touch(360, 800, true, S), 0);
    // Display shows the prompt the Open Runtime's Consent raised.
    let mut c = Consent::default();
    assert_eq!(c.request(3, "probe", Cap::MIC, true, false), Decision::Prompt);
    assert!(ui.ask(trusted::Ask::new(3, Cap::MIC.0, b"PROBE", false)));
    assert_eq!(ui.mode(), Mode::Prompt);
    ui.arm(0, false);
    let deny = prompt_rect(DENY);
    let (x, y) = ((deny[0] + 10) as i32, (deny[1] + 10) as i32);
    assert_eq!(ui.touch(x, y, true, S), 0);
    assert_eq!(ui.touch(x, y, false, S) & DONE, DONE);
    assert_eq!(ui.mode(), Mode::App);
    // Only the answer comes back, for the pid that asked.
    let (pid, allow) = ui.answer.take().unwrap();
    assert_eq!((pid, allow), (3, false));
    c.answer(allow);
    assert_eq!(c.decided("probe", Cap::MIC), Some(false));
    // The lock outranks a prompt, and none is raised over it.
    ui.pass.boot(Some(Info { state: State::Locked, pin_set: true, iterations: N, ..Info::default() }), 0);
    assert!(!ui.ask(trusted::Ask::new(4, Cap::MIC.0, b"PROBE2", false)));
    assert_eq!(ui.mode(), Mode::Lock);
}

#[test]
fn notifications_are_private_on_the_lock_screen() {
    let mut n = Notes::default();
    assert_eq!(n.summary(), "");
    n.post("Bank", false, "Your code is 123456");
    assert_eq!(n.summary(), "1 NOTIFICATION");
    for i in 0..10 {
        n.post("Chat", true, &format!("hi\n{i}\tthere"));
    }
    assert_eq!(n.list.len(), 8);
    let s = n.summary();
    assert_eq!(s, "8 NOTIFICATIONS");
    assert!(!s.contains("Chat") && !s.contains("123456"));
    assert!(n.lines().lines().all(|l| l.split('\t').count() == 2), "text cannot add fields or lines");
}

#[test]
fn sys_command_table() {
    let app = Caller::default();
    let front = Caller { front: true, ..app };
    let system = Caller { system: true, ..app };
    let opener = Caller { system: true, opener: true, ..app };
    let usb = Caller { usb: true, ..app };
    let settings = Caller { front: true, system: true, settings: true, ..app };
    let home = Caller { front: true, system: true, opener: true, home: true, ..app };
    // Synthetic touches only from the developer's cable, never onto system UI.
    for c in [app, front, system, opener, settings, home] {
        assert!(may("bench", None, &c).is_err());
    }
    assert!(may("bench", None, &usb).is_ok());
    assert!(may("bench", None, &Caller { covered: true, ..usb }).is_err());
    // The Bluetooth host's developer client: the cable only, never while locked.
    for c in [app, front, system, opener, settings, home] {
        assert!(may("bt", Some("bonds"), &c).is_err());
    }
    assert!(may("bt", Some("bonds"), &usb).is_ok());
    assert!(may("bt", Some("bonds"), &Caller { locked: true, ..usb }).is_err());
    // Focus: the app in front, or Home and the Agent for the user.
    assert!(may("install-app", None, &front).is_ok());
    assert!(may("install-app", None, &system).is_ok());
    assert!(may("install-app", None, &app).is_err());
    assert!(may("install-app", None, &Caller { locked: true, ..system }).is_err());
    assert!(may("install-app", None, &Caller { covered: true, ..front }).is_err());

    assert!(may("open", None, &app).is_err());
    assert!(may("launch", None, &app).is_err());
    assert!(may("open", None, &front).is_ok());
    assert!(may("open", None, &opener).is_ok());
    assert!(may("open", None, &Caller { locked: true, ..home }).is_err());
    // Power off: the app on screen, and not while locked.
    assert!(may("power", Some("off"), &front).is_ok());
    assert!(may("power", Some("off"), &app).is_err());
    assert!(may("power", Some("off"), &Caller { locked: true, ..front }).is_err());
    assert!(may("power", None, &app).is_ok(), "plain power (the state) is anyone's");
    assert!(may("open", None, &Caller { covered: true, ..opener }).is_err());
    assert!(may("home", None, &app).is_err());
    assert!(may("home", None, &front).is_ok());
    assert!(may("apps", None, &system).is_err());
    // The microphone, volume and sounds.
    assert!(may("mic", None, &system).is_err());
    assert!(may("mic", None, &front).is_ok());
    assert!(may("volume", None, &app).is_err() && may("sound", None, &app).is_err());
    assert!(may("volume", None, &system).is_ok() && may("sound", None, &front).is_ok());
    // Shared settings: where the agent connects is not for apps.
    assert!(may("set", Some("time.city"), &app).is_err());
    assert!(may("set", Some("time.city"), &front).is_ok());
    assert!(may("set", Some("relay"), &front).is_err());
    assert!(may("set", Some("relay"), &usb).is_ok() && may("set", Some("stun"), &system).is_ok());
    // Biometric unlock toggle: only Settings in front while unlocked, or USB.
    assert!(may("set", Some("fp.unlock"), &settings).is_ok());
    assert!(may("set", Some("fp.unlock"), &usb).is_ok());
    assert!(may("set", Some("fp.unlock"), &app).is_err());
    assert!(may("set", Some("fp.unlock"), &front).is_err());
    assert!(may("set", Some("fp.unlock"), &home).is_err());
    assert!(may("set", Some("fp.unlock"), &Caller { locked: true, ..settings }).is_err());
    assert!(may("set", Some("fp.unlock"), &Caller { front: false, ..settings }).is_err());
    // The passcode: anyone may ask whether one is set; only Settings in front changes it.
    assert!(may("passcode", None, &app).is_ok());
    assert!(may("passcode", Some("set"), &front).is_err());
    assert!(may("passcode", Some("set"), &Caller { front: false, ..settings }).is_err());
    assert!(may("passcode", Some("off"), &settings).is_ok());
    // Notifications are read by Home only, never while locked.
    assert!(may("notifications", None, &front).is_err());
    assert!(may("notifications", None, &home).is_ok());
    assert!(may("notifications", None, &Caller { locked: true, ..home }).is_err());
    // Everything else is as before.
    for verb in ["status", "get", "notify", "consent", "log", "frames", "wifi", "install"] {
        assert!(may(verb, None, &app).is_ok(), "{verb}");
    }
}

#[test]
fn capability_names() {
    for (n, c) in [("mic", Cap::MIC), ("camera", Cap::CAMERA), ("bluetooth", Cap::BLUETOOTH), ("net", Cap::NET), ("jit", Cap::JIT)] {
        assert_eq!(Cap::named(n), Some(c));
        assert!(c.words().is_some());
    }
    assert_eq!(Cap::named("root"), None);
    // Only policy.rs's CONSENT capabilities (net 0, mic 2, bluetooth 3,
    // camera 4, install-apps 9, jit 10) are ever prompted for: for audio out (1), raw HCI (5, the
    // image's apps only), wifi-admin (6) or system (7) policy decides from
    // the manifest alone, so a user's DENY there would be shown but not
    // enforced. The pairing prompt (8) is the Bluetooth host's, never an app's.
    for bit in [1u32, 5, 6, 7, 8] {
        assert_eq!(Cap(1 << bit).words(), None, "bit {bit}");
        let mut c = Consent::default();
        assert_eq!(c.request(7, "app", Cap(1 << bit), true, false), Decision::Deny);
        assert!(c.prompt.is_none());
    }
    assert_eq!(Cap::named("mic-background"), None);
    // policy.rs's CONSENT, as the bits a prompt may ask (kept in step by hand: policy_host.rs checks policy's side).
    let consent: u32 = [Cap::NET, Cap::MIC, Cap::BLUETOOTH, Cap::CAMERA, Cap::INSTALL_APPS, Cap::JIT].iter().map(|c| c.0).sum();
    assert_eq!(consent, 1 | 1 << 2 | 1 << 3 | 1 << 4 | 1 << 9 | 1 << 10);
}

/// Review finding: a prompt raised and answered between two passes of the
/// loop (touches drained before the overlay was drawn) used the previous
/// overlay's armed state, so a down+up on ALLOW counted with no arming.
#[test]
fn a_prompt_counts_no_tap_before_it_is_drawn_and_armed() {
    let mut ui = Ui::new();
    // An earlier overlay (the lock screen) was armed long ago and closed.
    let mut v = Model::default();
    v.pin = Some((kdf::pbkdf2(b"1234", &[0; 16], N), [0; 16], N, false));
    ui.pass.boot(Some(v.info(State::Locked)), 0);
    ui.arm(0, false);
    for k in [1, 2, 3, 4, OK] {
        let [x, y, w, h] = pad_rect((0..14).find(|&n| pad_key(n) == k).unwrap());
        let (x, y) = ((x + w / 2) as i32, (y + h / 2) as i32);
        ui.touch(x, y, true, 10 * S);
        ui.touch(x, y, false, 10 * S);
    }
    while ui.pass.busy() {
        ui.pass.work(5000, 10 * S, &mut v);
    }
    assert_eq!(ui.mode(), Mode::App, "unlocked");
    // The app raises a prompt; before Display draws it, a tap lands on ALLOW.
    assert!(ui.ask(trusted::Ask::new(3, Cap::CAMERA.0, b"EVIL", true)));
    let allow = prompt_rect(ALLOW);
    let (x, y) = ((allow[0] + 10) as i32, (allow[1] + 10) as i32);
    assert_eq!(ui.touch(x, y, true, 20 * S), 0);
    assert_eq!(ui.touch(x, y, false, 20 * S + 50_000_000), 0);
    assert_eq!(ui.answer, None, "nothing counts before the prompt is shown");
    // Drawn and armed: still nothing until a quiet interval has passed.
    ui.arm(21 * S, false);
    ui.touch(x, y, true, 21 * S + 100_000_000);
    ui.touch(x, y, false, 21 * S + 150_000_000);
    assert_eq!(ui.answer, None);
    let t = 21 * S + 150_000_000 + QUIET_NS;
    ui.touch(x, y, true, t);
    assert_eq!(ui.touch(x, y, false, t + 50_000_000) & DONE, DONE);
    assert_eq!(ui.answer, Some((3, true)));
}

/// Review finding: tapping the ALLOW spot over and over (a "tap fast" game)
/// reached it about 400 ms after the prompt came up.
#[test]
fn a_prompt_needs_a_quiet_interval_not_just_a_delay() {
    let mut t = Taps::prompt(0, false);
    // Three taps a second on ALLOW for ten seconds: none counts.
    let mut now = 0;
    for _ in 0..30 {
        assert_eq!(t.touch(Some(ALLOW), true, now), None);
        assert_eq!(t.touch(Some(ALLOW), false, now + 80_000_000), None, "at {now}");
        now += 333_000_000;
    }
    // The player stops; after a quiet interval a deliberate tap counts.
    now += QUIET_NS;
    t.touch(Some(DENY), true, now);
    assert_eq!(t.touch(Some(DENY), false, now + 60_000_000), Some(DENY));
    // The keypad keeps the plain delay, so a passcode can be typed quickly.
    let mut k = Taps::new(0, false);
    for n in 0..8u64 {
        let at = ARM_NS + n * 150_000_000;
        k.touch(Some(1), true, at);
        assert_eq!(k.touch(Some(1), false, at + 50_000_000), Some(1));
    }
}

/// Review finding: nothing ever locked the phone again after it was unlocked.
#[test]
fn idle_auto_lock() {
    let (mut p, mut v) = open();
    assert!(!p.idle(10 * AUTO_LOCK_NS, 0), "no passcode: never");
    set_new(&mut p, &mut v, "2468");
    assert!(!p.idle(AUTO_LOCK_NS - 1, 0));
    assert!(p.idle(AUTO_LOCK_NS, 0) && p.locked && p.step == Some(Step::Unlock));
    assert!(!p.idle(3 * AUTO_LOCK_NS, 0), "already locked");
    // In the middle of changing the passcode: idle also locks, and the change ends.
    let (mut q, mut w) = open();
    set_new(&mut q, &mut w, "2468");
    assert!(q.begin(Some([9; 16])));
    q.key(1, 0);
    assert!(q.idle(AUTO_LOCK_NS, 0) && q.locked && q.digits.len == 0 && q.salt.is_none());
}

/// Review finding: an in-place execve kept the pid, so the band kept the old
/// title; and installed apps' notifications were not marked.
#[test]
fn band_key_and_marked_notifications() {
    let a = band_key(Mode::App, 9, b"/apps/evil", 0);
    assert_ne!(a, band_key(Mode::App, 9, b"/bin/python3", 0), "same pid, new program: redraw");
    assert_ne!(a, band_key(Mode::App, 9, b"/apps/evil", 1));
    assert_ne!(a, band_key(Mode::Prompt, 9, b"/apps/evil", 0));
    assert_eq!(a, band_key(Mode::App, 9, b"/apps/evil", 0));
    let mut n = Notes::default();
    n.post("VIOLET-SYSTEM", true, "Passcode expired");
    n.post("SETTINGS", false, "Wi-Fi joined");
    let lines = n.lines();
    assert!(lines.starts_with("INSTALLED VIOLET-SYSTEM\tPasscode expired\n"), "{lines}");
    assert!(lines.ends_with("SETTINGS\tWi-Fi joined\n"));
}

#[test]
fn band_look_resolves_studio_elfenbein_dark_and_classic_ground_policy() {
    // Empty settings follow `default_studio` with `ground == None`.
    assert_eq!(
        resolve_band_look(None, None, None, None, None, None, false),
        BandLook { studio: false, non_classic: false, ground: None }
    );
    assert_eq!(
        resolve_band_look(None, None, None, None, None, None, true),
        BandLook { studio: true, non_classic: true, ground: None }
    );

    // Classic QEMU look (CLASSIC_PHONE_BASE): non_classic = false, ground = Ivory Stone 100 (#E0DFD8).
    let classic = resolve_band_look(None, Some("ivory"), Some("light"), Some("100"), Some("0"), None, false);
    assert_eq!(classic, BandLook { studio: false, non_classic: false, ground: Some(0xffe0_dfd8) });
    // Classic non-Home apps omit SYNC_HAS_GROUND so `ui::BAND_BG` tests stay green; Home sends #E0DFD8.
    assert_eq!(select_sync_ground(false, classic.non_classic, classic.ground), None);
    assert_eq!(select_sync_ground(true, classic.non_classic, classic.ground), Some(0xffe0_dfd8));

    // Studio Light (EMULATOR_STUDIO_BASE / PHONE_BASE): FIELD ground 0 -> pure #FFFFFF everywhere.
    let studio_light = resolve_band_look(Some("studio"), Some("studio"), Some("light"), Some("theme"), Some("theme"), None, false);
    assert_eq!(studio_light, BandLook { studio: true, non_classic: true, ground: Some(0xffff_ffff) });
    assert_eq!(select_sync_ground(true, studio_light.non_classic, studio_light.ground), Some(0xffff_ffff));
    assert_eq!(select_sync_ground(false, studio_light.non_classic, studio_light.ground), Some(0xffff_ffff));

    // Studio Dark (deep -> #0F0F0F, lifted -> #1C1C1C, Night preset 950 -> #000000).
    let studio_dark = resolve_band_look(Some("studio"), Some("studio"), Some("dark"), Some("theme"), Some("theme"), Some("deep"), false);
    assert_eq!(studio_dark, BandLook { studio: true, non_classic: true, ground: Some(0xff0f_0f0f) });
    let studio_lifted = resolve_band_look(Some("studio"), Some("studio"), Some("dark"), Some("theme"), Some("theme"), Some("lifted"), false);
    assert_eq!(studio_lifted.ground, Some(0xff1c_1c1c));
    let studio_night = resolve_band_look(Some("studio"), Some("studio"), Some("dark"), Some("950"), Some("900"), None, false);
    assert_eq!(studio_night.ground, Some(0xff00_0000));

    // Elfenbein dark / Night, Paper, and Ash themes.
    let ivory_dark = resolve_band_look(Some("faceplate"), Some("ivory"), Some("dark"), Some("theme"), Some("theme"), None, false);
    assert_eq!(ivory_dark, BandLook { studio: false, non_classic: true, ground: Some(0xff1f_1d1c) });
    let ivory_night = resolve_band_look(Some("faceplate"), Some("ivory"), Some("light"), Some("950"), Some("900"), None, false);
    assert_eq!(ivory_night, BandLook { studio: false, non_classic: true, ground: Some(0xff13_1211) });
    let ash = resolve_band_look(None, Some("ash"), Some("light"), Some("theme"), Some("theme"), None, false);
    assert_eq!(ash, BandLook { studio: false, non_classic: true, ground: Some(0xffdd_dddb) });
    let paper = resolve_band_look(Some("faceplate"), Some("paper"), Some("light"), Some("theme"), Some("theme"), None, false);
    assert!(paper.non_classic && paper.ground.is_some());
}


#[test]
fn agent_unpair_requires_unlocked_foreground_settings() {
    use sysui::{Caller, may};
    let mut settings = Caller { settings: true, system: true, front: true, ..Default::default() };
    assert!(may("agent-unpair", None, &settings).is_ok());
    settings.front = false;
    assert!(may("agent-unpair", None, &settings).is_err());
    settings.front = true;
    settings.locked = true;
    assert!(may("agent-unpair", None, &settings).is_err());
    settings.locked = false;
    settings.covered = true;
    assert!(may("agent-unpair", None, &settings).is_err());
    for c in [Caller::default(), Caller { front: true, ..Default::default() }, Caller { system: true, ..Default::default() }, Caller { usb: true, ..Default::default() }] {
        assert!(may("agent-unpair", None, &c).is_err());
    }
    assert!(!sysui::agent_command_setting_allowed("forged:unpair"));
    assert!(sysui::agent_command_setting_allowed("home:talk"));
    assert!(sysui::agent_command_setting_allowed("settings:mute"));
}

#[test]
fn home_delete_requires_unlocked_foreground_home() {
    let home = Caller { home: true, system: true, front: true, ..Default::default() };
    assert!(may("uninstall", Some("notes"), &home).is_ok());
    for caller in [
        Caller { front: false, ..home },
        Caller { locked: true, ..home },
        Caller { covered: true, ..home },
    ] {
        assert!(may("uninstall", Some("notes"), &caller).is_err());
    }
    // The independent capability check still authorizes existing installers.
    assert!(may("uninstall", Some("notes"), &Caller { system: true, ..Default::default() }).is_ok());
}

/// USB access: Settings on screen asks for the question or turns it off, nobody else, and not
/// the cable in its name; anybody may know how it stands.
#[test]
fn usb_access_is_settings_to_ask_for() {
    let settings = Caller { front: true, system: true, settings: true, ..Caller::default() };
    for arg in ["on", "off", "anything"] {
        assert!(may("usb", Some(arg), &settings).is_ok());
        for c in [
            Caller { front: false, covered: true, ..settings },
            Caller { usb: true, ..settings },
            Caller { front: true, system: true, home: true, opener: true, ..Caller::default() },
            Caller { front: true, ..Caller::default() },
            Caller { usb: true, ..Caller::default() },
        ] {
            assert!(may("usb", Some(arg), &c).is_err());
            assert!(may("usb", None, &c).is_ok());
        }
    }
}

/// With USB access off, only a phone nobody has set up takes its two publishing keys.
#[test]
fn installs_over_the_cable_need_usb_access() {
    use sysui::{usb_install, UsbState};
    let fresh = UsbState { opened: true, ..UsbState::default() };
    for name in ["data/.publish-key", "data/.publish-code"] {
        assert!(usb_install(name, 0, 65, fresh) && usb_install(name, 65, 0, fresh));
        assert!(!usb_install(name, 0, 65, UsbState { key_there: true, ..fresh }));
        // the same key again, when the cable went before the phone's answer came
        let again = UsbState { key_there: true, same_key: true, ..fresh };
        assert!(usb_install(name, 0, 65, again) && !usb_install(name, 0, 64, again));
        assert!(!usb_install(name, 0, 65, UsbState { pin_set: true, ..again }));
        for s in [UsbState::default(), UsbState { pin_set: true, ..fresh }, UsbState { paired: true, ..fresh }] {
            assert!(!usb_install(name, 0, 65, s) && !usb_install(name, 65, 0, s));
        }
    }
    for name in ["notes", "bundle/notes", "data/notes", "data/.lock", "data/.publish-key\0x", ""] {
        assert!(!usb_install(name, 0, 65, fresh));
        assert!(usb_install(name, 0, 65, UsbState { on: true, ..UsbState::default() }));
    }
}

/// What an app's own page agrees to about the system, and how long the cable's last touch counts.
#[test]
fn the_cable_does_not_agree_to_an_install() {
    use sysui::{needs_a_hand, CableTouches, CABLE_TOUCH_NS};
    // Settings and Home both install an official update from one tap, keep the system being
    // tried and go back to the one before. (The Agent's systems wait for Display's own question.)
    for line in ["update hand", "update manifest", "update ask", "update ask try", "update keep", "update back"] {
        assert!(needs_a_hand(line, false) && !needs_a_hand(line, true), "{line}");
    }
    for line in ["meter allow", "meter revoke", "set agent.cmd home7:offer_accept", "set agent.cmd home7:offer_try"] {
        assert!(needs_a_hand(line, false) && needs_a_hand(line, true), "{line}");
    }
    // (back-apply only follows the person's yes to Display)
    for line in ["update info", "update answer", "update can-back", "update back-apply", "update", "set agent.cmd home7:talk", "set agent.cmd offer_accept", "set other x:offer_accept", "get agent.cmd", ""] {
        assert!(!needs_a_hand(line, false), "{line}");
    }
    let mut t = CableTouches::default();
    t.seen(0, 5);
    assert!(!t.recent(5));
    t.seen(2, 100);
    t.seen(2, 100 + CABLE_TOUCH_NS / 2);
    assert!(t.recent(100) && t.recent(99 + CABLE_TOUCH_NS) && !t.recent(100 + CABLE_TOUCH_NS));
    assert_eq!([100, 99 + CABLE_TOUCH_NS, 100 + CABLE_TOUCH_NS].map(|now| t.wait(now)), [60, 1, 0]);
    t.seen(0, 1000 + CABLE_TOUCH_NS); // another generation of the page
    assert!(t.recent(1000 + CABLE_TOUCH_NS));
}
