//! Hook-derived display summaries. Native workspace metadata never enters this model.
use super::*;

pub(super) fn grouped_active(record: &Value) -> u64 {
    if record["kimi_native_roster"] == true { return 0; }
    let now = super::now();
    record["subagent_groups"]
        .as_object()
        .map(|groups| {
            groups
                .iter()
                .map(|(profile, group)| {
                    // zerus-63rru.93 round 2: a revived Kimi profile child
                    // quiet for the settle period counts as ended at read
                    // time, with no write; the member reads free.
                    if quiet_revived(record, profile, now) {
                        0
                    } else {
                        group["active_count"].as_u64().unwrap_or(0)
                    }
                })
                .sum()
        })
        .unwrap_or(0)
}

/// A Kimi profile child revived by a racing start that has had no event of
/// its own for the settle period (zerus-63rru.93 round 2): read as ended.
pub(super) fn quiet_revived(record: &Value, profile: &str, now: f64) -> bool {
    record["subagents"]
        .get(profile)
        .is_some_and(|child| quiet_revived_child(child, now))
}

/// An unknown child never establishes current work: listings count it as
/// unknown, so it must not keep its parent from Ready either.
pub(super) fn child_working(record: &Value, child: &Value) -> bool {
    child["state"] == "working" && child["display_state"] != "unknown" && (record["kimi_native_roster"] != true
        || child["external"] == true || child["native_roster"] == true)
        // zerus-63rru.93 round 3: a revived Kimi profile child quiet for the
        // settle period counts as ended here too, so settled(), work_remains
        // and every idle-only action see it exactly as the listing does.
        && !quiet_revived_child(child, super::now())
}

/// A child revived by a racing start that has had no event of its own for
/// the settle period: read as ended everywhere.
fn quiet_revived_child(child: &Value, now: f64) -> bool {
    child["revived_at"].as_f64().is_some()
        && child["updated"]
            .as_f64()
            .is_some_and(|at| now - at >= super::journal::REVIVED_KIMI_SETTLE_SECONDS)
}

/// Whether the listing names this child. A Kimi hook names only a profile,
/// so its entry stands for that profile's group; a native roster lists its own.
pub(super) fn listed(record: &Value, child: &Value) -> bool {
    string(record, "agent") != "kimi" || child["external"] == true
        || (record["kimi_native_roster"] == true && child["native_roster"] == true)
}

/// Work that keeps a session from Ready beside its recorded activity: Kimi
/// profile groups, which can outlast the main turn's Stop, open tools and
/// working children. Idle-only actions such as pause, clear and compaction
/// wait for all of it.
pub(super) fn work_remains(record: &Value) -> bool {
    grouped_active(record) > 0
        || record["active_tools"].as_object().is_some_and(|tools| !tools.is_empty())
        || record["subagents"].as_object().is_some_and(|children| {
            children.values().any(|child| child_working(record, child))
        })
}

/// Ready as the listing reports it: the saved activity is idle and no work
/// remains. Clear, compaction and settings share this check, so none
/// of them acts while the listing shows work, and none waits for a Kimi hook
/// entry the native roster has replaced.
pub(super) fn settled(record: &Value) -> bool {
    if work_remains(record) {
        return false;
    }
    // zerus-63rru.93 round 3: a busy activity whose every working child is
    // a quiet revived one reads settled too, so the idle-only actions do not
    // wait for an event that will never come. Any other busy with no work
    // keeps its settled reading as before.
    let quiet_only = record["main_done"].as_bool().unwrap_or(false)
        && string(record, "activity") == "busy"
        && record["subagents"].as_object().is_some_and(|children| {
            children
                .values()
                .any(|child| quiet_revived_child(child, super::now()))
        });
    (string(record, "activity") == "idle" && string(record, "phase") == "idle") || quiet_only
}

/// A live fork can also leave a completed provider failure behind.
pub(super) fn fork_settled(record: &Value) -> bool {
    settled(record) || failed_turn_settled(record)
}

/// Whether a Codex session whose last turn ended in a terminal provider
/// failure reads as settled for pause/switch/fork: a confirmed conversation,
/// no remaining work, and a native completion of the failed turn. A standalone
/// error event or log text never proves the turn ended.
pub(super) fn failed_turn_settled(record: &Value) -> bool {
    record["agent"] == "codex"
        && !string(record, "conversation_id").is_empty()
        && string(record, "expected_id").is_empty()
        && !work_remains(record)
        && provider_errors::completed_failure(record)
}

