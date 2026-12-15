//! The prompt an agent prints that no reviewed parser reads: one card with the
//! agent's own words and options, read from the pane by layout. Before the first
//! conversation only. The reviewed parsers keep precedence (`questions::collect`,
//! `startup_choice::current`); this card never answers itself.
use super::*;
use native_frame::{Frame, Kind};
use sha2::{Digest, Sha256};

pub(super) const SOURCE: &str = "native_prompt";

/// Use the same layout and exclusions for display and each subsequent key.
/// Windows sandbox setup has a dedicated person-only answer path. Even a
/// partial or changed setup panel must stay on that path or in Terminal.
fn read(record: &Value, screen: &str) -> Option<Frame> {
    let agent = string(record, "agent");
    let frame = native_frame::parse(agent, screen)?;
    if agent == "codex" && (frame.options.iter().any(|option| option.label.to_ascii_lowercase().contains("sandbox"))
        || frame.title.to_ascii_lowercase().contains("agent sandbox")
        || frame.body.join(" ").to_ascii_lowercase().contains("agent sandbox"))
    {
        return None;
    }
    Some(frame)
}

/// The card for what the pane shows, or `None` when it shows no prompt. It is
/// answerable only when the agent owns its terminal in the drivable state.
pub(super) fn at(record: &Value, screen: &str) -> Option<Value> {
    let frame = read(record, screen)?;
    card(record, &frame, input::checked_terminal(record, false).is_ok())
}

/// What the session is waiting for.
pub(super) fn detail(record: &Value, question: &Value) -> String {
    let name = startup_choice::agent_name(record);
    if question["questions"][0]["options"].as_array().is_some_and(|options| options.len() > 1) {
        format!("{name} is waiting for your choice")
    } else {
        format!("{name} is waiting for you to continue")
    }
}

fn transport(record: &Value) -> Option<&'static str> {
    match string(record, "agent") {
        "claude" => Some("claude_tui"),
        "codex" => Some("codex_tui"),
        "kimi" => Some("kimi_tui"),
        _ => None,
    }
}

/// Only startup panels can become cards. An answer also requires one Enter,
/// a drivable terminal and a session still waiting for its first message.
/// The hash binds the same words to a particular run.
fn card(record: &Value, frame: &Frame, drivable: bool) -> Option<Value> {
    let transport = transport(record)?;
    if !startup_choice::eligible(record) {
        return None;
    }
    let answerable = frame.answerable() && drivable && input::first_message_candidate(record);
    let hash = hash(record, &frame.fingerprint);
    let question = if frame.title.is_empty() {
        format!("{} is waiting for a choice", startup_choice::agent_name(record))
    } else {
        frame.title.clone()
    };
    let mut body = frame.body.clone();
    // A notice's body ends with its hint row, as the security-notice card does.
    if frame.kind == Kind::Notice {
        if let Some(hint_row) = &frame.hint_row {
            if !body.is_empty() {
                body.push(String::new());
            }
            body.push(hint_row.clone());
        }
    }
    let options: Vec<Value> = match frame.kind {
        Kind::Notice if answerable => vec![json!({"id":"continue","label":"Continue"})],
        Kind::Notice => Vec::new(),
        Kind::Choice => frame.options.iter().enumerate().map(|(at, option)| {
            let mut shown = json!({"id":(at + 1).to_string(),"label":option.label});
            if !option.description.is_empty() {
                shown["description"] = json!(option.description.join("\n"));
            }
            shown
        }).collect(),
    };
    Some(json!({"question_id":format!("native-prompt:{hash}"),"question_hash":hash,
        "tool_call_id":"native_prompt","agent_id":"main","run_id":record["run_id"],
        "conversation_id":record["conversation_id"],"created_at":0,"source":SOURCE,
        "can_answer":answerable,
        "answer_transport":if answerable { transport } else { "" },
        "answer_unavailable_reason":if answerable { "" } else { "Answer this in Terminal." },
        "questions":[{"id":"prompt","header":"Terminal","question":question,"body":body.join("\n"),
            "multi_select":false,"allow_other":false,"options":options}]}))
}

/// Whether the card on screen is still the one to answer, and may be. The
/// pane is read again: a frame with other words, or no frame, is another
/// prompt, and nothing is sent to it.
pub(super) fn available(record: &Value, question: &Value) -> Result<()> {
    let record = kimi_tui_choice::identity(record)?;
    shown(&record, question, &kimi_tui_choice::capture(&record)?)
}

