use serde_json::json;
use zerus_workflow::problem::code;
use zerus_workflow::step::Status;
use zerus_workflow::*;

fn fixture() -> Definition {
    serde_json::from_str(include_str!("../fixtures/measurement-loop.json")).unwrap()
}

fn report(node: &str, outcome: &str, result: serde_json::Value) -> Report {
    Report {
        node: node.into(),
        outcome: outcome.into(),
        result,
    }
}

fn waits_at(next: &Next) -> &str {
    match next {
        Next::Wait { node, .. } => node,
        other => panic!("expected a waiting step, got {other:?}"),
    }
}

fn codes(def: &Definition) -> Vec<(String, Option<String>)> {
    validate(def)
        .into_iter()
        .map(|p| (p.code, p.node))
        .collect()
}

#[test]
fn the_fixture_is_valid_and_round_trips() {
    let def = fixture();
    assert_eq!(validate(&def), vec![]);
    let text = serde_json::to_string(&def).unwrap();
    assert_eq!(serde_json::from_str::<Definition>(&text).unwrap(), def);
}

#[test]
fn the_detection_rule_is_both_thresholds() {
    let def = fixture();
    let (state, next) = start(&def).unwrap();
    assert_eq!(waits_at(&next), "measure");
    assert_eq!(state.iterations["measure-loop"], 1);
    // 5 ms of a 40 ms interval qualifies; 4 ms does not (plan section 3).
    let (_, next) = advance(
        &def,
        &state,
        &report("measure", "ok", json!({"interval_ms": 40, "share": 0.125})),
    )
    .unwrap();
    assert_eq!(waits_at(&next), "fix");
    let (_, next) = advance(
        &def,
        &state,
        &report("measure", "ok", json!({"interval_ms": 40, "share": 0.10})),
    )
    .unwrap();
    assert_eq!(waits_at(&next), "review");
    // A missing field never satisfies a condition.
    let (_, next) = advance(
        &def,
        &state,
        &report("measure", "ok", json!({"share": 0.5})),
    )
    .unwrap();
    assert_eq!(waits_at(&next), "review");
}

#[test]
fn a_loop_counts_iterations_and_exits_at_its_cap() {
    let def = fixture();
    let hot = json!({"interval_ms": 50, "share": 0.3});
    let (mut state, mut next) = start(&def).unwrap();
    for iteration in 1..=3 {
        assert_eq!(waits_at(&next), "measure");
        assert_eq!(state.iterations["measure-loop"], iteration);
        (state, _) = advance(&def, &state, &report("measure", "ok", hot.clone())).unwrap();
        (state, next) = advance(&def, &state, &report("fix", "done", json!({}))).unwrap();
    }
    // The fourth iteration would pass the cap: the loop exits to review.
    assert_eq!(waits_at(&next), "review");
    assert!(
        state.iterations.is_empty(),
        "leaving the loop ends its frame"
    );
    // Re-entering from outside starts a fresh frame.
    let (state, next) = advance(&def, &state, &report("review", "again", json!({}))).unwrap();
    assert_eq!(waits_at(&next), "measure");
    assert_eq!(state.iterations["measure-loop"], 1);
    let (state, next) = advance(
        &def,
        &state,
        &report("measure", "ok", json!({"interval_ms": 10, "share": 0.0})),
    )
    .unwrap();
    let (state, next) =
        advance(&def, &state, &report(waits_at(&next), "accept", json!({}))).unwrap();
    assert_eq!(
        next,
        Next::Finished {
            node: "finish".into()
        }
    );
    assert_eq!(state.status, Status::Finished);
}

#[test]
fn a_report_for_another_step_or_outcome_changes_nothing() {
    let def = fixture();
    let (state, _) = start(&def).unwrap();
    let wrong_step = advance(&def, &state, &report("fix", "done", json!({}))).unwrap_err();
    assert_eq!(wrong_step.code, code::NOT_WAITING);
    let wrong_outcome = advance(&def, &state, &report("measure", "accept", json!({}))).unwrap_err();
    assert_eq!(wrong_outcome.code, code::OUTCOME);
}

