//! Claude's native auto-mode offer has no question hook. It appears below the
//! startup banner, even after SessionStart has bound a conversation, and once
//! under a finished reply. Mirror only the complete panel at the bottom of the
//! screen; changing the account default always needs an explicit answer.
//! The title and exact choices frame it; the explanation is shown verbatim.
//! Before the first turn the banner folder must name the launch directory. It
//! is `/…` or `~/…` on Unix; on Windows it is a drive path or `~\…` below the
//! platform home, both compared without case (`shown_path`). After a reply the
//! bound conversation and its turn identify the offer instead.
use super::*;
use sha2::{Digest, Sha256};

const TITLE: &str = "Make auto mode your default permission mode?";
const ACCEPT: &str = "Yes, set auto mode as my default permission mode";
const KEEP: &str = "No, keep ";

struct Panel {
    folder: Option<String>,
    body: String,
    labels: [String; 2],
    selected: usize,
}

fn divider(row: &&str) -> bool {
    row.chars().count() >= 40 && row.chars().all(|c| c == '─')
}

fn parse(screen: &str) -> Option<Panel> {
    let mut rows: Vec<_> = screen.trim().lines().map(str::trim).collect();
    // Claude Code 2.1.341 ends the panel with a key hint, across a blank row;
    // older releases show the two choices last.
    let hint = |row: &str| {
        key_hint::parse(row).is_some_and(|hint| hint.confirms("enter") && hint.action("esc").is_some())
    };
    if rows.len() >= 2 && rows[rows.len() - 2].is_empty() && rows.last().is_some_and(|row| hint(row)) {
        rows.truncate(rows.len() - 2);
    }
    // The panel replaces Claude's composer. Panel text quoted in the
    // conversation stays above the composer, so it is never the last thing.
    let divider = rows.iter().rposition(divider)?;
    let end = rows.len().checked_sub(3)?;
    // The title is the first row under the divider, across the blank row
    // Claude Code 2.1.341 prints there.
    let title = (divider + 1..end).find(|&i| !rows[i].is_empty())?;
    if end <= title + 3 || rows[title] != TITLE || !rows[title + 1].is_empty() || !rows[end].is_empty() {
        return None;
    }
    // A long reply scrolls the startup banner away.
    let folder = (divider >= 3 && rows[0].contains("Claude Code v"))
        .then(|| Some(rows[2].get(shown_path::start(rows[2])?..)?.to_owned()))
        .flatten();
    let body = rows[title + 2..end].join("\n").trim().to_owned();
    if body.is_empty() {
        return None;
    }
    let mut labels = [String::new(), String::new()];
    let mut selected = None;
    for (i, row) in rows[end + 1..].iter().enumerate() {
        let label = if let Some(value) = row.strip_prefix('❯') {
            if selected.replace(i).is_some() {
                return None;
            }
            value.trim_start()
        } else {
            row
        };
        labels[i] = label.to_string();
    }
    // The native decline label contains the current mode. Preserve it verbatim
    // and include it in the question identity instead of assuming bypass.
    if labels[0] != ACCEPT
        || !labels[1].starts_with(KEEP)
        || labels[1].len() <= KEEP.len()
        || labels[1].len() > 100
    {
        return None;
    }
    Some(Panel {
        folder,
        body,
        labels,
        selected: selected?,
    })
}

fn input_settled(record: &Value) -> bool {
    if input::input_typing(record).is_some() {
        return false;
    }
    // The send timestamp survives acceptance. Require both acceptance and a
    // subsequent turn: a queued prompt can be seen during the previous turn.
    let sent = record["input_pending_at"].as_f64().unwrap_or(0.);
    sent == 0.
        || sent > 0.
            && record["input_seen_at"]
                .as_f64()
                .is_some_and(|seen| seen > sent)
            && record["turn_started"]
                .as_f64()
                .is_some_and(|turn| turn > sent)
}

