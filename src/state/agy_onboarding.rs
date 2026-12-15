//! First-run Antigravity screens need a person in Terminal. Neither the
//! choice of theme nor sign-in is an action Zerus can submit.
use super::*;
use sha2::{Digest, Sha256};

const WELCOME: &str = "Welcome to Antigravity CLI!";
const SCHEME_PROMPT: &str = "Choose your color scheme:";
pub(super) const SOURCE: &str = "agy_onboarding";

const SIGN_IN: &str = "Welcome to the Antigravity CLI. You are currently not signed in.";
const LOGIN_PROMPT: &str = "Select login method:";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Theme,
    SignIn,
}

fn login_picker(screen: &str) -> bool {
    // Match the complete active picker at the bottom, including a single
    // selection marker. A mention of login in ordinary output is insufficient.
    let mut rows = screen
        .lines()
        .rev()
        .map(str::trim)
        .filter(|line| !line.is_empty());
    let Some(nav) = rows.next() else { return false };
    if !nav.contains("Navigate") || !nav.ends_with("enter Select") {
        return false;
    }
    let mut selected = 0;
    for label in ["2. Use enterprise SSO", "1. Continue with Google"] {
        let Some(row) = rows.next() else { return false };
        let shown = match row.strip_prefix("> ").or_else(|| row.strip_prefix("❯ ")) {
            Some(text) => {
                selected += 1;
                text.trim_start()
            }
            None => row,
        };
        if shown != label {
            return false;
        }
    }
    selected == 1 && rows.next() == Some(LOGIN_PROMPT) && rows.next() == Some(SIGN_IN)
}

fn parse(screen: &str) -> Option<Step> {
    match (
        screen.contains(WELCOME) && screen.contains(SCHEME_PROMPT),
        login_picker(screen),
    ) {
        (true, false) => Some(Step::Theme),
        (false, true) => Some(Step::SignIn),
        _ => None,
    }
}

fn eligible(record: &Value) -> bool {
    string(record, "agent") == "agy"
        && record["run_identity_version"] == 1
        && record["supervisor"].is_object()
        && !string(record, "run_id").is_empty()
        && string(record, "error").is_empty()
        && !pause_active(record)
        && record.get("session_end").is_none()
}

fn card(record: &Value, step: Step) -> Option<Value> {
    if !eligible(record) {
        return None;
    }
    let (welcome, prompt, header, reason, body) = match step {
        Step::Theme => (
            WELCOME,
            SCHEME_PROMPT,
            "Antigravity setup",
            "Complete Google Antigravity's one-time color scheme setup in Terminal.",
            "Open Terminal to choose a color scheme for Google Antigravity.",
        ),
        Step::SignIn => (
            SIGN_IN,
            LOGIN_PROMPT,
            "Antigravity sign-in",
            "Sign in to Google Antigravity in Terminal.",
            "Open Terminal to choose a sign-in method and finish signing in.",
        ),
    };
    let identity = json!([
        record["run_id"],
        record["pane"],
        record["pid"],
        record["process_start"],
        welcome,
        prompt
    ]);
    let hash = format!("{:x}", Sha256::digest(identity.to_string()));
    Some(json!({
        "question_id": format!("agy-onboarding:{hash}"),
        "question_hash": hash,
        "tool_call_id": SOURCE,
        "agent_id": "main",
        "run_id": record["run_id"],
        "conversation_id": record["conversation_id"],
        "created_at": 0,
        "source": SOURCE,
        "can_answer": false,
        "answer_transport": "",
        "answer_unavailable_reason": reason,
        "questions": [{
            "id": "onboarding",
            "header": header,
            "question": welcome,
            "body": body,
            "multi_select": false,
            "allow_other": false,
            "options": [],
        }],
    }))
}

pub(super) fn current(record: &Value) -> Option<Value> {
    if !eligible(record) {
        return None;
    }
    let screen = kimi_tui_choice::capture(record).ok()?;
    let step = parse(&screen)?;
    if !process_alive(record) || !matches(record, panes_of(&live().ok()?, record)) {
        return None;
    }
    input::checked_terminal(record, false).ok()?;
    card(record, step)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_first_run_color_scheme_onboarding_as_readonly_card() {
        let screen =
            "Welcome to Antigravity CLI!\n\nChoose your color scheme:\n  > terminal\n    dark\n";
        assert_eq!(parse(screen), Some(Step::Theme));
        let record = json!({
            "agent": "agy",
            "run_id": "run-1",
            "run_identity_version": 1,
            "supervisor": {},
        });
        let q = card(&record, Step::Theme).unwrap();
        assert_eq!(q["source"], SOURCE);
        assert_eq!(q["can_answer"], false);
        assert!(
            q["question_id"]
                .as_str()
                .unwrap()
                .starts_with("agy-onboarding:")
        );
    }

    const LOGIN: &str = "
       Welcome to the Antigravity CLI. You are currently not signed in.

       Select login method:
       > 1. Continue with Google
         2. Use enterprise SSO

         ↑/↓ Navigate · enter Select
    ";

    #[test]
    fn login_is_read_only_and_distinct_from_the_same_runs_theme_card() {
        let record = json!({
            "agent": "agy", "run_id": "run-1", "run_identity_version": 1,
            "supervisor": {}, "conversation_id": "conversation-1",
        });
        let step = parse(LOGIN).unwrap();
        assert_eq!(step, Step::SignIn);
        assert_eq!(
            parse(&LOGIN.replace("> 1.", "1.").replace("2.", "❯ 2.")),
            Some(step)
        );
        let q = card(&record, step).unwrap();
        assert_eq!(
            q["question_id"],
            card(&record, step).unwrap()["question_id"]
        );
        assert_ne!(
            q["question_id"],
            card(&record, Step::Theme).unwrap()["question_id"]
        );
        assert_eq!(q["source"], SOURCE);
        assert_eq!(q["run_id"], "run-1");
        assert_eq!(q["conversation_id"], "conversation-1");
        assert_eq!(q["questions"][0]["question"], SIGN_IN);
        assert_eq!(q["questions"][0]["options"], json!([]));
        assert_eq!(q["questions"][0]["allow_other"], false);
        assert_eq!(q["can_answer"], false);
        assert_eq!(q["answer_transport"], "");
        let mut ended = record;
        ended["session_end"] = json!({});
        assert!(card(&ended, step).is_none());
    }

    #[test]
    fn incomplete_ambiguous_and_stale_login_text_is_ignored() {
        for screen in [
            LOGIN.replace(SIGN_IN, ""),
            LOGIN.replace(LOGIN_PROMPT, ""),
            LOGIN.replace("> ", ""),
            LOGIN.replace("2. ", "> 2. "),
            LOGIN.replace("Google", "someone else"),
            LOGIN.replace("enter Select", ""),
            format!("{LOGIN}\n> Type your message"),
            format!("{WELCOME}\n{SCHEME_PROMPT}\n{LOGIN}"),
        ] {
            assert_eq!(parse(&screen), None, "{screen}");
        }
    }
}