/// Kimi external hooks expose a profile name, not the Swarm child's identity.
/// Count observed tasks per profile without assigning a Stop to an invented ID.
pub(super) fn observe(record: &mut Value, event: &Value) {
    let kind = string(event, "hook_event_name");
    if string(record, "agent") != "kimi"
        || !["", "main"].contains(&string(event, "agent_id"))
        || !["SubagentStart", "SubagentStop"].contains(&kind)
    {
        return;
    }
    let profile = journal::clipped(&event["agent_name"], 160);
    if profile.is_empty() {
        return;
    }
    if record.as_object_mut().unwrap().remove("kimi_native_roster") == Some(json!(true)) {
        // Native completions need not have emitted profile Stop hooks, so the
        // old profile totals lose authority when a newer hook beats the catalog.
        record["subagent_groups_complete"] = json!(false);
    }
    if record.get("subagent_groups_complete").is_none() {
        record["subagent_groups_complete"] = json!(record["subagents"]
            .as_object()
            .is_none_or(|children| children.is_empty()));
    }
    let mut groups = record["subagent_groups"]
        .as_object()
        .cloned()
        .unwrap_or_default();
    if !groups.contains_key(&profile) && groups.len() >= 64 {
        record["subagent_groups_complete"] = json!(false);
        return;
    }
    let group = groups.entry(profile.clone()).or_insert_with(|| {
        json!({"label":profile,
        "active_count":0,"completed_count":0,"total_count":0})
    });
    let active = group["active_count"].as_u64().unwrap_or(0);
    if kind == "SubagentStart" {
        group["active_count"] = json!(active + 1);
        group["total_count"] = json!(group["total_count"].as_u64().unwrap_or(0) + 1);
        let detail = journal::clipped(&event["prompt"], 240);
        if !detail.is_empty() {
            group["detail"] = json!(detail);
        }
    } else {
        group["active_count"] = json!(active.saturating_sub(1));
        group["completed_count"] = json!(group["completed_count"].as_u64().unwrap_or(0) + 1);
        if active == 0 {
            record["subagent_groups_complete"] = json!(false);
            group["total_count"] = json!(group["total_count"].as_u64().unwrap_or(0) + 1);
        }
    }
    group["updated"] = json!(now());
    record["subagent_groups"] = json!(groups);
}

pub(super) fn unavailable() -> Value {
    json!({"subagent_source":"unavailable","subagent_counts_complete":false,
        "subagent_active_count":null,"subagent_completed_count":null,"subagent_total_count":null,
        "subagent_previews":[],"activity_summary":"Status unavailable","activity_detail":""})
}