fn eligible(record: &Value) -> bool {
    string(record, "agent") == "claude"
        && record["run_identity_version"] == 1
        && record["supervisor"].is_object()
        && !string(record, "run_id").is_empty()
        && string(record, "error").is_empty()
        && !pause_active(record)
        && record.get("exited_at").is_none()
        && record.get("session_end").is_none()
        && input_settled(record)
        && record["active_tools"]
            .as_object()
            .is_none_or(|tools| tools.is_empty())
        // Claude also makes its offer once a stopped turn has ended.
        && (["", "unknown", "idle", "input", "approval"].contains(&string(record, "phase"))
            || record["phase"] == "interrupted" && !telemetry::work_remains(record))
}

fn card(record: &Value, panel: &Panel) -> Option<Value> {
    card_below(record, panel, crate::platform::home().as_deref())
}

fn card_below(record: &Value, panel: &Panel, home: Option<&str>) -> Option<Value> {
    if !eligible(record) {
        return None;
    }
    let turn = record["turn_started"].as_f64().unwrap_or(0.);
    let folder = if turn == 0. {
        // Before the first turn only the banner ties the panel to this launch.
        // Claude's startup banner abbreviates paths inside the user's home.
        // Derive that one display alias from the exact launch directory; never
        // infer a folder from the suffix after '~' or resolve relative paths.
        let folder = panel.folder.as_deref()?;
        if !shown_path::names(folder, string(record, "launch_dir"), home) {
            return None;
        }
        json!(folder)
    } else if string(record, "conversation_id").is_empty() {
        return None;
    } else {
        Value::Null
    };
    let hash = format!(
        "{:x}",
        Sha256::digest(
            json!([
                record["run_id"],
                record["pane"],
                record["pid"],
                record["process_start"],
                record["conversation_id"],
                record["expected_id"],
                record["launch_dir"],
                folder,
                TITLE,
                panel.body,
                panel.labels,
                turn
            ])
            .to_string()
        )
    );
    Some(
        json!({"question_id":format!("claude-permissions:{hash}"),"question_hash":hash,
        "tool_call_id":"claude_permission_mode","agent_id":"main","run_id":record["run_id"],
        "conversation_id":record["conversation_id"],"created_at":0,"source":"claude_permission_mode",
        "can_answer":true,"answer_transport":"claude_tui","answer_unavailable_reason":"",
        "questions":[{"id":"permission_mode","header":"Default permission mode","question":TITLE,
            "body":panel.body,"multi_select":false,"allow_other":false,
            "options":panel.labels.iter().enumerate().map(|(i,label)|json!({"id":format!("mode_{i}"),"label":label})).collect::<Vec<_>>()}]}),
    )
}

fn snapshot(record: &Value, screen: &str) -> Option<(Value, usize)> {
    let panel = parse(screen)?;
    Some((
        card(record, &panel)?["question_hash"].clone(),
        panel.selected,
    ))
}

pub(super) fn current(record: &Value) -> Option<Value> {
    if !eligible(record) {
        return None;
    }
    let panel = parse(&kimi_tui_choice::capture(record).ok()?)?;
    if !process_alive(record) || !matches(record, panes_of(&live().ok()?, record)) {
        return None;
    }
    input::checked_terminal(record, false).ok()?;
    card(record, &panel)
}

pub(super) fn available(record: &Value, question: &Value) -> Result<()> {
    let record = kimi_tui_choice::identity(record)?;
    if snapshot(&record, &kimi_tui_choice::capture(&record)?).map(|s| s.0)
        != Some(question["question_hash"].clone())
    {
        return Err("Claude's permission mode question changed; nothing was sent".into());
    }
    Ok(())
}

// Claude's composer replaces the answered panel. The conversation above can
// quote the panel, so only the rows below the last divider tell.
fn answered(screen: &str) -> bool {
    // The panel's own key hint, in any letter case, means it is still up.
    let panel_hint = |row: &str| {
        key_hint::parse(row).is_some_and(|hint| hint.action("enter").is_some() || hint.action("esc").is_some())
    };
    let rows: Vec<_> = screen.trim().lines().map(str::trim).collect();
    rows.iter().rposition(divider).is_some_and(|top| {
        let below = &rows[top + 1..];
        !below.is_empty()
            && !below.iter().any(|row| {
                *row == TITLE || row.contains(ACCEPT) || row.contains(KEEP) || panel_hint(row)
            })
    })
}