#[test]
fn an_exhausted_loop_can_hold_for_the_person() {
    let mut def = fixture();
    for node in &mut def.nodes {
        if let NodeKind::Loop {
            max_iterations,
            on_exhausted,
        } = &mut node.kind
        {
            *max_iterations = 1;
            *on_exhausted = OnExhausted::AskPerson;
        }
    }
    def.edges.retain(|edge| edge.outcome != "exit");
    assert_eq!(validate(&def), vec![]);
    let (state, _) = start(&def).unwrap();
    let (state, next) = advance(&def, &state, &report("measure", "failed", json!({}))).unwrap();
    assert!(matches!(next, Next::AskPerson { ref node, .. } if node == "measure-loop"));
    assert_eq!(state.status, Status::Held);
    assert_eq!(
        advance(&def, &state, &report("measure", "ok", json!({})))
            .unwrap_err()
            .code,
        code::NOT_WAITING
    );
}

#[test]
fn a_nested_loop_restarts_its_counter_in_each_outer_iteration() {
    let def: Definition = serde_json::from_value(json!({
        "schema": 1,
        "nodes": [
            {"id": "s", "kind": {"type": "start"}},
            {"id": "outer", "kind": {"type": "loop", "max_iterations": 2, "on_exhausted": "exit"}},
            {"id": "inner", "parent": "outer", "kind": {"type": "loop", "max_iterations": 2, "on_exhausted": "exit"}},
            {"id": "try", "parent": "inner", "kind": {"type": "agent", "role": "r", "outcomes": ["again"]}},
            {"id": "f", "kind": {"type": "finish"}}
        ],
        "edges": [
            {"from": "s", "outcome": "next", "to": "outer"},
            {"from": "outer", "outcome": "enter", "to": "inner"},
            {"from": "outer", "outcome": "exit", "to": "f"},
            {"from": "inner", "outcome": "enter", "to": "try"},
            {"from": "inner", "outcome": "exit", "to": "outer"},
            {"from": "try", "outcome": "again", "to": "inner"}
        ]
    }))
    .unwrap();
    assert_eq!(validate(&def), vec![]);
    let (mut state, mut next) = start(&def).unwrap();
    let mut seen = Vec::new();
    while let Next::Wait { .. } = next {
        seen.push((state.iterations["outer"], state.iterations["inner"]));
        (state, next) = advance(&def, &state, &report("try", "again", json!({}))).unwrap();
    }
    assert_eq!(seen, [(1, 1), (1, 2), (2, 1), (2, 2)]);
    assert_eq!(next, Next::Finished { node: "f".into() });
}

#[test]
fn validation_names_the_affected_step() {
    let mut def = fixture();
    def.edges
        .retain(|edge| !(edge.from == "fix" && edge.outcome == "blocked"));
    assert_eq!(
        codes(&def),
        [(code::OUTCOME_ROUTE.into(), Some("fix".into()))]
    );

    let mut def = fixture();
    def.edges.push(Edge {
        from: "start".into(),
        outcome: "next".into(),
        to: "review".into(),
    });
    assert!(codes(&def).contains(&(code::OUTCOME_ROUTE.into(), Some("start".into()))));

    // Only the loop itself enters its body.
    let mut def = fixture();
    def.edges
        .iter_mut()
        .find(|edge| edge.from == "review" && edge.outcome == "again")
        .unwrap()
        .to = "fix".into();
    assert!(codes(&def).contains(&(code::LOOP_EDGE.into(), Some("review".into()))));

    let mut def = fixture();
    def.nodes[2].id = "Measure!".into();
    assert_eq!(codes(&def)[0].0, code::BAD_ID);

    let mut def = fixture();
    def.schema = 2;
    assert_eq!(codes(&def), [(code::SCHEMA.into(), None)]);
}

