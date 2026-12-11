use super::{change, hgs, send_input, starved_actions, starved_text, Sent};
use crate::state::teams::{
    doorbell,
    model::{SessionRef, StarvedDelivery, StarvedRetry, Team},
    store::{Event, Store},
    working::{self, Urgency},
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::time::Duration;

const FIRST_RETRY: f64 = 60.0;
const LATER_RETRY: f64 = 5.0 * 60.0;
const CHECK_AGAIN: f64 = 5.0 * 60.0;

pub(super) fn retry_due(team: &Team, recipient: &SessionRef, now: f64) -> bool {
    team.starved_retry.as_ref().is_none_or(|retry| &retry.recipient != recipient || now >= retry.at)
}

fn binding(recipient: &SessionRef) -> Option<Value> {
    let read = |args: &[&str]| -> Option<Value> {
        let output = hgs(&recipient.host, args, None, Duration::from_secs(8)).ok()?;
        output.status.success().then_some(())?;
        serde_json::from_slice(&output.stdout).ok()
    };
    let reference = read(&["reference", &recipient.name, "--json"])?;
    if reference["name"] != recipient.name || reference["run_id"] != recipient.run_id
        || reference["conversation_id"] != recipient.conversation_id || reference["archive_id"] != ""
    {
        return None;
    }
    let machine = reference["machine_id"].as_str()?;
    let session_id = match reference["session_id"].as_str().filter(|id| !id.is_empty()) {
        Some(id) => id.to_owned(),
        None => {
            let inspected = read(&["inspect", &recipient.name])?;
            if inspected["run_id"] != recipient.run_id || inspected["conversation_id"] != recipient.conversation_id {
                return None;
            }
            inspected["session_id"].as_str()?.to_owned()
        }
    };
    let provider = recipient.name.split('/').next()?;
    if !crate::state::teams::store::canonical_uuid(machine) || !crate::state::teams::store::canonical_uuid(&session_id)
        || !matches!(provider, "claude" | "codex" | "kimi" | "dsh" | "opencode")
    {
        return None;
    }
    Some(json!({"schema":2, "expected_machine_id":machine, "expected_session_id":session_id,
        "expected_run_id":recipient.run_id, "expected_conversation_id":recipient.conversation_id, "provider":provider}))
}

fn receipt_query(mut identity: Value, recipient: &SessionRef, request_id: &str, prompt: &str) -> Value {
    let input = send_input(recipient, request_id, prompt);
    let bytes = if matches!(identity["provider"].as_str(), Some("dsh" | "opencode")) {
        json!([recipient.name, input]).to_string()
    } else {
        input.to_string()
    };
    identity["native_digest"] = json!(format!("{:x}", Sha256::digest(bytes.as_bytes())));
    identity["message_request_id"] = json!(request_id);
    identity
}

fn receipt_outcome(original: &StarvedDelivery) -> Option<bool> {
    let mut query = original.receipt.clone()?;
    query["request_id"] = json!(uuid::Uuid::new_v4().to_string());
    let session = &original.recipient;
    let response = hgs(&session.host, &["delivery", "receipt", &session.name, "--json"],
        Some(&query), Duration::from_secs(8)).ok()?;
    if !response.status.success() {
        return None;
    }
    let value: Value = serde_json::from_slice(&response.stdout).ok()?;
    let checks = [("request_id", "request_id"), ("message_request_id", "message_request_id"),
        ("machine_id", "expected_machine_id"), ("session_id", "expected_session_id"),
        ("run_id", "expected_run_id"), ("conversation_id", "expected_conversation_id"),
        ("provider", "provider"), ("native_digest", "native_digest")];
    if value["name"] != session.name || checks.iter().any(|(field, expected)| value[*field] != query[*expected]) {
        return None;
    }
    match value["status"].as_str() {
        Some("submitted") => Some(true),
        Some("not_offered") if value["schema"] == 2 && value["proof"] == "native_input_lock" => Some(false),
        _ => None,
    }
}

fn mark_notified(team: &mut Team, events: &mut Vec<Event>, members: &[(String, Option<f64>)], at: f64, sent: bool) {
    let mut named = Vec::new();
    for (id, since) in members {
        if let Some(member) = team.members.iter_mut().find(|member| member.id == *id && &member.starved_since == since) {
            member.starved_told = true;
            named.push(json!({"member":id,"minutes":(((at - since.unwrap_or(at)).max(0.0)) / 60.0).round() as u64}));
        }
    }
    if sent {
        team.starved_digest_at = Some(at);
        let ids: Vec<String> = members.iter().map(|(id, _)| id.clone()).collect();
        let roles: Vec<String> = ids.iter().map(|id| team.role_of(id)).collect();
        let actions = starved_actions(team, &ids).len();
        events.push(Event::new("plan_starved", json!({"members":roles,"idle":named,"actions":actions})));
    }
}

fn settle(store: &mut Store, team_id: &str, original: &StarvedDelivery, delivered: bool, now: f64) -> anyhow::Result<()> {
    store.mutate_working(team_id, |tx, team, events| {
        if team.starved_delivery.as_ref().map(|delivery| &delivery.request_id) != Some(&original.request_id) {
            return Ok(());
        }
        if !working::settle_starved_delivery(tx, &original.request_id, delivered, now)? {
            // Text independently seen by a recipient still belongs to this original.
            team.starved_delivery.as_mut().unwrap().check_at = now + CHECK_AGAIN;
            return Ok(());
        }
        if let Some(member_id) = team.members.iter()
            .find(|member| member.session.as_ref() == Some(&original.recipient)).map(|member| member.id.clone()) {
            working::refresh(tx, team, &member_id, now)?;
        }
        team.starved_delivery = None;
        if delivered {
            team.starved_retry = None;
            mark_notified(team, events, &original.members, original.attempted_at, true);
        } else {
            let delay = if original.first_refusal { FIRST_RETRY } else { LATER_RETRY };
            team.starved_retry = Some(Box::new(StarvedRetry { recipient: original.recipient.clone(), at: now + delay }));
        }
        Ok(())
    })
}

pub(super) fn tell_lead_starved(store: &mut Store, team: &Team, members: &[String]) -> anyhow::Result<()> {
    let Some(team) = store.load(&team.id)? else { return Ok(()) };
    let now = crate::state::now();
    if let Some(original) = &team.starved_delivery {
        if original.receipt.is_none() || now < original.check_at {
            return Ok(());
        }
        if let Some(delivered) = receipt_outcome(original) {
            return settle(store, &team.id, original, delivered, crate::state::now());
        }
        return change(store, &team.id, |team, _| {
            if let Some(pending) = team.starved_delivery.as_mut().filter(|pending| pending.request_id == original.request_id) {
                pending.check_at = crate::state::now() + CHECK_AGAIN;
            }
            Ok(())
        });
    }
    let episodes: Vec<_> = members.iter().filter_map(|id| team.member(id).filter(|member| !member.starved_told)
        .map(|member| (id.clone(), member.starved_since))).collect();
    if episodes.is_empty() {
        return Ok(());
    }
    let ids: Vec<_> = episodes.iter().map(|(id, _)| id.clone()).collect();
    let Some(text) = starved_text(&team, &ids, now) else {
        return change(store, &team.id, |team, events| {
            mark_notified(team, events, &episodes, now, false);
            Ok(())
        });
    };
    let Some(recipient) = team.member(&team.lead).and_then(|member| member.session.as_ref()) else { return Ok(()) };
    if !retry_due(&team, recipient, now)
        || team.starved_digest_at.is_some_and(|at| now - at < super::STARVED_DIGEST_EVERY)
    {
        return Ok(());
    }
    let identity = binding(recipient);
    let original = StarvedDelivery {
        recipient: recipient.clone(),
        request_id: uuid::Uuid::new_v4().to_string(),
        members: episodes,
        attempted_at: now,
        check_at: now + FIRST_RETRY,
        first_refusal: team.starved_retry.as_ref().is_none_or(|retry| &retry.recipient != recipient),
        receipt: None,
    };
    let reserve = |stored: &mut Team, prompt: &str| {
        anyhow::ensure!(stored.starved_delivery.is_none()
            && stored.lead == team.lead
            && stored.member(&stored.lead).and_then(|member| member.session.as_ref()) == Some(recipient)
            && retry_due(stored, recipient, now)
            && stored.starved_digest_at.is_none_or(|at| now - at >= super::STARVED_DIGEST_EVERY)
            && original.members.iter().all(|(id, since)| stored.member(id)
                .is_some_and(|member| &member.starved_since == since && !member.starved_told)),
            "Starved notification changed before send");
        let mut pending = original.clone();
        pending.receipt = identity.clone().map(|identity| receipt_query(identity, recipient, &original.request_id, prompt));
        stored.starved_delivery = Some(Box::new(pending));
        Ok(())
    };
    let outcome = doorbell::post_with_reservation(store, &team.id, &team.lead, recipient, &original.request_id,
        "starved", "zerus", Urgency::Normal, &text, Some(&reserve));
    if let Sent::Uncertain(_) = outcome {
        return Ok(());
    }
    // A failure to reserve never offered a send or established a new original.
    if store.load(&team.id)?.and_then(|team| team.starved_delivery).is_some_and(|pending| pending.request_id == original.request_id) {
        settle(store, &team.id, &original, matches!(outcome, Sent::Delivered), crate::state::now())?;
    }
    Ok(())
}
