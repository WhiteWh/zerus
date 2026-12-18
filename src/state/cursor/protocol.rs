//! ACP v1 state machine. Native IDs and JSON-RPC ID types are never conflated.
use serde_json::{json, Value};
use std::collections::BTreeMap;

pub(super) const MAX_FRAME: usize = 1024 * 1024;
pub(super) const MAX_REPLY: usize = 128 * 1024;
pub(in crate::state) const SOURCE: &str = "cursor_acp";
pub(super) type Result<T> = std::result::Result<T, String>;

const GROK_ASK: &str = "_x.ai/ask_user_question";

fn cursor_question(method: &Value) -> bool {
    matches!(
        method.as_str(),
        Some("cursor/ask_question" | "_cursor/ask_question")
    )
}

pub(super) fn question_method(method: &Value) -> bool {
    method == GROK_ASK || cursor_question(method)
}

pub(super) fn cancel_question(frame: &Value) -> Value {
    let result = if cursor_question(&frame["method"]) {
        json!({"outcome":{"outcome":"cancelled"}})
    } else {
        json!({"outcome":"cancelled"})
    };
    json!({"jsonrpc":"2.0","id":frame["id"],"result":result})
}

// Cursor identifies choices by opaque IDs. Retain them only on the exact
// native card. The UI edits local IDs and cannot supply a new native value.
fn cursor_items(items: &Value) -> Result<Value> {
    let items = items
        .as_array()
        .filter(|a| (1..=4).contains(&a.len()))
        .ok_or("Invalid Cursor questions")?;
    let mut seen = std::collections::BTreeSet::new();
    let mut questions = Vec::new();
    for (i, q) in items.iter().enumerate() {
        let id = q["id"]
            .as_str()
            .filter(|s| token(s) && seen.insert(*s))
            .ok_or("Invalid Cursor question ID")?;
        let prompt = q["prompt"]
            .as_str()
            .filter(|s| !s.trim().is_empty() && s.len() <= 8192)
            .ok_or("Missing Cursor question")?;
        let choices = q["options"]
            .as_array()
            .filter(|a| (1..=16).contains(&a.len()))
            .ok_or("Invalid Cursor choices")?;
        let mut ids = std::collections::BTreeSet::new();
        let mut options = Vec::new();
        for (j, choice) in choices.iter().enumerate() {
            let native = choice["id"]
                .as_str()
                .filter(|s| token(s) && ids.insert(*s))
                .ok_or("Invalid Cursor choice ID")?;
            let label = choice["label"]
                .as_str()
                .filter(|s| !s.trim().is_empty() && s.len() <= 1024)
                .ok_or("Missing Cursor choice")?;
            options.push(json!({"id":format!("opt_{i}_{j}"),"native_id":native,"label":label}));
        }
        questions.push(
            json!({"id":format!("q_{i}"),"native_id":id,"header":"Cursor","question":prompt,
            "multi_select":q["allowMultiple"] == true,"allow_other":false,"options":options}),
        );
    }
    Ok(json!(questions))
}

pub(super) struct Protocol {
    pub session: String,
    pub capabilities: Value,
    pub models: Value,
    pub busy: bool,
    cancelling: bool,
    pub reply: String,
    pub pending: BTreeMap<String, Value>,
    pub tools: BTreeMap<String, Value>,
    next: u64,
    pub turn: Option<Value>,
}