#[test]
fn a_step_without_a_path_to_finish_is_refused() {
    let mut def = fixture();
    // Review can only go back into the loop, and the loop has no exit edge.
    def.edges
        .iter_mut()
        .find(|edge| edge.from == "review" && edge.outcome == "accept")
        .unwrap()
        .to = "measure-loop".into();
    let found = codes(&def);
    assert!(
        found.contains(&(code::NO_EXIT.into(), Some("review".into()))),
        "{found:?}"
    );
    assert!(
        found.contains(&(code::UNREACHABLE.into(), Some("finish".into()))),
        "{found:?}"
    );
}

#[test]
fn a_decision_reads_only_steps_that_report() {
    let mut def = fixture();
    if let NodeKind::Decision { rules, .. } = &mut def.nodes[3].kind {
        rules[0].when[0].input = "hotspot".into();
    }
    assert_eq!(
        codes(&def),
        [(code::DECISION.into(), Some("hotspot".into()))]
    );
}

#[test]
fn preview_follows_the_same_transitions_with_samples() {
    let def = fixture();
    let samples = [
        Sample {
            node: "measure".into(),
            outcome: "ok".into(),
            result: json!({"interval_ms": 40, "share": 0.2}),
        },
        Sample {
            node: "fix".into(),
            outcome: "done".into(),
            result: json!({}),
        },
        Sample {
            node: "measure".into(),
            outcome: "ok".into(),
            result: json!({"interval_ms": 40, "share": 0.01}),
        },
        Sample {
            node: "review".into(),
            outcome: "accept".into(),
            result: json!({}),
        },
    ];
    let steps = preview(&def, &samples).unwrap();
    let path: Vec<String> = steps
        .iter()
        .map(|step| match &step.next {
            Next::Wait { node, .. }
            | Next::Finished { node }
            | Next::Stopped { node }
            | Next::AskPerson { node, .. } => node.clone(),
        })
        .collect();
    assert_eq!(path, ["measure", "fix", "measure", "review", "finish"]);
    assert_eq!(steps[2].iterations["measure-loop"], 2);
    // A sample for a step the run does not wait at ends the walk there.
    assert_eq!(preview(&def, &samples[1..]).unwrap().len(), 1);
    // An invalid definition never previews.
    let mut broken = fixture();
    broken.edges.clear();
    assert!(preview(&broken, &samples).is_err());
}

#[test]
fn a_run_moves_to_a_later_revision_that_keeps_where_it_stands() {
    let def = fixture();
    let (state, _) = start(&def).unwrap();
    let (state, next) = advance(
        &def,
        &state,
        &report("measure", "ok", json!({"interval_ms": 40, "share": 0.2})),
    )
    .unwrap();
    assert_eq!(waits_at(&next), "fix");

    // A later step changes: the selection threshold goes from 10% to 15%.
    let mut later = def.clone();
    later.revision = 2;
    let hotspot = later.nodes.iter_mut().find(|n| n.id == "hotspot").unwrap();
    let NodeKind::Decision { rules, .. } = &mut hotspot.kind else {
        panic!()
    };
    rules[0].when[1].value = 0.15;
    let moved = rebase(&later, &state).unwrap();
    assert_eq!(
        (moved.revision, moved.at.as_str(), moved.iterations.clone()),
        (2, "fix", state.iterations.clone())
    );
    let (moved, next) = advance(&later, &moved, &report("fix", "done", json!({}))).unwrap();
    assert_eq!(waits_at(&next), "measure");
    let (_, next) = advance(
        &later,
        &moved,
        &report("measure", "ok", json!({"interval_ms": 40, "share": 0.12})),
    )
    .unwrap();
    assert_eq!(waits_at(&next), "review", "12% is below the new threshold");

    // Not older, not without the step it stands at, not out of its loop.
    assert_eq!(rebase(&def, &state).unwrap_err()[0].code, code::REBASE);
    let mut gone = later.clone();
    gone.revision = 3;
    gone.nodes
        .iter_mut()
        .find(|n| n.id == "fix")
        .unwrap()
        .parent = None;
    let problems = rebase(&gone, &state).unwrap_err();
    assert!(
        problems
            .iter()
            .any(|p| p.code == code::REBASE || p.code == code::LOOP_EDGE),
        "{problems:?}"
    );
}