fn children(record: &Value) -> Value {
    let mut result = unavailable();
    let observed = record["last_event_at"].as_f64().unwrap_or(0.0) > 0.0;
    let children = record["subagents"].as_object();
    let groups = record["subagent_groups"].as_object();
    let native_kimi = record["kimi_native_roster"] == true;
    let profiles = string(record, "agent") == "kimi" && !native_kimi
        && (groups.is_some() || children.is_some_and(|children| !children.is_empty()));
    let external = children.is_some_and(|c| c.values().any(|v| v["external"] == true));
    if profiles && !external {
        result["subagent_source"] = json!("hook_profiles");
        result["subagent_counts_complete"] = json!(record["subagent_groups_complete"] == true);
        result["subagent_groups_complete"] = json!(record["subagent_groups_complete"] == true);
        let Some(groups) = groups else {
            return result;
        };
        let now = super::now();
        let mut previews:Vec<_>=groups.iter().filter(|(profile,group)|group["active_count"].as_u64().unwrap_or(0)>0 && !quiet_revived(record, profile, now))
            .map(|(profile,group)|json!({"id":format!("profile:{profile}"),"label":profile,
                "state":"working","detail":journal::clipped(&group["detail"],240),"current_tool":"","group":true,
                "active_count":group["active_count"],"completed_count":group["completed_count"],
                "total_count":group["total_count"],"updated":group["updated"]})).collect();
        newest(&mut previews);
        for (key, field) in [
            ("active_count", "subagent_active_count"),
            ("completed_count", "subagent_completed_count"),
            ("total_count", "subagent_total_count"),
        ] {
            result[field] = json!(groups
                .iter()
                .map(|(profile, g)| {
                    let settled = quiet_revived(record, profile, now);
                    match key {
                        "active_count" if settled => 0,
                        "completed_count" if settled => {
                            g[key].as_u64().unwrap_or(0).saturating_add(1)
                        }
                        _ => g[key].as_u64().unwrap_or(0),
                    }
                })
                .sum::<u64>());
        }
        result["subagent_previews"] = json!(previews);
        result["subagent_process_unknown_count"] = json!(0);
        return result;
    }
    if !observed && children.is_none_or(|children| children.is_empty()) {
        return result;
    }
    let mut active = 0;
    let mut completed = if native_kimi { 0 } else { record["subagents_completed_pruned"].as_u64().unwrap_or(0) };
    let mut unknown = record["subagents_ended_pruned"].as_u64().unwrap_or(0);
    let mut previews = Vec::new();
    let mut roster = serde_json::Map::new();
    if let Some(children) = children {
        for (id, child) in children {
            if !listed(record, child) {
                continue;
            }
            roster.insert(id.clone(), json!({"name":string(child,"name"),
                "state":string(child,"state"),"display_state":child["display_state"],"attention_id":child["attention_id"],
                "provider":child.get("provider").unwrap_or(&record["agent"]),"external":child["external"],"model":child["model"],"reply_id":child["reply_id"],
                "detail":journal::clipped(&child["detail"],240),
                "current_tool":string(child,"current_tool"),"updated":child["updated"],
                "completion_source":child["completion_source"],"tracking_evidence":child["tracking_evidence"],"process_state":child["process_state"]}));
            let state = if string(child, "display_state") == "unknown" {
                "unknown"
            } else {
                string(child, "state")
            };
            match state {
                "working" => active += 1,
                "finished" => completed += 1,
                _ => unknown += 1,
            }
            if state != "finished" {
                previews.push(json!({"id":id,"label":string(child,"name"),"state":state,
                "detail":journal::clipped(&child["detail"],240),"current_tool":string(child,"current_tool"),"updated":child["updated"]}));
            }
        }
    }
    newest(&mut previews);
    if profiles && external {
        if let Some(groups) = groups {
            active += groups
                .values()
                .map(|g| g["active_count"].as_u64().unwrap_or(0))
                .sum::<u64>();
            completed += groups
                .values()
                .map(|g| g["completed_count"].as_u64().unwrap_or(0))
                .sum::<u64>();
        }
    }
    result["subagent_source"] = json!(if native_kimi {
        "kimi_native"
    } else if profiles && external {
        "mixed_hooks"
    } else {
        "hooks"
    });
    // zerus-63rru.68 round 2: the legacy flag keeps its exact old combined
    // meaning for every unchanged reader (Android and iOS childCount, the
    // client core); the new field is the profile groups' own completeness,
    // purely additive, read only by the Teams fleet's MayRunNow sources.
    result["subagent_counts_complete"] = json!(
        unknown == 0
            && (!profiles || groups.is_none() || record["subagent_groups_complete"] == true)
    );
    result["subagent_groups_complete"] = json!(
        !profiles || groups.is_none() || record["subagent_groups_complete"] == true
    );
    result["subagent_active_count"] = json!(active);
    result["subagent_completed_count"] = json!(completed);
    result["subagent_unknown_count"] = json!(unknown);
    result["subagent_total_count"] = json!(active + completed + unknown);
    result["subagent_previews"] = json!(previews);
    result["subagents"] = json!(roster);
    // The counts stay numeric for every reader; this separate number says how
    // many listed children may still run but cannot be bound, which the Teams
    // reader treats as unsettled. Other readers ignore it.
    let unbound = children.map_or(0, |children| {
        children
            .values()
            .filter(|child| listed(record, child) && child["process_unknown"] == true)
            .count()
    });
    result["subagent_process_unknown_count"] = json!(unbound);
    result
}

fn newest(previews: &mut Vec<Value>) {
    previews.sort_by(|a, b| {
        b["updated"]
            .as_f64()
            .unwrap_or(0.0)
            .total_cmp(&a["updated"].as_f64().unwrap_or(0.0))
            .then_with(|| string(a, "id").cmp(string(b, "id")))
    });
    previews.truncate(6);
    for preview in previews {
        preview.as_object_mut().unwrap().remove("updated");
    }
}

