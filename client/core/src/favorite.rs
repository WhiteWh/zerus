//! Shared stars use a durable session selector and a revision separate from read and mute.
use crate::actions::{prepend_alias, Exit, Invocation, Target};
use crate::question_routing::identity;
use serde_json::{json, Value};
use std::time::Duration;

fn invocation(
    target: &Target,
    id: &str,
    favorite: bool,
    revision: i64,
) -> Result<Invocation, String> {
    if !crate::creation::canonical_uuid(id)
        || !identity(&target.run_id, 128)
        || !identity(&target.conversation_id, 256)
        || !identity(&target.name, 2048)
        || target.name.starts_with(['-', '@'])
        || revision < 0
    {
        return Err("Refresh the session before changing its favorite status.".into());
    }
    let mut args = vec![
        "favorite".into(),
        target.name.clone(),
        "--session-id".into(),
        id.into(),
        "--json".into(),
    ];
    let remote = prepend_alias(&mut args, &target.computer);
    let request = json!({"run_id":target.run_id,"conversation_id":target.conversation_id,
        "session_id":id,"favorite":favorite,"expected_revision":revision});
    Ok(Invocation {
        args,
        stdin: Some(request.to_string().into_bytes()),
        timeout: Duration::from_secs(if remote { 35 } else { 15 }),
        request_id: None,
    })
}

pub fn change(
    hgs: &std::path::Path,
    target: &Target,
    id: &str,
    favorite: bool,
    revision: i64,
) -> Result<i64, String> {
    let call = invocation(target, id, favorite, revision)?;
    if let Ok(Exit::Code {
        code: 0, stdout, ..
    }) = crate::run::run_limited(hgs, &call, &[], 8192)
    {
        if let Ok(value) = serde_json::from_slice::<Value>(&stdout) {
            if let Some(next) = value["revision"].as_i64() {
                if value["ok"] == true
                    && value["run_id"] == target.run_id
                    && value["conversation_id"] == target.conversation_id
                    && value["session_id"] == id
                    && value["favorite"] == favorite
                    && value["applied"].as_bool().is_some_and(|applied| {
                        revision.checked_add(i64::from(applied)) == Some(next)
                    })
                {
                    return Ok(next);
                }
            }
        }
    }
    Err("Favorite change unconfirmed. Refresh the session to check it.".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn favorite_sends_pinned_identity_to_the_owning_host() {
        let id = "11111111-2222-4333-8444-555555555555";
        let target = Target {
            computer: "desk".into(),
            name: "codex/p/title".into(),
            run_id: "run".into(),
            conversation_id: "c".into(),
        };
        let call = invocation(&target, id, true, 3).unwrap();
        assert_eq!(
            call.args,
            [
                "@desk",
                "favorite",
                "codex/p/title",
                "--session-id",
                id,
                "--json"
            ]
        );
        let request: Value = serde_json::from_slice(&call.stdin.unwrap()).unwrap();
        assert_eq!(
            request,
            json!({"session_id":id,"run_id":"run","conversation_id":"c","favorite":true,"expected_revision":3})
        );
        assert!(invocation(&target, "title", true, 3).is_err());
    }
}