/// Analyse lists hypotheses; For each tries them one at a time, with a
/// bounded attempt loop inside each item.
fn hypotheses(max_items: u32) -> Definition {
    serde_json::from_value(json!({
        "schema": 1,
        "nodes": [
            {"id": "s", "kind": {"type": "start"}},
            {"id": "analyse", "kind": {"type": "agent", "role": "analyst", "outcomes": ["listed"]}},
            {"id": "each", "kind": {"type": "for_each", "input": "analyse", "field": "hypotheses", "max_items": max_items}},
            {"id": "attempts", "parent": "each", "kind": {"type": "loop", "max_iterations": 2, "on_exhausted": "exit"}},
            {"id": "try", "parent": "attempts", "kind": {"type": "agent", "role": "engineer", "outcomes": ["again", "kept"]}},
            {"id": "big", "parent": "each", "kind": {"type": "decision", "otherwise": "small", "rules": [
                {"when": [{"input": "each", "field": "item.gain", "op": ">", "value": 5}], "outcome": "large"}]}},
            {"id": "review", "parent": "each", "kind": {"type": "review", "reviewer": {"type": "person"}, "outcomes": ["accept"]}},
            {"id": "f", "kind": {"type": "finish"}}
        ],
        "edges": [
            {"from": "s", "outcome": "next", "to": "analyse"},
            {"from": "analyse", "outcome": "listed", "to": "each"},
            {"from": "each", "outcome": "enter", "to": "attempts"},
            {"from": "each", "outcome": "done", "to": "f"},
            {"from": "attempts", "outcome": "enter", "to": "try"},
            {"from": "attempts", "outcome": "exit", "to": "big"},
            {"from": "try", "outcome": "again", "to": "attempts"},
            {"from": "try", "outcome": "kept", "to": "big"},
            {"from": "big", "outcome": "large", "to": "review"},
            {"from": "big", "outcome": "small", "to": "each"},
            {"from": "review", "outcome": "accept", "to": "each"}
        ]
    }))
    .unwrap()
}

#[test]
fn a_list_walks_its_snapshot_one_item_at_a_time() {
    let def = hypotheses(8);
    assert_eq!(validate(&def), vec![]);
    let (state, _) = start(&def).unwrap();
    let list = json!({"hypotheses": [{"id": "h1", "gain": 9}, {"id": "h2", "gain": 1}]});
    let (state, next) = advance(&def, &state, &report("analyse", "listed", list)).unwrap();
    assert_eq!(waits_at(&next), "try");
    assert_eq!(
        (state.iterations["each"], state.iterations["attempts"]),
        (1, 1)
    );
    assert_eq!(state.results["each"]["item"]["id"], "h1");
    // The attempt loop counts within the item, then a decision reads the item.
    let (state, next) = advance(&def, &state, &report("try", "again", json!({}))).unwrap();
    assert_eq!((waits_at(&next), state.iterations["attempts"]), ("try", 2));
    let (state, next) = advance(&def, &state, &report("try", "again", json!({}))).unwrap();
    assert_eq!(waits_at(&next), "review", "h1 gains 9: large");
    assert!(
        !state.iterations.contains_key("attempts"),
        "the exhausted loop left"
    );
    let (state, next) = advance(&def, &state, &report("review", "accept", json!({}))).unwrap();
    // The next item starts a fresh attempt loop.
    assert_eq!(
        (
            waits_at(&next),
            state.iterations["each"],
            state.iterations["attempts"]
        ),
        ("try", 2, 1)
    );
    assert_eq!(state.results["each"]["item"]["id"], "h2");
    let (state, next) = advance(&def, &state, &report("try", "kept", json!({}))).unwrap();
    assert_eq!(
        next,
        Next::Finished { node: "f".into() },
        "h2 gains 1: small, and the list is done"
    );
    assert!(state.items.is_empty() && state.iterations.is_empty());
    // The snapshot is the list on entry, and an empty list is done at once.
    let (state, _) = start(&def).unwrap();
    let (_, next) = advance(
        &def,
        &state,
        &report("analyse", "listed", json!({"hypotheses": []})),
    )
    .unwrap();
    assert_eq!(next, Next::Finished { node: "f".into() });
}