pub(super) fn answer(record: &Value, question: &Value, answers: &Value) -> Result<()> {
    let chosen = match answers[0]["selected_option_ids"][0].as_str() {
        Some("mode_0") => 0,
        Some("mode_1") => 1,
        _ => return Err("Choose whether to use auto mode or keep the current mode".into()),
    };
    kimi_tui_choice::answer_after_observation(
        record,
        question,
        chosen,
        2,
        snapshot,
        answered,
        kimi_tui_choice::CLAUDE_CONFIRMATION_GUARD,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    const SCREEN: &str = include_str!("../../tests/fixtures/claude-auto-mode.txt");
    #[cfg(unix)]
    const HOME_SCREEN: &str = include_str!("../../tests/fixtures/claude-auto-mode-home.txt");
    fn record() -> Value {
        json!({"agent":"claude","run_id":"run","run_identity_version":1,
        "supervisor":{},"launch_dir":"/work/example","conversation_id":"bound","phase":"idle","last_event_at":100})
    }
    // Claude Code 2.1.341 at 120 columns: a blank row under the rule and a key hint under the choices.
    const SCREEN_341: &str = include_str!("../../tests/fixtures/claude-auto-mode-2.1.341.txt");
    #[test]
    fn claude_2_1_341_offer_with_a_hint_under_its_choices_is_the_reviewed_offer() {
        let panel = parse(SCREEN_341).unwrap();
        assert_eq!((panel.selected, panel.labels[1].as_str()), (0, "No, keep manual mode"));
        let question = card(&record(), &panel).unwrap();
        assert_eq!(question["can_answer"], true);
        assert_eq!(question["questions"][0]["options"][1]["label"], "No, keep manual mode");
        for hint in ["ENTER TO CONFIRM · ESC TO DECLINE", "esc to decline · enter to confirm"] {
            let screen = SCREEN_341.replace("enter to confirm · esc to decline", hint);
            assert_eq!(card(&record(), &parse(&screen).unwrap()).unwrap()["question_hash"], question["question_hash"], "{hint}");
        }
        for hint in ["enter to decline · esc to confirm", "enter to confirm", "esc to decline", "enter to confirm · tab to amend"] {
            assert!(parse(&SCREEN_341.replace("enter to confirm · esc to decline", hint)).is_none(), "{hint}");
        }
        // Without the blank row the hint is a third choice.
        assert!(parse(&SCREEN_341.replace("No, keep manual mode\n\n  enter to confirm", "No, keep manual mode\n  enter to confirm")).is_none());
        // A redraw that leaves the hint on screen is not an answer.
        assert!(!answered(SCREEN_341));
        assert!(!answered(&format!("{}\n  enter to confirm · esc to decline", "─".repeat(80))));
        assert!(answered(&format!("{}\n❯ for shortcuts", "─".repeat(80))));
    }
    #[test]
    fn recognizes_complete_native_question_after_session_start() {
        let panel = parse(SCREEN).unwrap();
        let q = card(&record(), &panel).unwrap();
        assert_eq!(
            q["questions"][0]["options"][1]["label"],
            "No, keep bypass permissions"
        );
        assert_eq!(q["conversation_id"], "bound");
        assert!(q["questions"][0]["options"][0].get("selected").is_none());
        let blank = SCREEN.lines().map(|row| if row.starts_with("   Auto mode") || row.starts_with("   call for")
            || row.starts_with("   as lower") { "" } else { row }).collect::<Vec<_>>().join("\n");
        for invalid in [
            blank,
            SCREEN.replace(ACCEPT, "Yes, continue"),
            format!("{SCREEN}\n❯ "),
            SCREEN.replace("No, keep", "❯ No, keep"),
            SCREEN.replace("❯ Yes", "Yes"),
        ] {
            assert!(parse(&invalid).is_none());
        }
        // Before the first turn only the banner at the top names the folder.
        let quoted = parse(&format!("User quoted:\n{SCREEN}")).unwrap();
        assert!(quoted.folder.is_none() && card(&record(), &quoted).is_none());
    }
    #[test]
    fn unfamiliar_explanation_is_shown_verbatim() {
        let original = card(&record(), &parse(SCREEN).unwrap()).unwrap();
        for screen in [SCREEN.replace("and blocks the rest.", "and asks about the rest."), SCREEN.replace("and blocks the rest.", "")] {
            let panel = parse(&screen).unwrap();
            let question = card(&record(), &panel).unwrap();
            assert_eq!(question["questions"][0]["body"], json!(panel.body));
            assert_ne!(question["question_hash"], original["question_hash"]);
        }
    }
    // The platform home with a POSIX `~/` banner; the Windows forms are covered
    // by windows_banner_names_the_launch_directory_below_the_platform_home.
    #[cfg(unix)]
    #[test]
    fn home_abbreviations_match_only_the_exact_launch_directory() {
        let mut r = record();
        r["launch_dir"] = json!(home().join("work/example"));
        let panel = parse(HOME_SCREEN).unwrap();
        assert_eq!(panel.folder.as_deref(), Some("~/work/example"));
        let question = card(&r, &panel).unwrap();
        assert_eq!(question["source"], "claude_permission_mode");
        assert_eq!(question["questions"][0]["options"][1]["label"], "No, keep bypass permissions");
        assert!(card(&record(), &panel).is_none());
        for folder in ["~/work/other", "~other/work/example", "~/../work/example", "~//work/example"] {
            assert!(card(&r, &parse(&HOME_SCREEN.replace("~/work/example", folder)).unwrap()).is_none());
        }
        r["launch_dir"] = json!(home());
        assert!(card(&r, &parse(&HOME_SCREEN.replace("~/work/example", "~")).unwrap()).is_some());
        // A banner repaint does not change a decision's identity.
        let changed_banner = HOME_SCREEN.replace("Got 47 features", "Got 48 features");
        r["launch_dir"] = json!(home().join("work/example"));
        assert_eq!(question["question_hash"], card(&r, &parse(&changed_banner).unwrap()).unwrap()["question_hash"]);
        assert!(parse(&format!("{HOME_SCREEN}\nAnother prompt")).is_none());
        assert!(card(&r, &parse(&format!("User quoted:\n{HOME_SCREEN}")).unwrap()).is_none());
    }
    #[test]
    fn windows_banner_names_the_launch_directory_below_the_platform_home() {
        // Claude Code 2.1.296 under bundled ConPTY (spike S3), in the
        // normal-screen layout; the account folder is the synthetic user01.
        const WINDOWS: &str =
            include_str!("../../tests/fixtures/claude-auto-mode-home-windows.txt");
        const HOME: &str = r"C:\Users\user01";
        let launch = r"C:\Users\user01\zerus-dev\p2\s3\homes\claude-automode\work";
        let shown = r"~\zerus-dev\p2\s3\homes\claude-automode\work";
        let mut r = record();
        r["launch_dir"] = json!(launch);
        let panel = parse(WINDOWS).unwrap();
        assert_eq!((panel.folder.as_deref(), panel.selected), (Some(shown), 0));
        let question = card_below(&r, &panel, Some(HOME)).unwrap();
        assert_eq!(
            question["questions"][0]["options"][1]["label"],
            "No, keep manual mode"
        );
        // Windows names ignore case, in the folder and in the home.
        assert!(card_below(&r, &panel, Some(r"c:\users\USER01\")).is_some());
        r["launch_dir"] = json!(launch.to_uppercase());
        assert!(card_below(&r, &panel, Some(HOME)).is_some());
        for home in [Some(r"C:\Users\other"), Some("/home/example"), None] {
            assert!(card_below(&r, &panel, home).is_none(), "{home:?}");
        }
        r["launch_dir"] = json!(HOME);
        assert!(card_below(
            &r,
            &parse(&WINDOWS.replace(shown, "~")).unwrap(),
            Some(HOME)
        )
        .is_some());
        // Outside the home Claude prints the drive path itself.
        r["launch_dir"] = json!(r"D:\src\work");
        let outside = parse(&WINDOWS.replace(shown, r"D:\src\work")).unwrap();
        assert_eq!(outside.folder.as_deref(), Some(r"D:\src\work"));
        assert!(card_below(&r, &outside, Some(HOME)).is_some());
        assert!(card_below(
            &r,
            &parse(&WINDOWS.replace(shown, r"D:\src\work2")).unwrap(),
            Some(HOME)
        )
        .is_none());
        for folder in [
            r"~/zerus-dev/p2/s3/homes/claude-automode/work",
            r"~\zerus-dev\p2\s3\homes\claude-automode\work2",
            r"~\..\user01\zerus-dev\p2\s3\homes\claude-automode\work",
        ] {
            r["launch_dir"] = json!(launch);
            assert!(
                card_below(
                    &r,
                    &parse(&WINDOWS.replace(shown, folder)).unwrap(),
                    Some(HOME)
                )
                .is_none(),
                "{folder}"
            );
        }
        // A Unix banner keeps its exact `~/` form below a Unix home.
        r["launch_dir"] = json!("/home/example/work/example");
        let unix = parse(include_str!(
            "../../tests/fixtures/claude-auto-mode-home.txt"
        ))
        .unwrap();
        assert!(card_below(&r, &unix, Some("/home/example")).is_some());
        assert!(card_below(&r, &unix, Some("/HOME/example")).is_none());
        assert!(card_below(&r, &unix, Some(HOME)).is_none());
    }
    #[test]
    fn highlights_are_not_identity_but_modes_runs_and_conversations_are() {
        let r = record();
        let q = card(&r, &parse(SCREEN).unwrap()).unwrap();
        let moved = SCREEN
            .replace("❯ Yes", "  Yes")
            .replace("  No, keep", "❯ No, keep");
        assert_eq!(
            q["question_hash"],
            card(&r, &parse(&moved).unwrap()).unwrap()["question_hash"]
        );
        let changed = SCREEN.replace("bypass permissions", "default permissions");
        assert_ne!(
            q["question_hash"],
            card(&r, &parse(&changed).unwrap()).unwrap()["question_hash"]
        );
        let mut changed = r.clone();
        changed["conversation_id"] = json!("other");
        assert_ne!(
            q["question_hash"],
            card(&changed, &parse(SCREEN).unwrap()).unwrap()["question_hash"]
        );
        changed = r;
        changed["launch_dir"] = json!("/other");
        assert!(card(&changed, &parse(SCREEN).unwrap()).is_none());
    }
    // Claude Code 2.1.308 under a finished 40-line reply (100 columns).
    const AFTER_REPLY: &str =
        include_str!("../../tests/fixtures/claude-auto-mode-after-reply.txt");
    // The same Claude Code once the offer is answered (80 columns).
    const COMPOSER: &str = "● Fixture complete.\n\n✻ Baked for 0s · done 10:58 PM\n                                        ● high · /effort\n────────────────────────────────────────────────────────────────────────────────\n❯\u{a0}\n────────────────────────────────────────────────────────────────────────────────\n  ⏸ manual mode on · ? for shortcuts · ← for agents\n";
    fn replied() -> Value {
        let mut r = record();
        r["turn_started"] = json!(200.5);
        r
    }
    #[test]
    fn offer_under_a_reply_is_answerable_in_its_bound_turn() {
        let panel = parse(AFTER_REPLY).unwrap();
        assert!(panel.folder.is_none());
        assert_eq!(panel.selected, 0);
        assert!(card(&record(), &panel).is_none());
        let q = card(&replied(), &panel).unwrap();
        assert_eq!((q["source"].as_str(), q["can_answer"].as_bool()), (Some("claude_permission_mode"), Some(true)));
        assert_eq!(q["conversation_id"], "bound");
        assert_eq!(q["questions"][0]["options"][1]["label"], "No, keep manual mode");
        assert!(q["questions"][0]["body"].as_str().unwrap().ends_with("lower-risk, and blocks the rest."));
        // A short conversation keeps the banner; its folder no longer decides.
        let mut moved = replied();
        moved["launch_dir"] = json!("/other");
        assert!(card(&moved, &parse(SCREEN).unwrap()).is_some());
        let mut unbound = replied();
        unbound["conversation_id"] = json!("");
        assert!(card(&unbound, &panel).is_none());
        // A later turn's offer is a new question; a highlight is not.
        let mut later = replied();
        later["turn_started"] = json!(300);
        assert_ne!(q["question_hash"], card(&later, &panel).unwrap()["question_hash"]);
        let highlighted = AFTER_REPLY.replace("❯ Yes", "  Yes").replace("  No, keep", "❯ No, keep");
        assert_eq!(q["question_hash"], card(&replied(), &parse(&highlighted).unwrap()).unwrap()["question_hash"]);
        let mut stopped = replied();
        stopped["phase"] = json!("interrupted");
        assert!(card(&stopped, &panel).is_some());
        stopped["subagents"] = json!({"a":{"state":"working"}});
        for busy in [json!({"phase":"working"}), json!({"active_tools":{"t":{}}}), json!({"input_pending_at":201}), stopped] {
            let mut r = replied();
            r.as_object_mut().unwrap().extend(busy.as_object().unwrap().clone());
            assert!(card(&r, &panel).is_none(), "{busy}");
        }
    }
    #[test]
    fn offer_after_a_confirmed_send_requires_its_turn_and_no_new_input() {
        let panel = parse(AFTER_REPLY).unwrap();
        let mut r = replied();
        r["input_pending_at"] = json!(200.25);
        r["input_seen_at"] = json!(200.65);
        assert!(card(&r, &panel).is_some());

        let mut typing = r.clone();
        typing["input_typing"] = json!({"request_id":"send", "until":now() + 2.});
        assert!(card(&typing, &panel).is_none());

        // Even a confirmed send cannot belong to startup or an older turn.
        for turn in [0., 200., 200.25] {
            let mut older = r.clone();
            older["turn_started"] = json!(turn);
            assert!(card(&older, &parse(SCREEN).unwrap()).is_none());
        }
        r["input_seen_at"] = json!(200.25);
        r["last_event_at"] = json!(250.);
        assert!(card(&r, &panel).is_none());
        r.as_object_mut().unwrap().remove("input_seen_at");
        assert!(card(&r, &panel).is_none());
    }
    #[test]
    fn quoted_offer_above_the_composer_is_not_a_panel() {
        let quoted = AFTER_REPLY.replace("✻ Churned for 0s · done 11:01 PM\n", "");
        assert!(parse(&format!("{quoted}\n{COMPOSER}")).is_none());
        assert!(parse(&format!("{AFTER_REPLY}\n✻ Churned for 1s")).is_none());
        assert!(parse(COMPOSER).is_none());
    }
    #[test]
    fn only_the_bottom_of_the_screen_acknowledges_an_answer() {
        assert!(answered(COMPOSER));
        // The conversation can quote the panel above the composer.
        assert!(answered(&format!("{AFTER_REPLY}\n{COMPOSER}")));
        assert!(!answered(AFTER_REPLY));
        assert!(!answered(SCREEN));
        let divider = "─".repeat(80);
        for partial in ["", "● Fixture complete.", &format!("{divider}\n {TITLE}"), &format!("{divider}\n   ❯ {ACCEPT}"), &divider] {
            assert!(!answered(partial), "{partial}");
        }
    }
}