/// Apply only the display label after the caller has observed its questions.
/// Phase, attention identity, work and answer authority remain the caller's.
pub(super) fn pending_input_summary(output: &mut Value, pending: bool) {
    // This specific label also identifies a request only the person may answer.
    if pending && output["phase"] == "input" && output["activity_summary"] != "Sign in required" {
        output["activity_summary"] = json!("Needs attention");
    }
}

pub(super) fn summary(
    record: &Value,
    activity: &Value,
    current_tool: &str,
    tool_detail: &str,
) -> Value {
    let mut result = children(record);
    let live = string(activity, "runtime_state") == "live";
    if !live {
        let active = result["subagent_active_count"].as_u64().unwrap_or(0);
        if active > 0 {
            result["subagent_active_count"] = json!(0);
            result["subagent_unknown_count"] = json!(result["subagent_unknown_count"].as_u64().unwrap_or(0)+active);
            result["subagent_counts_complete"] = json!(false);
        }
        for child in result["subagents"].as_object_mut().into_iter().flat_map(|children|children.values_mut()) {
            if child["state"] == "working" {child["display_state"] = json!("unknown");}
        }
        for child in result["subagent_previews"].as_array_mut().into_iter().flatten() {
            if child["state"] == "working" {child["state"] = json!("unknown");}
        }
    }
    let busy = live && string(activity, "activity") == "busy";
    let phase = string(activity, "phase");
    let label = if !live {
        if record["state"] == "archived" {
            "Archived"
        } else if record["paused"] == true {
            "Paused"
        } else {
            "Stopped"
        }
    } else {
        match (string(activity, "activity"), phase) {
            (_, "approval") => "Waiting for approval",
            (_, "input") => "Waiting for input",
            (_, "compacting") => "Compacting context",
            (_, "interrupted") => "Interrupted",
            (_, "error") => "Needs attention",
            ("idle", _) => "Ready",
            ("busy", _) => "Working",
            _ => "Status unavailable",
        }
    };
    result["activity_summary"] = json!(if busy
        && !current_tool.is_empty()
        && !["approval", "input", "compacting"].contains(&phase)
    {
        current_tool
    } else {
        label
    });
    result["activity_detail"] = json!(if busy && !tool_detail.is_empty() {
        tool_detail.to_owned()
    } else if busy {
        journal::clipped(&record["prompt"], 240)
    } else {
        String::new()
    });
    result
}

/// A Ready Kimi session whose native roster replaced the profile hooks. A
/// missed profile Stop left the hook entry working and its group counted;
/// neither is work any more, and the listing reports the session Ready.
#[cfg(test)]
pub(super) fn stale_hook_child() -> Value {
    json!({"agent":"kimi","run_id":"run","conversation_id":"conversation","activity":"idle","phase":"idle",
        "main_done":true,"active_tools":{},"kimi_native_roster":true,
        "subagent_groups":{"coder":{"label":"coder","active_count":1,"completed_count":0,"total_count":1}},
        "subagents":{"coder":{"name":"coder","state":"working"},
            "agent-1":{"name":"agent-1","state":"finished","native_roster":true}}})
}

