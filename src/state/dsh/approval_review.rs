//! WhiteWh fork: the danger check of DeepSeek approval cards
//! (`src/dsh/approval-review.mjs`): its switch and its journal.
//!
//! Off unless the person turns it on for this computer. The bridge runs `hgs
//! __dsh-review` around every answer it gives: the journal entry is durable
//! before the card is answered, and no entry means no answer.
use super::*;
use std::io::Read;

const FILE: &str = "approval-review.json";
const LIMIT: u64 = 64 * 1024;
const USAGE: &str = "usage: hgs approval-review on|off|status [--json]";

pub(super) fn path() -> PathBuf {
    root().join("dsh").join(FILE)
}

/// Only a private, exact policy file turns the check on; anything else is off.
fn enabled() -> bool {
    let Ok(file) = crate::platform::no_follow(OpenOptions::new().read(true)).open(path()) else {
        return false;
    };
    crate::platform::verify_private_file(&file).unwrap_or(false)
        && serde_json::from_reader::<_, Value>(file.take(1024))
            .is_ok_and(|value| value == json!({"version":1,"enabled":true}))
}

/// `hgs approval-review on|off|status [--json]`.
pub(crate) fn command(args: &[String]) -> Result<i32> {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let (operation, json) = match words.as_slice() {
        [operation] => (*operation, false),
        [operation, "--json"] => (*operation, true),
        _ => return Err(USAGE.into()),
    };
    match operation {
        "on" | "off" => {
            private_dir(&root())?;
            private_dir(&root().join("dsh"))?;
            let value = json!({"version":1,"enabled":operation == "on"});
            storage::atomic_private(&path(), &value.to_string())?;
        }
        "status" => {}
        _ => return Err(USAGE.into()),
    }
    let on = enabled();
    if operation == "on" && !on {
        return Err("the setting was written but cannot be read back as this user's private file".into());
    }
    if json {
        println!("{}", json!({"approval_review":on}));
    } else if on {
        println!("Danger check of DeepSeek approvals: on. A command the session's own model judges safe runs without a card; every other one still asks you. A DeepSeek host started by an older hgs checks nothing until its next start.");
    } else {
        println!("Danger check of DeepSeek approvals: off. Every approval asks you.");
    }
    Ok(0)
}

/// The bridge's side (`hgs __dsh-review`, JSON on stdin): `begin` reserves the
/// entry of one judged card of a saved, current session; `finish` settles it.
pub(crate) fn journal() -> Result<i32> {
    let mut text = String::new();
    io::stdin().take(LIMIT).read_to_string(&mut text).map_err(|e| e.to_string())?;
    let request: Value = serde_json::from_str(&text).map_err(|_| "Invalid approval review".to_owned())?;
    let reply = record(&crate::approval_log::root(), &request)?;
    println!("{reply}");
    Ok(0)
}

fn record(journal: &Path, request: &Value) -> Result<Value> {
    let open = || crate::approval_log::open(journal).map_err(|e| e.message);
    match string(request, "op") {
        "begin" => {
            if !enabled() {
                return Err("the danger check is off".into());
            }
            let conversation = string(request, "conversation");
            let (id, tool, command) = (string(request, "id"), string(request, "tool"), string(request, "command"));
            if conversation.is_empty() || uuid::Uuid::parse_str(id).is_err() || command.is_empty() || !matches!(tool, "pwsh" | "bash") {
                return Err("Invalid approval review".into());
            }
            let saved = binding(string(request, "session"))?;
            if string(&saved, "conversation_id") != conversation || string(&saved, "run_id") != string(request, "run") {
                return Err("the session changed before its approval was recorded".into());
            }
            let hash = format!("{:x}", Sha256::digest(json!([id, tool, command]).to_string()));
            let question = json!({"question_id":id,"question_hash":hash,"run_id":saved["run_id"],"conversation_id":conversation,
                "source":"dsh_native","approval":true,"can_answer":true,"answer_transport":"native_dsh","tool":tool,
                "tool_input":{"command":command},"danger_check":true,
                "questions":[{"id":"decision","header":"Approval required","question":format!("Allow {tool}?"),
                    "body":string(request, "reason"),"options":[{"id":"allow","label":"Allow once"},{"id":"deny","label":"Reject"}]}]});
            let host = crate::config::Config::load().map_err(|e| e.message)?.host().to_owned();
            let entry = json!({"host":host,"session":saved["name"],"provider":"dsh","question":question,"categories":["shell"]});
            let reserved = crate::approval_log::begin(&mut open()?, &entry).map_err(|e| e.message)?;
            if reserved["eligible"] != true || reserved["fresh"] != true {
                return Err("the approval journal did not reserve this answer".into());
            }
            Ok(json!({"id":reserved["id"],"request_id":reserved["request_id"]}))
        }
        "finish" => crate::approval_log::finish(&open()?, &json!({"id":request["id"],"request_id":request["request_id"],
            "status":request["status"],"detail":"DeepSeek danger check"})).map_err(|e| e.message),
        _ => Err("Invalid approval review".into()),
    }
}

#[cfg(test)]
#[path = "approval_review_tests.rs"]
mod tests;