/// The rule itself, over one screen: the frame must have the card's hash and
/// take one Enter, and the card must be one that may be answered.
fn shown(record: &Value, question: &Value, screen: &str) -> Result<()> {
    let frame = read(record, screen)
        .filter(|frame| hash(record, &frame.fingerprint) == string(question, "question_hash"))
        .ok_or("The agent's prompt changed; nothing was sent")?;
    if question["can_answer"] != true || !frame.answerable()
        || transport(record) != question["answer_transport"].as_str() {
        return Err("This prompt is read-only; answer it in Terminal".into());
    }
    Ok(())
}

/// Answer the card with the keys Terminal takes: the arrows that move the
/// agent's own marker, then one Enter.
pub(super) fn answer(record: &Value, question: &Value, answers: &Value) -> Result<()> {
    let options = question["questions"][0]["options"].as_array().ok_or("The prompt's options are missing")?;
    let id = &answers[0]["selected_option_ids"][0];
    let chosen = match id.as_str().and_then(|id| id.parse::<usize>().ok()) {
        Some(number) if number >= 1 && number <= options.len() => number - 1,
        _ if id == "continue" && options.iter().any(|option| option["id"] == "continue") => 0,
        _ => return Err("Choose one of the prompt's options".into()),
    };
    kimi_tui_choice::answer_frame(record, question, chosen, options.len(), snapshot, acknowledged)
}

/// What the pane shows, for the native choice engine: the card's hash and
/// the marked option of a frame that takes one Enter (`0` for a notice).
fn snapshot(record: &Value, screen: &str) -> Option<(Value, usize)> {
    let frame = read(record, screen)?;
    frame.answerable().then(|| (json!(hash(record, &frame.fingerprint)), frame.selected.unwrap_or(0)))
}

/// The frame is gone and something else is drawn. A blank screen, one that is
/// still being redrawn, acknowledges nothing.
fn acknowledged(screen: &str) -> bool {
    !screen.trim().is_empty()
}