/// `stale_hook_child` with work the listing still shows. Each case keeps
/// every idle-only action waiting.
#[cfg(test)]
pub(super) fn remaining_work() -> Vec<(&'static str, Value)> {
    let changed = |change: &dyn Fn(&mut Value)| {
        let mut record = stale_hook_child();
        change(&mut record);
        record
    };
    vec![
        ("working native child", changed(&|r| r["subagents"]["agent-1"]["state"] = json!("working"))),
        ("working external child", changed(&|r| {
            r["subagents"]["helper"] = json!({"name":"helper","state":"working","external":true});
        })),
        ("open tool", changed(&|r| r["active_tools"] = json!({"a":{"name":"Bash","started":1.0}}))),
        ("main turn", changed(&|r| { r["activity"] = json!("busy"); r["phase"] = json!("working"); })),
        ("approval", changed(&|r| { r["activity"] = json!("busy"); r["phase"] = json!("approval"); })),
        ("question", changed(&|r| { r["activity"] = json!("busy"); r["phase"] = json!("input"); })),
        ("compaction", changed(&|r| { r["activity"] = json!("busy"); r["phase"] = json!("compacting"); })),
        // Without the native roster the profile hooks keep their authority.
        ("profile group", changed(&|r| {
            r.as_object_mut().unwrap().remove("kimi_native_roster");
            r["subagents"]["coder"]["state"] = json!("finished");
        })),
        ("hook child", changed(&|r| {
            r.as_object_mut().unwrap().remove("kimi_native_roster");
            r["subagent_groups"]["coder"]["active_count"] = json!(0);
        })),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_input_summary_is_provider_independent_and_changes_only_the_label() {
        for agent in ["claude", "codex", "kimi", "dsh", "opencode"] {
            for earlier in ["Working", "Ready", "Bash", "Waiting for input"] {
                let before = json!({"agent":agent,"activity_summary":earlier,"phase":"input",
                    "activity":"busy","attention_id":"question","process_work":{"count":1},
                    "run_id":"run","conversation_id":"conversation","pending_questions":[{"can_answer":false}]});
                let mut expected = before.clone();
                expected["activity_summary"] = json!("Needs attention");
                let mut shown = before.clone();
                pending_input_summary(&mut shown, true);
                assert_eq!(shown, expected);
                let mut unknown = before.clone();
                pending_input_summary(&mut unknown, false);
                assert_eq!(unknown, before);
                let mut sign_in = before.clone();
                sign_in["activity_summary"] = json!("Sign in required");
                let original = sign_in.clone();
                pending_input_summary(&mut sign_in, true);
                assert_eq!(sign_in, original);
                for phase in ["approval", "error", "working", "compacting", "idle", "ended"] {
                    let mut shown = before.clone();
                    shown["phase"] = json!(phase);
                    let original = shown.clone();
                    pending_input_summary(&mut shown, true);
                    assert_eq!(shown, original, "{agent}: {phase}");
                }
            }
        }
    }
    #[test]
    fn a_replaced_kimi_hook_child_is_no_work_and_listed_work_remains() {
        let stale = stale_hook_child();
        assert!(!work_remains(&stale) && settled(&stale));
        assert!(lifecycle::pausable(&stale, || false));
        let summary = summary(&stale, &json!({"runtime_state":"live","activity":"idle","phase":"idle"}), "", "");
        assert_eq!((&summary["subagent_active_count"], &summary["activity_summary"]), (&json!(0), &json!("Ready")));
        for (case, record) in remaining_work() {
            assert!(!settled(&record), "{case}");
            assert!(!lifecycle::pausable(&record, || false), "{case}");
        }
    }

    #[test]
    fn a_completed_codex_failure_allows_lifecycle_actions_without_ready() {
        let temp = tempfile::tempdir().unwrap();
        let conversation = uuid::Uuid::new_v4().to_string();
        let path = temp.path().join(format!("rollout-{conversation}.jsonl"));
        let header = json!({"type":"session_meta","payload":{"id":conversation}});
        let failure = json!({"type":"event_msg","timestamp":"1970-01-01T00:01:40Z",
            "payload":{"type":"task_complete","turn_id":"failed-turn","message":"You've hit your usage limit",
                "error":{"message":"You've hit your usage limit"}}});
        std::fs::write(&path, format!("{header}\n{failure}\n")).unwrap();
        let record = json!({"agent":"codex","conversation_id":conversation,"transcript":path,
            "turn_started":90.0,"last_main_progress_at":90.0,"phase":"error","activity":"attention",
            "main_done":true,"active_tools":{},"subagents":{}});
        assert!(provider_errors::completed_failure(&record));
        assert!(failed_turn_settled(&record));
        assert!(!settled(&record));
        assert!(fork_settled(&record));
        assert!(lifecycle::pausable(&record, || false));
        // A genuinely busy turn (running a tool, no completed native failure)
        // still refuses pause and the idle-only actions.
        let mut busy = record.clone();
        busy["phase"] = json!("working");
        busy["activity"] = json!("busy");
        busy["active_tools"] = json!({"a":{"name":"Bash","started":1.0}});
        busy["last_main_progress_at"] = json!(101.0);
        assert!(!settled(&busy));
        assert!(!fork_settled(&busy));
        assert!(!lifecycle::pausable(&busy, || false));
    }
}
