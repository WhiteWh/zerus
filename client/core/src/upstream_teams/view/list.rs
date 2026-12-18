//! The team list and what waits for the person, projected from one page of
//! package 5's replies.
use super::*;
use std::collections::HashSet;

/// The most pairs a card's parameters carry: the service writer's bound.
const PARAMETERS_MAX: usize = 8;
/// The longest parameter value in characters: the service writer's bound.
const PARAMETER_CHARS: usize = 256;

/// The teams of the reply's `rows`, at most [`LIST_KEPT`].
pub fn list(reply: &Value) -> TeamList {
    let rows = array(reply, "rows");
    let teams = rows
        .iter()
        .take(LIST_KEPT)
        .map(|row| TeamSummary {
            id: name(row, "id"),
            project: name(row, "project"),
            name: text(row, "name", 256),
            status: name(row, "status"),
            lead: name(row, "lead"),
            home: name(row, "home"),
            revision: count(row, "revision"),
            lead_notices: count(row, "lead_notices"),
            lead_session: lead_session(row),
            member_sessions: member_sessions(row),
            progress: row
                .get("progress")
                .filter(|value| value.is_object())
                .map(progress),
        })
        .collect();
    TeamList {
        teams,
        truncated: rows.len() > LIST_KEPT,
        next: next_cursor(reply),
        after: None,
    }
}

pub(in crate::upstream_teams) fn card_item(row: &Value) -> Option<WaitingItem> {
    let team = name(row, "team");
    let card = row.get("seq").and_then(Value::as_u64)?;
    let choice = row
        .get("choice")
        .and_then(|v| serde_json::from_value::<zerus_team_plan::choice::View>(v.clone()).ok())
        .filter(|c| {
            row["kind"] == "implementation_choice"
                && match (row["state"].as_str(), c.state.as_str()) {
                    (Some("open"), "waiting" | "manual") => row["decision"].is_null(),
                    (Some("closed"), "answered") => {
                        row["decision"].as_str() == c.chosen_id.as_deref()
                    }
                    (Some("closed"), "superseded") => row["decision"] == "stale",
                    _ => false,
                }
                && c.consistent()
                && c.card == card
                && row["node"] == c.node
                && row["created_ms"] == c.opened_ms
                && super::super::read::valid_team(&c.task_uuid)
                && super::super::read::valid_team(&c.attempt)
                && row["decisions"]
                    .as_array()
                    .is_some_and(|ids| ids.iter().eq(c.display.options.iter().map(|o| &o.id)))
        });
    Some(WaitingItem {
        choice,
        decision: row
            .get("decision")
            .and_then(Value::as_str)
            .filter(|value| *value == "acknowledged" && row["kind"] == "person_note_to_lead")
            .map(str::to_owned),
        id: format!("{team}:{card}"),
        team,
        card,
        kind: name(row, "kind"),
        node: row.get("node").and_then(Value::as_u64),
        text: text(row, "text", TEXT_CHARS),
        state: name(row, "state"),
        by: row
            .get("actor")
            .map(|actor| name(actor, "person"))
            .unwrap_or_default(),
        created_ms: row.get("created_ms").and_then(Value::as_i64).unwrap_or(0),
        decisions: decisions(row),
        notes: service_notes(row),
        parameters: parameters(row.get("parameters")),
        phase_reference: row
            .get("phase_reference")
            .and_then(|v| serde_json::from_value::<PhaseReference>(v.clone()).ok())
            .filter(|v| {
                v.phase > 0 && v.generation > 0 && matches!(v.purpose.as_str(), "review" | "accept")
            }),
    })
}

/// The row's card parameters in the three states the window tells apart
/// (zerus-63rru.34, F6): `None` when the field is missing or null,
/// [`CardParameters::Pairs`] when it is the service writer's bounded list, and
/// [`CardParameters::Invalid`] for anything else. Invalid metadata is never
/// dropped, cut or normalized here: doing so would let the window substitute a
/// value for a row the writer's bounds refuse.
fn parameters(raw: Option<&Value>) -> Option<CardParameters> {
    let raw = raw?;
    if raw.is_null() {
        return None;
    }
    let Some(pairs) = raw.as_array() else {
        return Some(CardParameters::Invalid);
    };
    if pairs.len() > PARAMETERS_MAX {
        return Some(CardParameters::Invalid);
    }
    let mut kept = Vec::with_capacity(pairs.len());
    let mut keys = HashSet::with_capacity(pairs.len());
    for pair in pairs {
        let Some(pair) = pair.as_array().filter(|pair| pair.len() == 2) else {
            return Some(CardParameters::Invalid);
        };
        let (Some(key), Some(value)) = (pair[0].as_str(), pair[1].as_str()) else {
            return Some(CardParameters::Invalid);
        };
        if !valid_parameter(key, value) || !keys.insert(key) {
            return Some(CardParameters::Invalid);
        }
        kept.push((key.to_owned(), value.to_owned()));
    }
    Some(CardParameters::Pairs(kept))
}

/// The service writer's bounds, repeated here because the core does not depend
/// on the root's sentence rules: a nonempty `[a-z_]` key, a nonempty value of
/// at most [`PARAMETER_CHARS`] characters, and no character that ends a line,
/// acts on a terminal or reorders the text.
fn valid_parameter(key: &str, value: &str) -> bool {
    !key.is_empty()
        && key.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
        && !value.trim().is_empty()
        && value.chars().count() <= PARAMETER_CHARS
        && !value.chars().any(forbidden)
}

/// A character the service's sentences refuse: a control character, a line or
/// paragraph separator, or a bidirectional embedding, override or isolate.
fn forbidden(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{2028}' | '\u{2029}')
        || matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// The reply's open owner cards, at most [`PAGE`]. A service from before
/// lead contact can also list the two passive card kinds that belong in Cards.
pub fn waiting(reply: &Value) -> WaitingView {
    let rows = array(reply, "rows");
    WaitingView {
        items: rows
            .iter()
            .take(PAGE)
            .filter(|row| {
                !matches!(
                    row["kind"].as_str(),
                    Some("person_note_to_lead" | "lead_note_ack")
                )
            })
            .filter_map(card_item)
            .collect(),
        next: next_cursor(reply),
        after: None,
    }
}

fn progress(row: &Value) -> TeamProgress {
    let flag = |key: &str| row.get(key).and_then(Value::as_bool).unwrap_or(false);
    TeamProgress {
        tasks: count(row, "tasks").min(1000),
        accepted: count(row, "accepted").min(1000),
        questions: count(row, "questions").min(1000),
        members: count(row, "members").min(1000),
        phases: count(row, "phases").min(1000),
        phases_done: count(row, "phases_done").min(1000),
        stuck: flag("stuck"),
        tasks_more: flag("tasks_more"),
        accepted_more: flag("accepted_more"),
        questions_more: flag("questions_more"),
        members_more: flag("members_more"),
        phases_more: flag("phases_more"),
        phases_done_more: flag("phases_done_more"),
    }
}