impl Protocol {
    pub fn new() -> Self {
        Self {
            session: String::new(),
            capabilities: Value::Null,
            models: Value::Null,
            busy: false,
            cancelling: false,
            reply: String::new(),
            pending: BTreeMap::new(),
            tools: BTreeMap::new(),
            next: 0,
            turn: None,
        }
    }
    pub fn request(&mut self, method: &str, params: Value) -> Value {
        self.next += 1;
        json!({"jsonrpc":"2.0","id":format!("zerus-{}", self.next),"method":method,"params":params})
    }
    pub fn initialize(&mut self) -> Value {
        self.request(
            "initialize",
            json!({"protocolVersion":1,"clientCapabilities":{},
            "clientInfo":{"name":"zerus","version":env!("CARGO_PKG_VERSION")}}),
        )
    }
    pub fn initialized(&mut self, result: &Value) -> Result<()> {
        if result["protocolVersion"] != 1 {
            return Err("Unsupported ACP protocol version; use Terminal".into());
        }
        self.capabilities = result["agentCapabilities"].clone();
        self.models = model_state(&result["_meta"]["modelState"]);
        Ok(())
    }
    pub fn open(&mut self, cwd: &str, resume: &str) -> Result<Value> {
        if resume.is_empty() {
            Ok(self.request("session/new", json!({"cwd":cwd,"mcpServers":[]})))
        } else {
            if self.capabilities["loadSession"] != true {
                return Err(
                    "This CLI cannot load sessions over ACP. Resume the exact session in Terminal."
                        .into(),
                );
            }
            if !token(resume) {
                return Err("Invalid native Cursor session identity".into());
            }
            self.session = resume.into();
            Ok(self.request(
                "session/load",
                json!({"cwd":cwd,"sessionId":resume,"mcpServers":[]}),
            ))
        }
    }
    pub fn opened(&mut self, result: &Value) -> Result<()> {
        if self.session.is_empty() {
            let id = result["sessionId"]
                .as_str()
                .filter(|s| token(s))
                .ok_or("Missing native Cursor session identity")?;
            self.session = id.into();
        } else if result
            .get("sessionId")
            .is_some_and(|id| id != &self.session)
        {
            return Err("Cursor resumed a different conversation".into());
        }
        if result["models"].is_object() {
            self.models = model_state(&result["models"]);
        }
        self.config_models(&result["configOptions"]);
        Ok(())
    }
    // Current ACP peers can advertise a select option instead of legacy
    // session models. Keep only the public model names and opaque IDs.
    fn config_models(&mut self, options: &Value) {
        let Some(option) = options
            .as_array()
            .into_iter()
            .flatten()
            .take(64)
            .find(|o| o["category"] == "model" && o["type"] == "select")
        else {
            return;
        };
        let models = option["options"]
            .as_array()
            .into_iter()
            .flatten()
            .take(128)
            .map(|o| json!({"modelId":o["value"],"name":o["name"]}))
            .collect::<Vec<_>>();
        self.models = model_state(
            &json!({"currentModelId":option["currentValue"], "availableModels":models}),
        );
    }
    pub fn prompt(&mut self, text: &str) -> Result<Value> {
        if self.busy || !self.pending.is_empty() || self.session.is_empty() {
            return Err("Cursor is busy or waiting for an answer".into());
        }
        if text.trim().is_empty() || text.len() > 64 * 1024 || text.trim_start().starts_with('/') {
            return Err(
                "Use Terminal for native commands; message must contain 1–65536 bytes".into(),
            );
        }
        self.busy = true;
        self.reply.clear();
        self.tools.clear();
        let frame = self.request(
            "session/prompt",
            json!({"sessionId":self.session,"prompt":[{"type":"text","text":text}]}),
        );
        self.turn = Some(frame["id"].clone());
        Ok(frame)
    }
    pub fn cancel(&mut self) -> Result<Value> {
        if !self.busy || self.cancelling {
            return Err("There is no active Cursor turn to cancel".into());
        }
        // Keep the turn busy until its reply arrives, but retire all authority
        // to answer this turn, including requests already in the read queue.
        self.cancelling = true;
        self.pending.clear();
        Ok(json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":self.session}}))
    }
    pub fn finish(&mut self, frame: &Value) -> Option<Value> {
        if frame.get("method").is_some()
            || self.turn.as_ref() != frame.get("id")
            || self.turn.is_none()
        {
            return None;
        }
        self.busy = false;
        self.cancelling = false;
        self.turn = None;
        self.pending.clear();
        let reason = frame["result"]["stopReason"].as_str();
        Some(if frame.get("error").is_some() || reason.is_none() {
            json!({"hook_event_name":"StopFailure","error_message":"Cursor turn failed. Check Terminal for the native error.","last_assistant_message":self.reply})
        } else if reason == Some("cancelled") {
            json!({"hook_event_name":"Interrupt","last_assistant_message":self.reply})
        } else {
            json!({"hook_event_name":"Stop","last_assistant_message":self.reply})
        })
    }
    pub fn permission(&mut self, frame: &Value, run: &str, conversation: &str) -> Result<Value> {
        let params = &frame["params"];
        if params.to_string().len() > 32 * 1024 {
            return Err("Cursor interaction is too large for Activity. Use Terminal.".into());
        }
        if !self.busy
            || self.cancelling
            || params["sessionId"] != self.session
            || !params["toolCall"]["toolCallId"].as_str().is_some_and(token)
            || frame["method"] != "session/request_permission"
        {
            return Err("Permission request does not belong to the active Cursor turn".into());
        }
        let id = &frame["id"];
        if !(id.is_string() || id.is_i64()) || id.to_string().len() > 256 {
            return Err("Invalid permission RPC identity".into());
        }
        if self.pending.len() >= 16 {
            return Err("Too many concurrent Cursor permissions".into());
        }
        let options = params["options"]
            .as_array()
            .filter(|a| !a.is_empty() && a.len() <= 16)
            .ok_or("Invalid permission options")?;
        let mut choices = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        for (index, option) in options.iter().enumerate() {
            let native = option["optionId"]
                .as_str()
                .filter(|s| token(s))
                .ok_or("Invalid permission option identity")?;
            if !seen.insert(native) {
                return Err("Duplicate permission option identity".into());
            }
            let label = option["name"]
                .as_str()
                .filter(|s| !s.is_empty() && s.len() <= 4096)
                .ok_or("Invalid permission label")?;
            // Persistent policy changes stay in the native terminal. Never
            // substitute allow_once for allow_always or synthesize an allow.
            if ["allow_once", "reject_once"].contains(&option["kind"].as_str().unwrap_or("")) {
                choices
                    .push(json!({"id":format!("choice_{index}"),"label":label,"native_id":native}));
            }
        }
        if choices.is_empty() {
            return Err("No one-time permission choices; use the native terminal".into());
        }
        let key = id.to_string();
        if self.pending.contains_key(&key) {
            return Err("Cursor reused a pending RPC identity".into());
        }
        // The desktop must submit one of these exact option IDs. Its generic
        // Approve/Deny buttons would send synthetic "allow"/"deny" IDs.
        let mut card = json!({"question_id":format!("cursor:{}",uuid::Uuid::new_v4()),
            "tool_call_id":"cursor_permission","agent_id":"main","run_id":run,"conversation_id":conversation,
            "created_at":super::super::now(),"approval":true,"approval_choices":true,
            "source":SOURCE,"can_answer":true,"answer_transport":SOURCE,"answer_unavailable_reason":"",
            "questions":[{"id":"permission","header":"Cursor","question":params["toolCall"]["title"].as_str().unwrap_or("Allow this tool call?"),
                "body":serde_json::to_string(&params["toolCall"]).unwrap_or_default(),
                "multi_select":false,"allow_other":false,"options":choices}],"rpc_id":id,
            "rpc_method":"session/request_permission","native_tool_id":params["toolCall"]["toolCallId"]});
        card["question_hash"] = json!(super::super::questions::fingerprint(&card));
        self.pending.insert(key, card.clone());
        Ok(card)
    }
    pub fn answer(&mut self, question: &Value, option: &str) -> Result<Value> {
        let key = question["rpc_id"].to_string();
        let pending = self
            .pending
            .get(&key)
            .filter(|p| *p == question)
            .ok_or("Cursor question changed or was already answered")?;
        let native = pending["questions"][0]["options"]
            .as_array()
            .unwrap()
            .iter()
            .find(|o| o["id"] == option)
            .and_then(|o| o["native_id"].as_str())
            .ok_or("Choose a current one-time permission option")?
            .to_owned();
        self.pending.remove(&key);
        Ok(
            json!({"jsonrpc":"2.0","id":question["rpc_id"],"result":{"outcome":{"outcome":"selected","optionId":native}}}),
        )
    }
    /// Each extension request is scoped to this one ACP connection.
    /// The wrapper never multiplexes sessions or accepts an unbound idle ask.
    pub fn question(&mut self, frame: &Value, run: &str, conversation: &str) -> Result<Value> {
        let params = &frame["params"];
        if params.to_string().len() > 32 * 1024 {
            return Err("Cursor interaction is too large for Activity. Use Terminal.".into());
        }
        if !self.busy
            || self.cancelling
            || params
                .get("sessionId")
                .is_some_and(|id| id != &self.session)
            || !question_method(&frame["method"])
            || (frame["method"] == GROK_ASK && params["sessionId"] != self.session)
            || !params["toolCallId"].as_str().is_some_and(token)
        {
            return Err("Question does not belong to this Cursor turn".into());
        }
        let id = &frame["id"];
        if !(id.is_string() || id.is_i64())
            || id.to_string().len() > 256
            || self.pending.len() >= 16
        {
            return Err("Invalid Cursor question identity or too many pending requests".into());
        }
        let key = id.to_string();
        if self.pending.contains_key(&key) {
            return Err("Cursor reused a pending request ID".into());
        }
        let questions = if cursor_question(&frame["method"]) {
            cursor_items(&params["questions"])?
        } else {
            super::super::questions::normalize(&params["questions"])?
        };
        let mut card = json!({"question_id":format!("cursor:{}",uuid::Uuid::new_v4()),
            "tool_call_id":"cursor_question","agent_id":"main","run_id":run,"conversation_id":conversation,
            "source":SOURCE,"can_answer":true,"answer_transport":SOURCE,"answer_unavailable_reason":"",
            "questions":questions,"rpc_id":id,"rpc_method":frame["method"],"native_tool_id":params["toolCallId"]});
        card["question_hash"] = json!(super::super::questions::fingerprint(&card));
        self.pending.insert(key, card.clone());
        Ok(card)
    }
    pub fn answer_questions(&mut self, card: &Value, answers: &Value) -> Result<Value> {
        let key = card["rpc_id"].to_string();
        let pending = self
            .pending
            .get(&key)
            .filter(|p| *p == card)
            .ok_or("Cursor question changed or was already answered")?;
        if !question_method(&pending["rpc_method"]) {
            return Err("Not a Cursor question request".into());
        }
        let questions = pending["questions"]
            .as_array()
            .ok_or("Missing question items")?;
        let answers = answers
            .as_array()
            .filter(|a| a.len() == questions.len())
            .ok_or("Answer every question")?;
        let cursor = cursor_question(&pending["rpc_method"]);
        let mut cursor_answers = Vec::new();
        let mut native = serde_json::Map::new();
        let mut annotations = serde_json::Map::new();
        for question in questions {
            let answer = answers
                .iter()
                .find(|a| a["question_id"] == question["id"])
                .ok_or("Missing question answer")?;
            if answer["skip"] == true {
                return Err("This question cannot be skipped".into());
            }
            let mut selected = Vec::new();
            for id in answer["selected_option_ids"]
                .as_array()
                .into_iter()
                .flatten()
            {
                let label = question["options"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|o| o["id"] == *id)
                    .and_then(|o| o[if cursor { "native_id" } else { "label" }].as_str())
                    .ok_or("Unknown question option")?;
                if selected.iter().any(|s| s == label) {
                    return Err("Duplicate question answer".into());
                }
                selected.push(label.to_owned());
            }
            let other = answer["text"].as_str().unwrap_or("");
            if other.len() > 4096 || (cursor && !other.is_empty()) {
                return Err("Unsupported free-text answer".into());
            }
            if (selected.is_empty() && other.is_empty())
                || (question["multi_select"] != true
                    && selected.len() + usize::from(!other.is_empty()) != 1)
            {
                return Err("Invalid number of question choices".into());
            }
            if cursor {
                cursor_answers
                    .push(json!({"questionId":question["native_id"],"selectedOptionIds":selected}));
            } else {
                let text = question["question"]
                    .as_str()
                    .ok_or("Missing native question")?;
                if !other.is_empty() {
                    if selected.is_empty() {
                        selected.push("Other".into());
                    }
                    annotations.insert(text.to_owned(), json!({"notes":other}));
                }
                native.insert(text.to_owned(), json!(selected));
            }
        }
        let result = if cursor {
            json!({"outcome":{"outcome":"answered","answers":cursor_answers}})
        } else {
            let mut result = json!({"outcome":"accepted","answers":native});
            if !annotations.is_empty() {
                result["annotations"] = json!(annotations);
            }
            result
        };
        self.pending.remove(&key);
        Ok(json!({"jsonrpc":"2.0","id":card["rpc_id"],"result":result}))
    }
    pub fn update(&mut self, params: &Value) -> Result<Option<Value>> {
        if params["sessionId"] != self.session {
            return Err("Cursor update belongs to another session".into());
        }
        let u = &params["update"];
        match u["sessionUpdate"].as_str().unwrap_or("") {
            "agent_message_chunk" => {
                if u["content"]["type"] != "text" {
                    return Ok(None);
                }
                let text = u["content"]["text"].as_str().unwrap_or("");
                let remaining = MAX_REPLY.saturating_sub(self.reply.len());
                let clipped: String = text
                    .chars()
                    .scan(remaining, |left, c| {
                        if c.len_utf8() > *left {
                            None
                        } else {
                            *left -= c.len_utf8();
                            Some(c)
                        }
                    })
                    .collect();
                self.reply.push_str(&clipped);
                Ok(Some(
                    json!({"hook_event_name":"AgentMessage","response":text}),
                ))
            }
            "user_message_chunk" => Ok(Some(
                json!({"hook_event_name":"UserPromptSubmit","prompt":u["content"]["text"]}),
            )),
            "tool_call" | "tool_call_update" => {
                if u.to_string().len() > 64 * 1024 {
                    return Err("Cursor tool event exceeds the Activity limit; use Terminal".into());
                }
                let id = u["toolCallId"]
                    .as_str()
                    .filter(|s| token(s))
                    .ok_or("Missing tool call identity")?;
                if !self.tools.contains_key(id) && self.tools.len() >= 256 {
                    return Err("Cursor exceeded the active tool bound".into());
                }
                let tool = self.tools.entry(id.into()).or_insert_with(|| json!({}));
                if let Some(fields) = u.as_object() {
                    for (k, v) in fields {
                        if !v.is_null() {
                            tool[k] = v.clone();
                        }
                    }
                }
                let done = ["completed", "failed"].contains(&tool["status"].as_str().unwrap_or(""));
                let event = json!({"hook_event_name":if done {"PostToolUse"} else {"PreToolUse"},
                    "tool_use_id":id,"tool_name":tool["title"].as_str().unwrap_or("Tool"),"tool_input":tool["rawInput"],
                    "response":tool["rawOutput"].to_string()});
                if done {
                    self.tools.remove(id);
                    self.pending.retain(|_, card| card["native_tool_id"] != id);
                }
                Ok(Some(event))
            }
            "config_option_update" => {
                self.config_models(&u["configOptions"]);
                Ok(None)
            }
            "current_model_update" => {
                if u["currentModelId"].as_str().is_some_and(token) {
                    self.models["currentModelId"] = u["currentModelId"].clone();
                }
                Ok(None)
            }
            // Thoughts are intentionally not copied into Activity or logs.
            _ => Ok(None),
        }
    }
}

fn model_state(value: &Value) -> Value {
    let current = value["currentModelId"].as_str().filter(|s| token(s));
    let mut seen = std::collections::BTreeSet::new();
    let models = value["availableModels"]
        .as_array()
        .into_iter()
        .flatten()
        .take(128)
        .filter_map(|m| {
            let id = m["modelId"]
                .as_str()
                .filter(|s| token(s) && !s.starts_with('-') && s.len() <= 120 && seen.insert(*s))?;
            let label = m["name"]
                .as_str()
                .filter(|s| {
                    !s.trim().is_empty() && s.len() <= 160 && !s.chars().any(char::is_control)
                })
                .unwrap_or(id);
            Some(json!({"modelId":id, "name":label}))
        })
        .collect::<Vec<_>>();
    let mut state = json!({"currentModelId":current,"availableModels":models});
    if state.to_string().len() > 32 * 1024 {
        state["availableModels"] = json!([]);
    }
    state
}

pub(super) fn token(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 240
        && !value.chars().any(|c| c.is_control() || c.is_whitespace())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn config_models_retain_only_native_model_ids_and_labels() {
        let mut p = ready();
        p.update(&json!({"sessionId":"native-id","update":{"sessionUpdate":"config_option_update","configOptions":[
            {"type":"select","category":"model","currentValue":"fast","options":[
                {"value":"fast","name":"Fast","private":"omit"},{"value":"fast"},{"value":"--invalid"}]}
        ]}})).unwrap();
        assert_eq!(
            p.models,
            json!({"currentModelId":"fast","availableModels":[{"modelId":"fast","name":"Fast"}]})
        );
    }
    fn ready() -> Protocol {
        let mut p = Protocol::new();
        p.session = "native-id".into();
        p
    }
    fn permission(id: Value) -> Value {
        json!({"jsonrpc":"2.0","id":id,"method":"session/request_permission","params":{"sessionId":"native-id","toolCall":{"toolCallId":"tool","title":"Run command"},"options":[{"optionId":"yes","name":"Allow once","kind":"allow_once"},{"optionId":"always","name":"Always","kind":"allow_always"},{"optionId":"no","name":"Deny","kind":"reject_once"}]}})
    }
    #[test]
    fn exact_once_answers_preserve_native_rpc_id_type() {
        for id in [json!(17), json!("17")] {
            let mut p = ready();
            p.prompt("hello").unwrap();
            let card = p
                .permission(&permission(id.clone()), "run", "conversation")
                .unwrap();
            assert_eq!(card["questions"][0]["options"].as_array().unwrap().len(), 2);
            assert!(p.answer(&card, "choice_1").is_err());
            let mut changed = card.clone();
            changed["question_hash"] = json!("changed");
            assert!(p.answer(&changed, "choice_0").is_err());
            let response = p.answer(&card, "choice_0").unwrap();
            assert_eq!(response["id"], id);
            assert_eq!(response["result"]["outcome"]["optionId"], "yes");
            assert!(p.answer(&card, "choice_0").is_err());
        }
    }
    #[test]
    fn desktop_permissions_submit_only_the_chosen_one_time_option() {
        use zerus_client_core::questions::{self as ui, AnswerDraft, CardContext, Edit, Question};

        let ctx = CardContext {
            available: true,
            ..Default::default()
        };
        for (index, expected) in [(0, "yes"), (1, "no")] {
            let mut p = ready();
            p.prompt("hello").unwrap();
            let card = p
                .permission(&permission(json!(71)), "run", "conversation")
                .unwrap();
            assert!(zerus_client_core::approvals::automatic::once("cursor", &card).is_none());
            let question = Question::from_value(&card);
            let mut draft = AnswerDraft::default();
            let view = ui::card(&question, &draft, &ctx);
            assert!(view.review && view.submit.visible && !view.submit.enabled);
            assert!(!view.approve.visible && !view.deny.visible);
            let form = &view.forms[0];
            assert_eq!(form.options.len(), 2);
            let option = &form.options[index];
            assert!(option.visible && option.enabled && !option.checked);
            assert!(draft.apply(
                &question,
                Edit::Option {
                    item: form.id.clone(),
                    option: option.id.clone(),
                    checked: true,
                }
            ));
            assert!(ui::card(&question, &draft, &ctx).submit.enabled);
            let (answers, complete) = ui::answers(&question, &draft);
            assert!(complete);
            let answers = json!(answers);
            let selected = answers[0]["selected_option_ids"][0].as_str().unwrap();
            let response = p.answer(&card, selected).unwrap();
            assert_eq!(response["id"], 71);
            assert_eq!(response["result"]["outcome"]["optionId"], expected);
            assert!(p.answer(&card, selected).is_err());
        }
    }
    #[test]
    fn cancel_retires_permission_without_approving_and_turn_remains_busy() {
        let mut p = ready();
        let turn = p.prompt("hello").unwrap();
        let card = p
            .permission(&permission(json!(1)), "run", "conversation")
            .unwrap();
        assert!(p.prompt("follow-up").is_err());
        assert_eq!(p.cancel().unwrap()["method"], "session/cancel");
        assert!(p.answer(&card, "choice_0").is_err());
        assert!(p
            .permission(&permission(json!(2)), "run", "conversation")
            .is_err());
        assert!(p.pending.is_empty());
        assert!(p.busy);
        assert!(p
            .finish(&json!({"id":"wrong","result":{"stopReason":"end_turn"}}))
            .is_none());
        assert_eq!(
            p.finish(&json!({"id":turn["id"],"result":{"stopReason":"cancelled"}}))
                .unwrap()["hook_event_name"],
            "Interrupt"
        );
        assert!(p.prompt("follow-up").is_ok());
        assert!(p
            .permission(&permission(json!(3)), "run", "conversation")
            .is_ok());
    }
    #[test]
    fn resume_requires_advertised_capability_and_matching_identity() {
        let mut p = Protocol::new();
        assert!(p.open("/example/project", "native-id").is_err());
        p.initialized(&json!({"protocolVersion":1,"agentCapabilities":{"loadSession":true}}))
            .unwrap();
        let load = p.open("/example/project", "native-id").unwrap();
        assert_eq!(load["params"]["cwd"], "/example/project");
        assert!(p.opened(&json!({"sessionId":"another"})).is_err());
        assert!(p.opened(&json!({})).is_ok());
    }
    #[test]
    fn acp_questions_and_permissions_stay_with_the_person() {
        use zerus_client_core::desktop::question_route::routable;

        let mut p = ready();
        p.prompt("ask").unwrap();
        let approval = p
            .permission(&permission(json!(1)), "run", "conversation")
            .unwrap();
        assert_eq!(approval["approval"], true);
        assert!(!routable(&approval));
        for method in ["cursor/ask_question", "_cursor/ask_question", GROK_ASK] {
            let items = if method == GROK_ASK {
                json!([{"question":"Continue?", "options":[{"label":"Yes"},{"label":"No"}]}])
            } else {
                json!([{"id":"q", "prompt":"Continue?", "options":[
                    {"id":"yes","label":"Yes"}, {"id":"no","label":"No"}]}])
            };
            let frame = json!({"id":method,"method":method,"params":{
                "sessionId":"native-id","toolCallId":"tool","questions":items}});
            let card = p.question(&frame, "run", "conversation").unwrap();
            assert_eq!(card["can_answer"], true);
            assert!(!routable(&card), "{method}");
        }
    }

    #[test]
    fn questions_preserve_exact_request_and_retire_on_native_completion() {
        let mut p = ready();
        p.prompt("ask").unwrap();
        let ask = json!({"id":"ask-1","method":"_x.ai/ask_user_question","params":{
            "sessionId":"native-id","toolCallId":"tool","questions":[{"question":"Which color?","options":[{"label":"Blue"},{"label":"Green"}]}]}});
        let card = p.question(&ask, "run", "conversation").unwrap();
        assert!(p.question(&ask, "run", "conversation").is_err());
        let answers = json!([{"question_id":"q_0","selected_option_ids":["opt_0_0"]}]);
        let mut stale = card.clone();
        stale["run_id"] = json!("old");
        assert!(p.answer_questions(&stale, &answers).is_err());
        assert_eq!(
            p.answer_questions(&card, &answers).unwrap(),
            json!({"jsonrpc":"2.0","id":"ask-1",
            "result":{"outcome":"accepted","answers":{"Which color?":["Blue"]}}})
        );
        assert!(p.answer_questions(&card, &answers).is_err());
        let card = p.question(&ask, "run", "conversation").unwrap();
        p.update(&json!({"sessionId":"native-id","update":{"sessionUpdate":"tool_call_update","toolCallId":"tool","status":"completed"}})).unwrap();
        assert!(p.answer_questions(&card, &answers).is_err());
    }
    #[test]
    fn malformed_or_unsupported_requests_never_create_authority() {
        let mut p = ready();
        assert!(p.permission(&permission(json!(1)), "r", "c").is_err());
        p.prompt("hello").unwrap();
        let mut frame = permission(json!(1));
        frame["params"]["sessionId"] = json!("another");
        assert!(p.permission(&frame, "r", "c").is_err());
        frame = permission(json!(1));
        frame["params"]["options"] =
            json!([{"optionId":"always","name":"Always","kind":"allow_always"}]);
        assert!(p.permission(&frame, "r", "c").is_err());
        frame = permission(json!(1));
        frame["params"]["toolCall"]["title"] = json!("x".repeat(33000));
        assert!(p.permission(&frame, "r", "c").is_err());
        assert!(p.pending.is_empty());
        assert!(p.initialized(&json!({"protocolVersion":2})).is_err());
    }
    #[test]
    fn updates_are_session_bound_tools_merge_and_text_is_bounded() {
        let mut p = ready();
        assert!(p
            .update(&json!({"sessionId":"foreign","update":{}}))
            .is_err());
        p.update(&json!({"sessionId":"native-id","update":{"sessionUpdate":"tool_call","toolCallId":"t","title":"Read file","rawInput":{"path":"example"}}})).unwrap();
        let e=p.update(&json!({"sessionId":"native-id","update":{"sessionUpdate":"tool_call_update","toolCallId":"t","status":"completed"}})).unwrap().unwrap();
        assert_eq!(e["tool_name"], "Read file");
        assert_eq!(e["tool_input"]["path"], "example");
        assert!(p.tools.is_empty());
        for _ in 0..3 {
            p.update(&json!({"sessionId":"native-id","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"x".repeat(65536)}}})).unwrap();
        }
        assert_eq!(p.reply.len(), MAX_REPLY);
    }
}