#[test]
fn a_list_over_its_limit_holds_and_resumes_with_its_first_items() {
    let def = hypotheses(1);
    let (state, _) = start(&def).unwrap();
    let list = json!({"hypotheses": [{"gain": 9}, {"gain": 9}]});
    let (state, next) = advance(&def, &state, &report("analyse", "listed", list)).unwrap();
    assert!(
        matches!(next, Next::AskPerson { ref node, .. } if node == "each"),
        "{next:?}"
    );
    assert_eq!(state.status, Status::Held);
    let (state, next) = resume(&def, &state).unwrap();
    assert_eq!(waits_at(&next), "try");
    assert_eq!(state.items["each"].len(), 1);
    // A held loop resumes with a fresh round of iterations.
    let mut def = fixture();
    for node in &mut def.nodes {
        if let NodeKind::Loop {
            max_iterations,
            on_exhausted,
        } = &mut node.kind
        {
            *max_iterations = 1;
            *on_exhausted = OnExhausted::AskPerson;
        }
    }
    def.edges.retain(|edge| edge.outcome != "exit");
    let (state, _) = start(&def).unwrap();
    let (state, _) = advance(&def, &state, &report("measure", "failed", json!({}))).unwrap();
    let (state, next) = resume(&def, &state).unwrap();
    assert_eq!(
        (waits_at(&next), state.iterations["measure-loop"]),
        ("measure", 1)
    );
    assert_eq!(
        resume(&def, &state).unwrap_err().code,
        code::NOT_WAITING,
        "only a held run resumes"
    );
}

#[test]
fn a_stopped_run_takes_no_report_and_keeps_its_revision() {
    let def = fixture();
    let (state, _) = start(&def).unwrap();
    let (stopped, next) = stop(&state).unwrap();
    assert_eq!(
        next,
        Next::Stopped {
            node: "measure".into()
        }
    );
    assert_eq!(
        advance(&def, &stopped, &report("measure", "ok", json!({})))
            .unwrap_err()
            .code,
        code::NOT_WAITING
    );
    assert!(stop(&stopped).is_err());
    let mut later = def.clone();
    later.revision = 2;
    assert_eq!(rebase(&later, &stopped).unwrap_err()[0].code, code::REBASE);
}

#[test]
fn a_list_reads_a_step_before_it_and_leaves_outside() {
    let mut def = hypotheses(8);
    if let NodeKind::ForEach { input, .. } = &mut def.nodes[2].kind {
        *input = "try".into();
    }
    assert!(codes(&def).contains(&(code::LOOP.into(), Some("each".into()))));
    let mut def = hypotheses(0);
    assert!(codes(&def).contains(&(code::LOOP.into(), Some("each".into()))));
    def = hypotheses(8);
    def.edges
        .iter_mut()
        .find(|edge| edge.outcome == "done")
        .unwrap()
        .to = "review".into();
    assert!(codes(&def)
        .iter()
        .any(|(code, node)| code == code::LOOP_EDGE && node.as_deref() == Some("each")));
}
