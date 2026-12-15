//! The writes of `hgs team`. Every one builds the operation envelope the store
//! defines and lets the store decide authority; the CLI only refuses a command
//! whose actor kind is wrong before any request is read.
use super::actor::{self, Caller};
use super::input;
use super::{request_input, storage};
use crate::config::Config;
use crate::teams::ops::{self, Actor, Reply, Request};
use crate::teams::person::CliPerson;
use crate::teams::store::Store;
use serde_json::{json, Map, Value};
use zerus_team_plan::problem::code;
use zerus_team_plan::Problem;

/// The operation a command names. The command line, not the request, chooses
/// the operation; `create` is its own function because it reads the catalog.
pub(super) fn variant(command: &str) -> Option<&'static str> {
    Some(match command {
        "set-phase-barrier" => "set_phase_barrier",
        "pause-phase" => "pause_phase",
        "resume-phase" => "resume_phase",
        "move-phase" => "move_phase",
        "set-phase-acceptance" => "set_phase_acceptance",
        "send-back-phase" => "send_back_phase",
        "submit-phase-corrections" => "submit_phase_corrections",
        "edit-phase-corrections" => "edit_phase_corrections",
        "approve-phase-corrections" => "approve_phase_corrections",
        "reject-phase-corrections" => "reject_phase_corrections",
        "undo-phase-correction-rejection" => "undo_phase_correction_rejection",
        "approve-phase" => "approve_phase",
        "reject-phase" => "reject_phase",
        "undo-reject-phase" => "undo_reject_phase",
        "accept-phase" => "accept_phase",
        "submit-draft-phase" => "submit_draft_phase",
        "edit-draft-phase" => "edit_draft_phase",
        "add-member" => "add_member",
        "lead-add-member" => "lead_add_member",
        "swap-member" => "swap_member",
        "rename-team" => "rename_team",
        "set-goal" => "set_goal",
        "settings" => "change_settings",
        "advance-base" => "advance_base",
        "validation-settings" => "set_validation_config",
        "pause" => "pause",
        "resume" => "resume",
        "stop" => "stop",
        "archive" => "archive",
        "decide" => "decide_card",
        "admit" => "admit",
        "route" => "route",
        "set-deps" => "set_deps",
        "accept" => "accept",
        "return" => "return",
        "reassign" => "reassign",
        "hold" => "hold",
        "release" => "release",
        "cancel" => "cancel",
        "reply" => "reply",
        "reply-to-person" => "reply_to_person",
        "acknowledge-note" => "acknowledge_lead_note",
        "ask" => "ask",
        "ask-owner" => "ask_owner",
        "ask-routine" => "ask_routine",
        "review-verdict" => "review_verdict",
        "verdict" => "verdict",
        "record-land" => "record_land",
        "land-verdict" => "land_verdict",
        "pause-member" => "pause_member",
        "resume-member" => "resume_member",
        "stop-member" => "stop_member",
        "archive-member" => "archive_member",
        _ => return None,
    })
}

/// One operation command, or `not_found` for a word no package implements.
pub(super) fn run(
    config: &Config,
    caller: &Caller,
    command: &str,
    args: &[String],
    provided: Option<&str>,
    person: Option<&CliPerson>,
) -> Result<Value, Problem> {
    let variant = variant(command).ok_or_else(|| super::unknown(command))?;
    if !args.is_empty() {
        return Err(input::usage(format!(
            "{command} takes only its JSON request on stdin"
        )));
    }
    let mut store = actor::open(config, person)?;
    let identity = actor::resolve_admitted(&store, caller, person)?;
    if command == "advance-base" {
        actor::person_only(&identity, command)?;
    }
    if matches!(
        command,
        "ask"
            | "ask-owner"
            | "ask-routine"
            | "review-verdict"
            | "verdict"
            | "record-land"
            | "land-verdict"
    ) {
        actor::member_session(&identity, command)?;
    }
    let request = build(variant, &request_input(provided)?)?;
    let reply = apply(&mut store, &identity.actor, &request, config, person)?;
    reply_view(&identity.actor, &request.team, &reply)
}

/// `hgs team create --template ID`: the template comes from the catalog, the
/// rest of the team from the request. It records the team and launches nothing.
pub(super) fn apply(
    store: &mut Store,
    actor: &Actor,
    request: &Request,
    config: &Config,
    person: Option<&CliPerson>,
) -> Result<Reply, Problem> {
    match person {
        Some(proof) => {
            ops::apply_with_cli_person(store, actor, request, input::now_ms(), config, proof)
        }
        None => ops::apply_with_config(store, actor, request, input::now_ms(), Some(config)),
    }
}

/// The request is the operation's own fields plus the envelope; it never names
/// its actor and never chooses the operation.
pub(super) fn build(variant: &str, text: &str) -> Result<Request, Problem> {
    let mut fields = input::object(text)?;
    refuse_operation_word(&fields)?;
    if variant == "change_settings" {
        if let Some(value) = fields
            .get("settings")
            .filter(|s| s["delegations"].get("autonomy").is_some())
        {
            // The old schema permits sparse catalog defaults. An autonomy
            // edit must carry the person's other settings unchanged unless
            // they explicitly submitted different values.
            let settings: zerus_team_plan::model::Settings = serde_json::from_value(value.clone())
                .map_err(|error| input::serde_problem(error.to_string()))?;
            if serde_json::to_value(settings).map_err(storage)? != *value {
                return Err(input::invalid(
                    "Include all current team settings when changing autonomy.",
                ));
            }
        }
    }
    fields.insert("op".into(), json!(variant));
    serde_json::from_value(Value::Object(fields))
        .map_err(|error| input::serde_problem(error.to_string()))
}

pub(super) fn refuse_operation_word(fields: &Map<String, Value>) -> Result<(), Problem> {
    if !fields.contains_key("op") {
        return Ok(());
    }
    Err(Problem::new(
        code::UNKNOWN_FIELD,
        "The request has an unknown field: op; the command names the operation.",
    )
    .with_refs(["op"]))
}

/// One reply in the shape every `hgs team` write uses: the store's own reply,
/// the team it was about, and the actor it was recorded for.
pub(super) fn reply_view(actor: &Actor, team: &str, reply: &Reply) -> Result<Value, Problem> {
    let mut value = serde_json::to_value(reply).map_err(storage)?;
    if let Some(object) = value.as_object_mut() {
        object.insert("actor".into(), actor::view(actor));
        object.insert("team".into(), json!(team));
    }
    Ok(value)
}
