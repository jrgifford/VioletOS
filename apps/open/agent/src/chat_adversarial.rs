//! Independent send regressions for lifecycle and hostile delivery ordering.
use super::*;

#[test]
fn emoji_search_return_does_not_submit_the_composer() {
    use violet::keyboard::{Key, Page, TOP};
    use violet::device::{TOUCH_DOWN, TOUCH_UP};
    let mut a = test_agent();
    a.composer.typing = true;
    a.composer.draft = "draft".into();
    assert!(a.composer.keys.press(Key::Page(Page::Emoji), &mut a.composer.draft, 1024));
    a.composer.keys.touch(TOUCH_DOWN, 60, TOP + 40, "draft");
    a.composer.keys.touch(TOUCH_UP, 60, TOP + 40, "draft");
    a.typed_key(Key::Typed('h'));
    a.typed_key(Key::Go);
    assert_eq!(a.composer.draft, "draft");
    assert!(a.chat.pending.is_empty());
}

#[test]
fn error_after_acceptance_remains_visible_and_survives_restart() {
    let _look = faceplate::classic();
    let mut a = test_agent();
    let path = std::env::temp_dir().join(format!("agent-chat-adversarial-{}", secure::hex(&secure::random::<16>())));
    a.chat.path = Some(path.to_string_lossy().into());
    let turn = a.chat.enqueue("private harmless test".into()).unwrap();
    a.lines.push((true, "private harmless test".into()));
    let scope = a.chat.conversation.clone();
    a.receive_typed_status(&json!({"conversation_id":scope,"message_id":turn,"status":"accepted"}));
    assert!(a.chat.pending.is_empty());
    assert_eq!(a.chat.known_ids(), vec![turn.clone()]);
    a.activity = Activity::Thinking;
    a.partial = Some("unfinished".into());
    a.receive_typed_status(&json!({"conversation_id":scope,"message_id":turn,"status":"error","error":"The Mac restarted before this reply finished."}));
    assert!(a.composer.message.contains("Mac restarted"), "an accepted turn can still fail later");
    let pairing = a.saved.screenshot_pairing().unwrap_or_default();
    let (chat, lines) = chat::Chat::load(path.to_str().unwrap(), &pairing);
    assert!(chat.error.contains("Mac restarted"));
    assert_eq!(lines, a.lines);
    assert!(a.activity == Activity::Listening && a.partial.is_none());
    assert!(chat.known_ids().is_empty());
    a.chat.error.clear();
    a.receive_typed_status(&json!({"conversation_id":scope,"message_id":turn,"status":"error","error":"stale"}));
    a.on_json(json!({"t":"transcript","conversation_id":scope,"message_id":turn,"who":"agent","text":"stale answer","final":true}));
    assert!(a.chat.error.is_empty());
    assert_eq!(lines, a.lines);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn wrong_scope_receipts_and_transcripts_cannot_change_current_turn() {
    let _look = faceplate::classic();
    let mut a = test_agent();
    a.typed_status_supported = true;
    let turn = a.chat.enqueue("current text".into()).unwrap();
    a.lines.push((true, "current text".into()));
    a.receive_typed_status(&json!({"conversation_id":"old_scope","message_id":turn,"status":"error","error":"old failure"}));
    a.on_json(json!({"t":"transcript","conversation_id":"old_scope","message_id":turn,"who":"agent","text":"old private reply","final":true}));
    assert_eq!(a.chat.pending.len(), 1);
    assert!(a.chat.error.is_empty());
    assert_eq!(a.lines, vec![(true, "current text".into())]);
    a.on_json(json!({"t":"transcript","message_id":turn,"who":"agent","text":"missing scope reply","final":true}));
    assert_eq!(a.lines.len(), 1, "new protocol messages require matching conversation");
}

#[test]
fn reordered_duplicate_transcripts_do_not_duplicate_local_echo_or_reply() {
    let _look = faceplate::classic();
    let mut a = test_agent();
    a.typed_status_supported = true;
    let scope = a.chat.conversation.clone();
    let turn = a.chat.enqueue("echo once".into()).unwrap();
    a.lines.push((true, "echo once".into()));
    for _ in 0..2 {
        a.on_json(json!({"t":"transcript","conversation_id":scope,"message_id":turn,"who":"user","text":"echo once","final":true}));
    }
    a.on_json(json!({"t":"transcript","conversation_id":scope,"message_id":turn,"who":"agent","text":"reply partial","final":false}));
    assert_eq!(a.partial.as_deref(), Some("reply partial"));
    for _ in 0..2 {
        a.on_json(json!({"t":"transcript","conversation_id":scope,"message_id":turn,"who":"agent","text":"reply final","final":true}));
    }
    a.on_json(json!({"t":"transcript","conversation_id":scope,"message_id":turn,"who":"agent","text":"stale partial","final":false}));
    assert_eq!(a.lines, vec![(true, "echo once".into()), (false, "reply final".into())]);
    a.receive_typed_status(&json!({"conversation_id":scope,"message_id":turn,"status":"accepted"}));
    assert!(a.chat.known_ids().is_empty());
    assert!(a.partial.is_none(), "late partial must not resurrect a finished reply");
}

#[test]
fn failed_send_save_preserves_full_history_and_exact_draft() {
    let _look = faceplate::classic();
    let mut a = test_agent();
    let root = std::env::temp_dir().join(format!("agent-chat-blocked-{}", secure::hex(&secure::random::<16>())));
    std::fs::write(&root, b"parent is a file").unwrap();
    a.chat.path = Some(root.join("chat.json").to_string_lossy().into());
    a.lines = (0..12).map(|n| (n % 2 == 0, format!("prior line {n}"))).collect();
    let history = a.lines.clone();
    a.composer.draft = "  keep exact unsent draft  ".into();
    a.composer.typing = true;
    a.typed_key(violet::keyboard::Key::Go);
    assert_eq!(a.lines, history, "failed persistence must keep the oldest line too");
    assert_eq!(a.composer.draft, "  keep exact unsent draft  ");
    assert!(a.chat.pending.is_empty());
    assert!(a.composer.message.contains("Could not save"));
    std::fs::remove_file(root).unwrap();
}

#[test]
fn pending_capacity_refusal_keeps_earlier_ids_and_words() {
    let mut chat = chat::Chat::new();
    let mut ids = Vec::new();
    for n in 0..32 { ids.push(chat.enqueue(format!("message {n}")).unwrap()); }
    assert!(chat.enqueue("overflow".into()).is_err());
    assert_eq!(chat.pending.len(), 32);
    for (n, turn) in chat.pending.iter().enumerate() {
        assert_eq!(turn.id, ids[n]);
        assert_eq!(turn.text, format!("message {n}"));
    }
    chat.reset();
    assert!(chat.pending.is_empty());
    assert!(chat.reset_pending);
    assert!(!chat.seen(&ids[0], true));
}

#[test]
fn mac_reset_clears_current_chat_and_late_retired_reset_cannot_reopen_it() {
    let _look = faceplate::classic();
    let mut a = test_agent();
    let old = a.chat.conversation.clone();
    let new = secure::hex(&secure::random::<16>());
    a.chat.enqueue("prior queued text".into()).unwrap();
    a.lines.push((true, "prior queued text".into()));
    a.partial = Some("prior partial".into());
    a.composer.draft = "prior draft".into();
    a.receive_new_conversation(&json!({"conversation_id":new}));
    assert_eq!(a.chat.conversation, new);
    assert!(a.chat.pending.is_empty() && a.lines.is_empty());
    assert!(a.partial.is_none() && a.composer.draft.is_empty());
    a.receive_new_conversation(&json!({"conversation_id":old}));
    assert_eq!(a.chat.conversation, new, "a delayed duplicate reset cannot reopen a retired conversation");
}

#[test]
fn failed_mac_reset_save_keeps_old_scope_pending_and_draft() {
    let _look = faceplate::classic();
    let mut a = test_agent();
    let blocker = std::env::temp_dir().join(format!("agent-reset-blocked-{}", secure::hex(&secure::random::<16>())));
    std::fs::write(&blocker, b"parent is a file").unwrap();
    a.chat.path = Some(blocker.join("chat.json").to_string_lossy().into());
    let old = a.chat.conversation.clone();
    a.chat.enqueue("preserve pending".into()).unwrap();
    a.lines.push((true, "preserve pending".into()));
    a.composer.draft = "preserve draft".into();
    let new = secure::hex(&secure::random::<16>());
    a.receive_new_conversation(&json!({"conversation_id":new}));
    assert_eq!(a.chat.conversation, old);
    assert_eq!(a.chat.pending.len(), 1);
    assert_eq!(a.lines, vec![(true, "preserve pending".into())]);
    assert_eq!(a.composer.draft, "preserve draft");
    assert!(a.composer.message.contains("Could not save"));
    std::fs::remove_file(blocker).unwrap();
}

#[test]
fn retired_chat_reset_is_rejected_after_phone_restart() {
    let _look = faceplate::classic();
    let mut a = test_agent();
    let path = std::env::temp_dir().join(format!("agent-retired-chat-{}", secure::hex(&secure::random::<16>())));
    a.chat.path = Some(path.to_string_lossy().into());
    let old = a.chat.conversation.clone();
    let current = secure::hex(&secure::random::<16>());
    a.receive_new_conversation(&json!({"conversation_id":current}));
    let pairing = a.saved.screenshot_pairing().unwrap_or_default();
    let (restored, lines) = chat::Chat::load(path.to_str().unwrap(), &pairing);
    let mut restarted = test_agent();
    restarted.chat = restored;
    restarted.lines = lines;
    restarted.receive_new_conversation(&json!({"conversation_id":old}));
    assert_eq!(restarted.chat.conversation, current);
    std::fs::remove_file(path).unwrap();
}

fn picker_snapshot(selected: &str, revision: &str) -> Value {
    json!({"t":"chat_models","selected":selected,"revision":revision,"options":[
        {"id":"local","label":"Violet","available":true,"reason":""},
        {"id":"bro","label":"Bro","available":false,"reason":"Connect Bro on your Mac."},
        {"id":"codex","label":"ChatGPT","available":true,"reason":""},
        {"id":"antigravity","label":"Antigravity","available":true,"reason":""}
    ]})
}

#[test]
fn picker_authoritative_snapshot_and_correlated_response_preserve_selection() {
    let mut picker = models::ModelPicker::new();
    let now = Instant::now();
    assert!(picker.choose("codex", now).is_err());
    assert!(picker.receive(&picker_snapshot("local", "revision-1")));
    let request = picker.choose("codex", now).unwrap();
    assert_eq!(request["revision"], "revision-1");
    assert_eq!(request["id"], "codex");
    assert_eq!(request["request_id"].as_str().unwrap().len(), 32);
    assert_eq!(picker.selected.as_deref(), Some("local"), "selection changes only after Mac reply");
    assert!(picker.choose("local", now).is_err(), "in-flight request cannot be replaced by another tap");
    let mut stale = picker_snapshot("bro", "revision-stale");
    stale["request_id"] = json!("00000000000000000000000000000000");
    assert!(!picker.receive(&stale));
    assert!(picker.pending());
    assert_eq!(picker.selected.as_deref(), Some("local"));
    let mut ack = picker_snapshot("codex", "revision-2");
    ack["request_id"] = request["request_id"].clone();
    assert!(picker.receive(&ack));
    assert!(!picker.pending());
    assert_eq!(picker.selected.as_deref(), Some("codex"));
    assert!(!picker.receive(&ack), "a repeated correlated response cannot reapply completed request");
    assert!(picker.receive(&picker_snapshot("local", "revision-3")), "Mac-side change synchronizes with no phone request");
    assert_eq!(picker.selected.as_deref(), Some("local"));
}

#[test]
fn picker_unavailable_unknown_and_malformed_snapshot_cannot_change_good_state() {
    let mut picker = models::ModelPicker::new();
    let now = Instant::now();
    assert!(picker.receive(&picker_snapshot("local", "good-revision")));
    assert!(picker.choose("bro", now).unwrap_err().contains("Connect Bro"));
    assert!(picker.choose("unknown", now).is_err());
    assert!(!picker.pending());
    for malformed in [
        picker_snapshot("unknown", "next"),
        picker_snapshot("codex", ""),
        json!({"selected":"codex","revision":"next","options":[]}),
        json!({"selected":"codex","revision":"next","options":[{"id":"local","available":"yes"}]}),
    ] {
        assert!(!picker.receive(&malformed));
        assert_eq!(picker.selected.as_deref(), Some("local"));
        assert_eq!(picker.revision, "good-revision");
    }
    let request = picker.choose("codex", now).unwrap();
    let mut refused = picker_snapshot("local", "new-revision");
    refused["request_id"] = request["request_id"].clone();
    refused["error"] = json!("Wait for the current reply to finish.");
    assert!(picker.receive(&refused));
    assert!(!picker.pending());
    assert_eq!(picker.selected.as_deref(), Some("local"));
    assert!(picker.error.contains("current reply"));
}

#[test]
fn picker_disconnect_and_timeout_fence_pre_reconnect_reply() {
    let mut picker = models::ModelPicker::new();
    let now = Instant::now();
    assert!(picker.receive(&picker_snapshot("local", "before-reconnect")));
    let old = picker.choose("codex", now).unwrap();
    let mut late = picker_snapshot("codex", "obsolete-revision");
    late["request_id"] = old["request_id"].clone();
    assert!(!picker.timed_out(now + Duration::from_secs(14)));
    assert!(picker.timed_out(now + Duration::from_secs(16)));
    assert!(!picker.ready);
    assert!(!picker.receive(&late));
    picker.disconnected();
    assert!(picker.selected.is_none());
    assert!(picker.choose("codex", now).is_err());
    assert!(picker.receive(&picker_snapshot("local", "after-reconnect")));
    let fresh = picker.choose("codex", now).unwrap();
    assert_ne!(old["request_id"], fresh["request_id"]);
    assert!(!picker.receive(&late));
    assert_eq!(picker.revision, "after-reconnect");
    assert!(picker.pending());
}

#[test]
fn unauthenticated_model_snapshot_and_offline_picker_keep_exact_draft() {
    let _look = faceplate::classic();
    let mut a = test_agent();
    a.composer.draft = "  preserve my unfinished words  ".into();
    a.composer.typing = true;
    a.lines = vec![(true, "existing conversation".into())];
    a.receive_chat_models(&picker_snapshot("codex", "unauthenticated"));
    assert!(a.models.selected.is_none(), "a session is required for a model snapshot");
    assert!(a.model_tap(160., 610., 600., false));
    assert!(a.models.open);
    assert!(a.model_tap(80., 480., 600., false));
    assert_eq!(a.composer.draft, "  preserve my unfinished words  ");
    assert_eq!(a.lines, vec![(true, "existing conversation".into())]);
    assert!(a.composer.typing);
    assert!(a.chat.pending.is_empty());
    assert!(!a.models.pending());
}

fn authenticated_picker_agent() -> Agent {
    let mut a = test_agent();
    let phone = secure::Identity::from_seed([31; 32]);
    let mac = secure::Identity::from_seed([32; 32]);
    let (pk, mk) = (phone.public(), mac.public());
    let room = secure::session_room(&pk, &mk);
    let offer = secure::offer(&phone, secure::PHONE, secure::SESSION, &room, None);
    let phone_hello = secure::parse_hello(&offer.message, &room).unwrap();
    let answer = secure::answer(&mac, secure::MAC, secure::SESSION, &room, None, &phone_hello.x);
    let mac_hello = secure::parse_hello(&answer.message, &room).unwrap();
    a.session = Some(secure::complete(offer, &mac_hello, secure::PHONE, &room, &pk, &mk).unwrap());
    a.receive_chat_models(&picker_snapshot("local", "current"));
    a
}

#[test]
fn picker_confirmation_cancel_and_send_block_preserve_exact_connected_draft() {
    let _look = faceplate::classic();
    let mut a = authenticated_picker_agent();
    a.composer.draft = "  unfinished draft for selected model  ".into();
    a.composer.typing = true;
    a.composer.message = "An unrelated send failure".into();
    a.receive_chat_models(&picker_snapshot("local", "updated-options"));
    assert_eq!(a.composer.message, "An unrelated send failure");
    assert!(a.model_tap(160., 610., 600., false));
    assert!(a.model_tap(80., 510., 600., false));
    assert_eq!(a.models.confirming.as_deref(), Some("codex"));
    assert!(!a.models.pending(), "opening confirmation cannot send a model change");
    assert!(a.model_tap(70., 550., 600., false));
    assert!(a.models.confirming.is_none());
    assert_eq!(a.models.selected.as_deref(), Some("local"));
    assert!(!a.models.pending());
    a.model_tap(160., 610., 600., false);
    a.model_tap(80., 510., 600., false);
    a.model_tap(240., 550., 600., false);
    assert!(a.models.pending());
    a.typed_key(violet::keyboard::Key::Go);
    assert_eq!(a.composer.draft, "  unfinished draft for selected model  ");
    assert!(a.chat.pending.is_empty(), "draft cannot queue while model choice is unresolved");
    let request = a.models.pending.as_ref().unwrap().0.clone();
    let mut ack = picker_snapshot("codex", "confirmed");
    ack["request_id"] = json!(request);
    a.receive_chat_models(&ack);
    assert!(!a.models.pending());
    assert_eq!(a.models.selected.as_deref(), Some("codex"));
    assert_eq!(a.composer.draft, "  unfinished draft for selected model  ");
}

#[test]
fn picker_timeout_cannot_be_bypassed_by_disconnect_before_snapshot() {
    let mut picker = models::ModelPicker::new();
    let now = Instant::now();
    picker.receive(&picker_snapshot("local", "before"));
    picker.choose("codex", now).unwrap();
    assert!(picker.timed_out(now + Duration::from_secs(16)));
    assert!(picker.blocks_send());
    picker.disconnected();
    assert!(picker.blocks_send(), "disconnect cannot resolve unknown applied model choice");
    assert!(picker.receive(&picker_snapshot("codex", "after")));
    assert!(!picker.blocks_send());
    picker.choose("local", now).unwrap();
    picker.disconnected();
    assert!(picker.blocks_send(), "disconnect during in-flight choice must await new authoritative state too");
    assert!(picker.receive(&picker_snapshot("local", "confirmed-after-reconnect")));
    assert!(!picker.blocks_send());
}

#[test]
fn dismissed_model_error_does_not_linger_in_the_composer() {
    let _look = faceplate::classic();
    let mut a = authenticated_picker_agent();
    a.composer.message = "An unrelated send failure".into();
    let request = a.models.choose("codex", Instant::now()).unwrap();
    let mut rejected = picker_snapshot("local", "current");
    rejected["request_id"] = request["request_id"].clone();
    rejected["error"] = json!("Wait for the reply.");
    a.receive_chat_models(&rejected);
    assert!(a.models.open);
    assert_eq!(a.models.error, "Wait for the reply.");
    assert!(a.model_tap(12., 180., 600., false));
    assert!(!a.models.open);
    assert!(a.models.error.is_empty());
    a.receive_chat_models(&picker_snapshot("codex", "newer"));
    assert_eq!(a.composer.message, "An unrelated send failure");
}
