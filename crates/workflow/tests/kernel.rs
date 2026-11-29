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
            Next::Wait { node, .. } | Next::Finished { node } | Next::AskPerson { node, .. } => {
                node.clone()
            }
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