fn hash(record: &Value, fingerprint: &str) -> String {
    format!("{:x}", Sha256::digest(json!([record["run_id"], record["conversation_id"], record["pane"],
        record["pid"], record["process_start"], record["expected_id"], fingerprint]).to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    const NOTICE: &str = include_str!("../../tests/fixtures/claude-security-notes-first-run.txt");
    const NOTICE_2_1_346: &str = include_str!("../../tests/fixtures/claude-security-notes-2.1.346-80x24.txt");
    const NOTICE_2_1_314: &str = include_str!("../../tests/fixtures/claude-security-notes-2.1.314-80x24.txt");
    const CUSTOM_KEY: &str = include_str!("../../tests/fixtures/claude-custom-key-2.1.346-80x24.txt");
    const LOGIN: &str = include_str!("../../tests/fixtures/claude-login-chooser-2.1.346-80x24.txt");
    const PICKER: &str = include_str!("../../tests/fixtures/claude-model-picker-2.1.327.txt");
    const COMPOSER: &str = "⏺ Done.\n\n────────────────────────────────────────────────────────────\n❯\u{a0}\n────────────────────────────────────────────────────────────\n  ? for shortcuts\n";
    const DIVIDED: &str = "⏺ Checking the panel:\n\n────────────────────────────────────────────────────────────\n ☐ Model switch\n\n│ Switch models and keep going whenever this happens?\n\n❯ 1. Switch automatically\n     Continue on the other model now\n  2. Stay\n     Stop here without switching\n  3. Type something.\n────────────────────────────────────────────────────────────\n  4. Chat about this\n\nEnter to select · ↑/↓ to navigate · Esc to cancel\n\n✻ Waiting for API response · will retry in 0s · check your network\n";
    fn record() -> Value {
        json!({"agent":"claude","run_id":"run","run_identity_version":1,"supervisor":{},
            "launch_dir":"/work/example","pane":"%1","pid":7,"process_start":"start"})
    }
    fn frame(screen: &str) -> Frame { native_frame::parse("claude", screen).unwrap() }
    fn facts(card: &Value) -> (Value, Value, Value, Value, Value, Value) {
        (card["source"].clone(), card["can_answer"].clone(), card["answer_transport"].clone(),
         card["answer_unavailable_reason"].clone(), card["tool_call_id"].clone(), card["agent_id"].clone())
    }

    #[test]
    fn the_security_notice_is_one_answerable_card_with_a_continue_option() {
        let mut fingerprints = Vec::new();
        for (screen, expected_body, hint_row) in [
            (NOTICE_2_1_346, "1. Claude can make mistakes.\nYou're responsible for Claude's actions and should always\nreview them, especially when running code.\n\n2. Due to prompt injection risks, only use it with code you trust\nLearn more: https://code.claude.com/docs/en/security", "Press Enter to continue"),
            // 2.1.296 to 2.1.314 end the hint with an ellipsis: the same prompt.
            (NOTICE_2_1_314, "1. Claude can make mistakes.\nYou're responsible for Claude's actions and should always\nreview them, especially when running code.\n\n2. Due to prompt injection risks, only use it with code you trust\nLearn more: https://code.claude.com/docs/en/security", "Press Enter to continue…"),
            // The 2.1.332 fixture prints no blank row between its two items.
            (NOTICE, "1. Claude can make mistakes.\nYou're responsible for Claude's actions and should always\nreview them, especially when running code.\n2. Due to prompt injection risks, only use it with code you trust\nLearn more: https://code.claude.com/docs/en/security", "Press Enter to continue"),
        ] {
            let card = card(&record(), &frame(screen), true).unwrap();
            assert_eq!(card["question_id"], format!("native-prompt:{}", string(&card, "question_hash")));
            assert_eq!(string(&card, "question_hash").len(), 64);
            assert_eq!(facts(&card), (json!(SOURCE), json!(true), json!("claude_tui"), json!(""), json!("native_prompt"), json!("main")));
            assert_eq!((card["created_at"].clone(), card["run_id"].clone()), (json!(0), json!("run")));
            let item = &card["questions"][0];
            assert_eq!((string(item, "id"), string(item, "header"), string(item, "question")),
                ("prompt", "Terminal", "Security notes:"));
            assert_eq!(item["options"], json!([{"id":"continue","label":"Continue"}]));
            assert_eq!((item["multi_select"].clone(), item["allow_other"].clone()), (json!(false), json!(false)));
            assert_eq!(string(item, "body"), format!("{expected_body}\n\n{hint_row}"));
            assert_eq!(detail(&record(), &card), "Claude is waiting for you to continue");
            fingerprints.push(string(&card, "question_hash").to_owned());
        }
        // The same words are one prompt across the three releases.
        assert_eq!(fingerprints.len(), 3);
        assert!(fingerprints.iter().all(|fingerprint| fingerprint == &fingerprints[0]), "{fingerprints:?}");
    }
    #[test]
    fn a_choice_lists_the_native_options_in_screen_order() {
        let card = card(&record(), &frame(CUSTOM_KEY), true).unwrap();
        let item = &card["questions"][0];
        assert_eq!(string(item, "question"), "Detected a custom API key in your environment");
        assert_eq!(string(item, "body"), "ANTHROPIC_API_KEY: sk-ant-...ture-unapproved-0000\n\nDo you want to use this API key?");
        assert_eq!(item["options"], json!([{"id":"1","label":"Yes"},{"id":"2","label":"No (recommended)"}]));
        assert_eq!(facts(&card), (json!(SOURCE), json!(true), json!("claude_tui"), json!(""), json!("native_prompt"), json!("main")));
        assert_eq!(detail(&record(), &card), "Claude is waiting for your choice");
    }
    #[test]
    fn an_option_keeps_its_description_rows() {
        let item = &card(&record(), &frame(DIVIDED), true).unwrap()["questions"][0];
        assert_eq!(item["options"][0], json!({"id":"1","label":"Switch automatically","description":"Continue on the other model now"}));
        assert_eq!(item["options"][2], json!({"id":"3","label":"Type something."}));
    }
    #[test]
    fn a_frame_without_a_key_hint_is_answerable_by_convention() {
        let card = card(&record(), &frame(LOGIN), true).unwrap();
        assert_eq!((card["can_answer"].clone(), card["answer_transport"].clone()), (json!(true), json!("claude_tui")));
        let item = &card["questions"][0];
        assert_eq!(string(item, "question"), "Claude Code can be used with your Claude subscription or billed based on API");
        assert_eq!([string(&item["options"][0], "id"), string(&item["options"][2], "id")], ["1", "3"]);
    }
    #[test]
    fn a_frame_that_may_not_be_answered_here_is_the_same_card_read_only() {
        let picker = frame(PICKER);
        let read_only = card(&record(), &picker, true).unwrap();
        assert_eq!(facts(&read_only), (json!(SOURCE), json!(false), json!(""), json!("Answer this in Terminal."), json!("native_prompt"), json!("main")));
        assert_eq!([string(&read_only["questions"][0]["options"][0], "id"), string(&read_only["questions"][0]["options"][4], "id")], ["1", "5"]);
        assert_eq!(read_only["questions"][0]["options"][0]["label"], "Default (recommended) ✔ Use the default model (currently Opus 5.5) · $4/$20 per Mtok");
        // The same answerable notice, without a drivable terminal, and in a session that is not a fresh first message.
        let answerable = card(&record(), &frame(NOTICE), true).unwrap();
        let parked = card(&record(), &frame(NOTICE), false).unwrap();
        assert_eq!((facts(&parked), parked["questions"][0]["options"].clone()),
            ((json!(SOURCE), json!(false), json!(""), json!("Answer this in Terminal."), json!("native_prompt"), json!("main")), json!([])));
        assert_eq!(parked["question_hash"], answerable["question_hash"]);
        let mut resuming = record();
        resuming["startup_kind"] = json!("resume");
        assert_eq!(card(&resuming, &frame(NOTICE), true).unwrap()["can_answer"], json!(false));
        // A notice whose Enter does something else is read-only even with a drivable terminal.
        let settings = frame(&NOTICE.replace("Press Enter to continue", "Press Enter to open settings"));
        assert_eq!(card(&record(), &settings, true).unwrap()["can_answer"], json!(false));
    }
    #[test]
    fn the_hash_covers_the_run_binding_and_the_words() {
        let notice = card(&record(), &frame(NOTICE), true).unwrap();
        // A record that has a conversation gets no card at all (the next test).
        for (field, value) in [("run_id", json!("other")), ("pane", json!("%2")), ("pid", json!(8)),
            ("process_start", json!("later")), ("expected_id", json!("id"))] {
            let mut other = record();
            other[field] = value;
            assert_ne!(card(&other, &frame(NOTICE), true).unwrap()["question_hash"], notice["question_hash"], "{field}");
        }
        assert_ne!(card(&record(), &frame(&NOTICE.replace("Learn more:", "Unrelated:")), true).unwrap()["question_hash"], notice["question_hash"]);
        assert_ne!(card(&record(), &frame(CUSTOM_KEY), true).unwrap()["question_hash"], notice["question_hash"]);
    }
    #[test]
    fn a_changed_or_read_only_frame_refuses_the_answer() {
        let notice = frame(NOTICE);
        let question = card(&record(), &notice, true).unwrap();
        assert!(shown(&record(), &question, NOTICE).is_ok());
        // The same words in other rows are the same prompt.
        let rewrapped = NOTICE.replace("only use it with code you trust", "only use it with\n   code you trust");
        assert!(shown(&record(), &question, &rewrapped).is_ok());
        let changed = |screen: &str| shown(&record(), &question, screen).unwrap_err().to_string();
        assert_eq!(changed(&NOTICE.replace("Learn more:", "Unrelated:")), "The agent's prompt changed; nothing was sent");
        assert_eq!(changed(COMPOSER), "The agent's prompt changed; nothing was sent");
        // The same frame on a card that may not be answered, and a frame that takes no single Enter.
        let parked = card(&record(), &notice, false).unwrap();
        assert_eq!(shown(&record(), &parked, NOTICE).unwrap_err().to_string(), "This prompt is read-only; answer it in Terminal");
        let picker = frame(PICKER);
        let read_only = card(&record(), &picker, true).unwrap();
        assert_eq!(shown(&record(), &read_only, PICKER).unwrap_err().to_string(), "This prompt is read-only; answer it in Terminal");
    }
    #[test]
    fn sandbox_setup_cannot_fall_through_to_an_ordinary_choice() {
        let mut codex = record();
        codex["agent"] = json!("codex");
        for screen in [
            include_str!("../../tests/fixtures/codex-sandbox-setup-windows.txt"),
            include_str!("../../tests/fixtures/codex-sandbox-setup-normal-80.txt"),
            include_str!("../../tests/fixtures/codex-sandbox-setup-48.txt"),
        ] {
            assert!(read(&codex, screen).is_none());
            assert!(read(&codex, &screen.replace("control network access", "control access")).is_none());
        }
        // The hooks disclosure also uses the word sandbox.
        let hooks = include_str!("../../tests/fixtures/codex-hooks-trust.txt");
        assert!(read(&codex, &hooks.replace("Review hooks", "Inspect hooks")).unwrap().answerable());
    }

    #[test]
    fn only_supported_terminals_before_a_conversation_get_the_card() {
        let notice = frame(NOTICE);
        let mut api = record();
        api["agent"] = json!("opencode");
        assert!(card(&api, &notice, true).is_none());
        for (field, value) in [("conversation_id", json!("c1")), ("last_event_at", json!(1.)), ("error", json!("failed"))] {
            let mut other = record();
            other[field] = value;
            assert!(card(&other, &notice, true).is_none(), "{field}");
        }
        // A notice above the composer is no frame, so it is no card.
        assert!(native_frame::parse("claude", &format!("{NOTICE}{COMPOSER}")).is_none());
    }
}
