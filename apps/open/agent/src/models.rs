//! The Mac owns model selection. The phone displays authenticated snapshots.
use serde_json::{json, Value};
use std::time::{Duration, Instant};
use violet::faceplate as fp;

pub const IDS: [&str; 4] = ["local", "bro", "codex", "antigravity"];
pub const REQUIRED_IDS: [&str; 3] = ["local", "bro", "codex"];
pub fn label(id: &str) -> &'static str {
    match id {
        "local" => "Violet",
        "bro" => "Bro",
        "codex" => "ChatGPT",
        "antigravity" => "Antigravity",
        _ => "Model",
    }
}
#[derive(Clone)]
pub struct ModelOption {
    pub id: String,
    pub available: bool,
    pub reason: String,
}
pub struct ModelPicker {
    pub selected: Option<String>,
    pub options: Vec<ModelOption>,
    pub revision: String,
    sequence: u64,
    pub ready: bool,
    pub open: bool,
    pub error: String,
    pub pending: Option<(String, Instant)>,
    pub confirming: Option<String>,
    pub uncertain: bool,
}
impl ModelPicker {
    pub fn new() -> Self {
        Self {
            selected: None,
            options: Vec::new(),
            revision: String::new(),
            sequence: 0,
            ready: false,
            open: false,
            error: String::new(),
            pending: None,
            confirming: None,
            uncertain: false,
        }
    }
    pub fn disconnected(&mut self) {
        self.uncertain = self.pending.is_some() || self.uncertain;
        self.selected = None;
        self.options.clear();
        self.revision.clear();
        self.sequence = 0;
        self.ready = false;
        self.open = false;
        self.pending = None;
        self.confirming = None;
        self.error.clear();
    }
    pub fn pending(&self) -> bool {
        self.pending.is_some()
    }
    pub fn blocks_send(&self) -> bool {
        self.pending() || self.uncertain || self.confirming.is_some()
    }
    pub fn receive(&mut self, value: &Value) -> bool {
        if let Some(request) = value["request_id"].as_str() {
            if self.pending.as_ref().map(|(id, _)| id.as_str()) != Some(request) {
                return false;
            }
        }
        let Some(selected) = value["selected"].as_str().filter(|id| IDS.contains(id)) else {
            return false;
        };
        let Some(revision) = value["revision"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 256)
        else {
            return false;
        };
        let Some(options) = value["options"].as_array() else {
            return false;
        };
        let mut parsed = Vec::new();
        for id in IDS {
            let Some(option) = options.iter().find(|o| o["id"] == id) else {
                if REQUIRED_IDS.contains(&id) {
                    return false;
                }
                continue;
            };
            let Some(available) = option["available"].as_bool() else {
                return false;
            };
            parsed.push(ModelOption {
                id: id.into(),
                available,
                reason: option["reason"]
                    .as_str()
                    .unwrap_or("")
                    .chars()
                    .take(100)
                    .collect(),
            });
        }
        if !parsed.iter().any(|o| o.id == selected) {
            return false;
        }
        // Authenticated records can cross when the direct and relay paths
        // overlap. A late receipt may settle our request but cannot roll
        // selection back to an older snapshot.
        let sequence = value["sequence"].as_u64().unwrap_or(0);
        if self.sequence > 0 && sequence <= self.sequence {
            if value["request_id"].is_string() {
                self.pending = None;
                return true;
            }
            return false;
        }
        if self.revision != revision {
            self.confirming = None;
        }
        self.sequence = sequence;
        self.selected = Some(selected.into());
        self.revision = revision.into();
        self.options = parsed;
        self.ready = true;
        self.uncertain = false;
        if value["request_id"].is_string() {
            self.pending = None;
        }
        self.error = value["error"]
            .as_str()
            .unwrap_or("")
            .chars()
            .take(140)
            .collect();
        if !self.error.is_empty() {
            self.open = true;
        }
        true
    }
    pub fn choose(&mut self, id: &str, now: Instant) -> Result<Value, String> {
        if !self.ready {
            return Err("Connect your Mac to choose a model.".into());
        }
        if self.pending() {
            return Err("Waiting for your Mac to change models…".into());
        }
        let Some(option) = self.options.iter().find(|option| option.id == id) else {
            return Err("Unknown model.".into());
        };
        if !option.available {
            return Err(if option.reason.is_empty() {
                "This model is unavailable on your Mac.".into()
            } else {
                option.reason.clone()
            });
        }
        if self.selected.as_deref() == Some(id) {
            self.open = false;
            return Err(String::new());
        }
        let request = super::secure::hex(&super::secure::random::<16>());
        self.pending = Some((request.clone(), now));
        self.error.clear();
        self.open = false;
        Ok(json!({"t":"select_chat_model","id":id,"revision":self.revision,"request_id":request}))
    }
    pub fn timed_out(&mut self, now: Instant) -> bool {
        if self
            .pending
            .as_ref()
            .is_some_and(|(_, at)| now.saturating_duration_since(*at) >= Duration::from_secs(15))
        {
            self.pending = None;
            self.ready = false;
            self.uncertain = true;
            self.error = "Model change timed out. Reconnect your Mac.".into();
            return true;
        }
        false
    }
    pub fn draw(&self, cv: &mut violet::Canvas, f: &fp::Typography, tools_y: f32, studio: bool) {
        let (ink, dim, key) = if studio {
            (0xffececec, 0xff999999, 0xff2c2c2c)
        } else {
            let d = fp::look().opposite;
            (d.ink_1, d.ink_2, d.key_well)
        };
        let x = 144.;
        let width = if studio { 100. } else { 116. };
        fp::plate(cv, fp::bounds(x, tools_y + 3., width, 32.), key);
        let text = if self.pending() {
            "Changing…"
        } else {
            self.selected.as_deref().map(label).unwrap_or("Model")
        };
        f.label_mid(
            cv,
            fp::t().caption,
            &f.fit(fp::t().caption, text, width - 30.),
            x + 4.,
            x + width - 20.,
            tools_y + 10.,
            if self.ready { ink } else { dim },
        );
        fp::icon(cv, "chevron-down", x + width - 18., tools_y + 14., 10., dim);
        if !self.open {
            return;
        }
        let top = tools_y - 246.;
        fp::plate(cv, fp::bounds(20., top, 320., 236.), key);
        f.label(cv, fp::t().label, "Choose model", 32., top + 12., ink);
        if let Some(id) = &self.confirming {
            let title = format!("Use {}?", label(id));
            f.label(cv, fp::t().body, &title, 32., top + 52., ink);
            let explanation = match id.as_str() {
                "local" => "Answers come from Violet on your Mac.",
                "bro" => "Bro uses its own separate chat history.",
                "antigravity" => "This chat’s context is shared with Google Antigravity through your Mac.",
                _ => "This chat’s context is shared with ChatGPT through your Mac.",
            };
            let words = super::faceplate::model_words(f, explanation, 288.);
            for (i, line) in words.iter().enumerate() {
                f.label(
                    cv,
                    fp::t().caption,
                    line,
                    32.,
                    top + 92. + i as f32 * 20.,
                    dim,
                );
            }
            f.label(cv, fp::t().label, "Cancel", 44., top + 188., ink);
            f.label(
                cv,
                fp::t().label,
                &format!("Use {}", label(id)),
                192.,
                top + 188.,
                ink,
            );
            return;
        }
        for (i, id) in IDS.iter().enumerate() {
            let y = top + 44. + i as f32 * 42.;
            let option = self.options.iter().find(|option| option.id == *id);
            let available = self.ready && option.is_some_and(|option| option.available);
            let title = label(id);
            if self.selected.as_deref() == Some(*id) {
                fp::icon(cv, "check", 312., y + 4., 12., ink);
            }
            f.label(
                cv,
                fp::t().body,
                title,
                32.,
                y,
                if available { ink } else { dim },
            );
            let reason = if !self.ready {
                ""
            } else {
                option
                    .filter(|o| !o.available)
                    .map(|o| {
                        if o.reason.is_empty() {
                            "Unavailable on your Mac"
                        } else {
                            o.reason.as_str()
                        }
                    })
                    .unwrap_or("")
            };
            if !reason.is_empty() {
                f.label(
                    cv,
                    fp::t().caption,
                    &f.fit(fp::t().caption, reason, 292.),
                    32.,
                    y + 21.,
                    dim,
                );
            }
        }
        let status = if self.pending() {
            "Waiting for your Mac…"
        } else if !self.ready && self.error.is_empty() {
            "Connect your Mac to choose a model."
        } else if self
            .options
            .iter()
            .any(|o| !o.available && o.reason == self.error)
        {
            ""
        } else {
            &self.error
        };
        if !status.is_empty() {
            f.label(
                cv,
                fp::t().caption,
                &f.fit(fp::t().caption, status, 292.),
                32.,
                top + 212.,
                dim,
            );
        }
    }
}
impl super::Agent {
    pub(crate) fn receive_chat_models(&mut self, value: &Value) {
        if self.session.is_some() && self.models.receive(value) {
            // Picker failures belong to the open picker. Copying them into
            // the composer would hide a send error and survive dismissal.
            self.clear_model_wait_notice();
            self.dirty = true;
        }
    }
    fn clear_model_wait_notice(&mut self) {
        if matches!(
            self.composer.message.as_str(),
            "Model change timed out. Reconnect your Mac." | "Wait for the model change to finish."
        ) {
            self.composer.message.clear();
        }
    }
    pub(crate) fn invalidate_chat_models(&mut self) {
        self.clear_model_wait_notice();
        self.models.disconnected();
    }
    fn show_picker_error(&mut self, message: &str) {
        self.models.open = true;
        self.models.error = message.into();
    }
    pub(crate) fn poll_chat_models(&mut self, now: Instant) {
        if self.models.timed_out(now) {
            self.composer.message = self.models.error.clone();
            if self.session.is_some() {
                self.send_json_sure(json!({"t":"chat_models"}));
            }
            self.dirty = true;
        }
    }
    fn submit_model_choice(&mut self, id: &str) {
        if !self.chat.pending.is_empty() {
            self.show_picker_error("Wait for your messages to send.");
            return;
        }
        if self.session.is_none() {
            self.show_picker_error("Connect your Mac to choose a model.");
            return;
        }
        match self.models.choose(id, Instant::now()) {
            Ok(request) => {
                self.send_json_sure(request);
            }
            Err(error) => {
                if !error.is_empty() {
                    self.show_picker_error(&error);
                }
            }
        }
    }
    pub(crate) fn model_tap(&mut self, x: f32, y: f32, tools_y: f32, studio: bool) -> bool {
        if self.models.open {
            let top = tools_y - 246.;
            if let Some(id) = self.models.confirming.clone() {
                if (top + 168. ..top + 228.).contains(&y) && (20. ..340.).contains(&x) {
                    self.models.confirming = None;
                    self.models.open = false;
                    if x >= 180. {
                        self.submit_model_choice(&id);
                    }
                } else if !(20. ..340.).contains(&x) || !(top..top + 236.).contains(&y) {
                    self.models.confirming = None;
                    self.models.open = false;
                }
                self.dirty = true;
                return true;
            }
            self.models.open = false;
            self.models.error.clear();
            if (20. ..340.).contains(&x) && (top + 44. ..top + 212.).contains(&y) {
                let index = ((y - top - 44.) / 42.) as usize;
                if let Some(id) = IDS.get(index) {
                    if !self.chat.pending.is_empty() {
                        self.show_picker_error("Wait for your messages to send.");
                    } else if self.session.is_none() || !self.models.ready {
                        self.show_picker_error("Connect your Mac to choose a model.");
                    } else if self.models.pending() {
                        self.models.open = true;
                    } else if let Some(option) =
                        self.models.options.iter().find(|option| option.id == *id)
                    {
                        if !option.available {
                            self.models.error.clear();
                            self.models.open = true;
                        } else if self.models.selected.as_deref() != Some(*id) {
                            self.models.confirming = Some((*id).into());
                            self.models.open = true;
                        }
                    }
                }
            }
            self.dirty = true;
            return true;
        }
        let width = if studio { 100. } else { 116. };
        if (144. ..144. + width).contains(&x) && (tools_y..tools_y + 38.).contains(&y) {
            self.models.open = true;
            self.composer.attachment_menu = false;
            self.dirty = true;
            fp::feel::haptic("press");
            return true;
        }
        false
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn state() -> Value {
        json!({"t":"chat_models","selected":"local","revision":"r1","options":[{"id":"local","available":true},{"id":"bro","available":false,"reason":"Sign in on Mac"},{"id":"codex","available":true},{"id":"antigravity","available":true}]})
    }
    #[test]
    fn antigravity_can_be_chosen_and_acknowledged() {
        let mut picker = ModelPicker::new();
        assert!(picker.receive(&state()));
        let request = picker.choose("antigravity", Instant::now()).unwrap();
        assert_eq!(request["id"], "antigravity");
        let mut ack = state();
        ack["selected"] = json!("antigravity");
        ack["request_id"] = request["request_id"].clone();
        ack["revision"] = json!("r2");
        assert!(picker.receive(&ack));
        assert_eq!(picker.selected.as_deref(), Some("antigravity"));
        assert!(!picker.pending());
    }
    #[test]
    fn mac_ack_owns_selection_and_unavailable_choice_explains_why() {
        let mut picker = ModelPicker::new();
        assert!(picker.receive(&state()));
        assert_eq!(
            picker.choose("bro", Instant::now()).unwrap_err(),
            "Sign in on Mac"
        );
        let request = picker.choose("codex", Instant::now()).unwrap();
        assert_eq!(picker.selected.as_deref(), Some("local"));
        assert!(picker.pending());
        let mut ack = state();
        ack["selected"] = json!("codex");
        ack["request_id"] = request["request_id"].clone();
        ack["revision"] = json!("r2");
        assert!(picker.receive(&ack));
        assert_eq!(picker.selected.as_deref(), Some("codex"));
        assert!(!picker.pending());
    }
    #[test]
    fn late_ack_does_not_overwrite_a_newer_mac_choice() {
        let mut p = ModelPicker::new();
        let mut v = state();
        v["sequence"] = json!(1);
        assert!(p.receive(&v));
        let request = p.choose("codex", Instant::now()).unwrap();
        v["revision"] = json!("new");
        v["sequence"] = json!(3);
        assert!(p.receive(&v));
        v["revision"] = json!("old");
        v["sequence"] = json!(2);
        v["selected"] = json!("codex");
        assert!(!p.receive(&v));
        v["request_id"] = request["request_id"].clone();
        assert!(p.receive(&v));
        assert!(!p.pending());
        assert_eq!(p.selected.as_deref(), Some("local"));
        assert_eq!(p.revision, "new");
        p.disconnected();
        v.as_object_mut().unwrap().remove("request_id");
        assert!(p.receive(&v));
        assert_eq!(p.selected.as_deref(), Some("codex"));
    }
    #[test]
    fn reconnect_and_timeout_reject_old_ack_and_prevent_offline_change() {
        let mut picker = ModelPicker::new();
        picker.receive(&state());
        let now = Instant::now();
        let request = picker.choose("codex", now).unwrap();
        assert!(picker.timed_out(now + Duration::from_secs(16)));
        assert!(!picker.ready);
        let mut ack = state();
        ack["request_id"] = request["request_id"].clone();
        assert!(!picker.receive(&ack));
        picker.disconnected();
        assert!(picker.selected.is_none());
        assert!(picker.choose("local", now).is_err());
        assert!(!picker.receive(&ack));
    }
}
