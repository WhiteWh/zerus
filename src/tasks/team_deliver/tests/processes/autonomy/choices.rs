use super::*;
use crate::desktop::teams::tick_for_test;
use ops::tests::{apply_fixture, other};
use zerus_team_plan::choice::{Mode, Question};

fn saved_cards() -> Question {
    serde_json::from_value(json!({
        "kind":"placement","subject":"saved cards","mode":"routine",
        "options":[
            {"id":"tab","value":{"style":"separate_tab"}},
            {"id":"above_form","value":{"style":"above","target":"the new card form"}}
        ],"recommended":"above_form"
    }))
    .unwrap()
}

fn ask_choice(f: &Fixture, question: Question) -> ops::Operation {
    AskOwner {
        node: f.body.node,
        generation: 1,
        attempt: f.body.id.clone(),
        question,
    }
}

fn open(f: &mut Fixture) -> u64 {
    f.h.run(&lead(f), ask_choice(f, saved_cards()))
        .unwrap()
        .item
        .unwrap()
}

fn setup_choice() -> Fixture {
    let mut f = running();
    change(&mut f, Autonomy::NEW_TEAM);
    f
}

fn read(f: &Fixture) -> Value {
    let evidence = f.h.store.task_evidence(TEAM, f.body.node).unwrap();
    serde_json::to_value(&evidence.recent.choices[0]).unwrap()
}

fn due(f: &Fixture, at: i64) -> Vec<ops::Operation> {
    let team = f.h.store.team(TEAM).unwrap().unwrap();
    ops::choices::due(&f.h.store, &team, at).unwrap()
}

fn cli(f: &Fixture, mode: &str, args: &[&str], input: &str) -> Value {
    let mut args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    args.push("--json".into());
    let (child, path) = f.spawn(mode, &args, input, false);
    let response = f.finish(child, path);
    assert_eq!(response["exit"], 0, "{response}");
    response["reply"].clone()
}

#[test]
fn lead_cli_saved_cards_restarts_service_and_advances_through_acceptance() {
    let mut f = start(Fixture::with_review_probe("codex", true, None, true));
    change(&mut f, Autonomy::NEW_TEAM);
    let node = f.body.node;
    let evidence = cli(
        &f,
        "team-lead",
        &["evidence", "--team", TEAM, "--node", &node.to_string()],
        "",
    );
    let projected =
        zerus_client_core::upstream_teams::evidence::project(&evidence, TEAM, u64::from(node)).unwrap();
    assert_eq!(projected.active_attempt.unwrap().attempt, f.body.id);
    let active = &evidence["active_attempt"];
    assert_eq!(active["attempt"], f.body.id);
    let input = json!({"request_id":uuid::Uuid::new_v4().to_string(),"team":TEAM,
        "expected_revision":evidence["revision"],"node":node,
        "generation":active["generation"],"attempt":active["attempt"],"question":saved_cards()});
    let ask = || cli(&f, "team-lead", &["ask-owner"], &input.to_string());
    let card = ask()["item"].as_u64().unwrap();
    assert_eq!(ask()["item"], card);
    let page = cli(
        &f,
        "team-lead",
        &["choices", "--pending", "--limit", "1"],
        "",
    );
    let q = &page["rows"][0];
    assert_eq!(q["card"], card);
    assert_eq!(q["prompt"], "Where should saved cards appear?");
    assert_eq!(
        q["options"],
        json!([
            {"id":"tab","label":"In a separate tab"},
            {"id":"above_form","label":"Above the new card form"}
        ])
    );
    assert_eq!(q["recommended"], "above_form");
    assert_eq!(q["state"], "waiting");
    assert!(q.get("session").is_none());
    let rows = cli(&f, "team-lead", &["cards", "--team", TEAM], "");
    let mut row = rows["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["seq"] == card)
        .unwrap()
        .clone();
    assert_eq!(&row["choice"], q);
    let prompt =
        crate::desktop::teams::person_gesture::fixture_card_prompt(&f.h.store, card, "above_form");
    assert!(
        prompt.contains("Above the new card form") && prompt.contains("above_form"),
        "{prompt}"
    );
    row["team"] = json!(TEAM);
    let waiting = |row: &Value| {
        zerus_client_core::upstream_teams::view::waiting(&json!({"rows":[row]}))
            .items
            .remove(0)
    };
    assert_eq!(json!(waiting(&row).choice.unwrap()), *q);
    row["decisions"] = json!(["above_form", "tab"]);
    assert!(waiting(&row).choice.is_none());
    let deadline = q["deadline_ms"].as_i64().unwrap();
    assert_eq!(deadline - q["opened_ms"].as_i64().unwrap(), 600_000);
    assert!(due(&f, deadline - 1).is_empty());
    assert_eq!(due(&f, deadline).len(), 1);
    let other_node = f.h.add(&person(), 42);
    f.bind("m2", &f.lead.machine.clone());
    f.h.submit(other_node, "m2");
    assert_eq!(
        f.h.node(other_node).state,
        zerus_team_plan::NodeState::InProgress
    );
    assert_eq!(read(&f)["state"], "waiting");
    for at in [deadline - 1, deadline, deadline + 10] {
        f.h.store = Store::open(&f.config.state).unwrap();
        tick_for_test(&mut f.h, at);
        assert_eq!(
            read(&f)["state"],
            if at < deadline { "waiting" } else { "answered" }
        );
    }
    let member_view = cli(&f, "team-member", &["current"], "");
    let chosen = &member_view["nodes"][0]["choices"][0];
    assert_eq!(chosen["chosen_id"], "above_form");
    assert_eq!(chosen["source"], "team_policy");
    assert_eq!(chosen["settled_ms"], deadline);
    let history = cli(&f, "team-lead", &["cards", "--team", TEAM], "");
    let mut settled = history["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["seq"] == card)
        .unwrap()
        .clone();
    settled["team"] = json!(TEAM);
    assert_eq!(settled["state"], "closed");
    assert_eq!(json!(waiting(&settled).choice.unwrap()), *chosen);
    settled["decision"] = json!("tab");
    assert!(waiting(&settled).choice.is_none());
    assert_eq!(chosen["deadline_ms"], Value::Null);
    let evidence = cli(
        &f,
        "team-lead",
        &["evidence", "--team", TEAM, "--node", &node.to_string()],
        "",
    );
    let projected =
        zerus_client_core::upstream_teams::evidence::project(&evidence, TEAM, u64::from(node)).unwrap();
    assert_eq!(
        projected.choices[0].chosen_id.as_deref(),
        Some("above_form")
    );
    for (field, bad) in [
        ("chosen_id", json!("tab")),
        ("source", json!("service")),
        ("node", json!(node + 1)),
        ("deadline_ms", json!(deadline)),
    ] {
        let mut damaged = evidence.clone();
        damaged["choices"][0][field] = bad;
        assert!(
            zerus_client_core::upstream_teams::evidence::project(&damaged, TEAM, u64::from(node)).is_err()
        );
    }
    assert_eq!(
        f.h.store
            .card(TEAM, card)
            .unwrap()
            .unwrap()
            .decided_actor
            .unwrap()["kind"],
        "service"
    );
    assert_eq!(
        cli(&f, "team-lead", &["choices", "--pending"], "")["rows"],
        json!([])
    );
    assert_eq!(f.h.store.answer_marks(TEAM, "", 10).unwrap().len(), 1);
    assert_eq!(
        f.h.store
            .inbox(TEAM, 20, None)
            .unwrap()
            .rows
            .iter()
            .filter(|i| i.text.contains("Team policy selected above_form"))
            .count(),
        1
    );
    assert_eq!(
        f.h.store
            .journal(TEAM, 100, None)
            .unwrap()
            .rows
            .iter()
            .filter(|e| e.kind == "choice_recommended"
                && e.actor["kind"] == "service"
                && e.text.contains("above_form"))
            .count(),
        1
    );
    assert_eq!(f.document().stage().unwrap(), Stage::Active);
    completion_tests::finish_report(&mut f, "Saved cards above the form");
    f.h.run(&lead(&f), Accept { node }).unwrap();
    let decision = f.h.accept_decision(node);
    f.h.run(
        &service(),
        RecordIntegration {
            node,
            decision,
            commit: ops::tests::COMMIT.into(),
        },
    )
    .unwrap();
    assert_eq!(call(&f, "team-done")["reply"]["state"], "done");
    assert_eq!(f.document().stage().unwrap(), Stage::Done);
}

#[test]
fn verified_terminal_can_set_policy_and_choose_an_exact_option() {
    let mut f = running();
    let team = f.h.store.team(TEAM).unwrap().unwrap();
    let mut settings = team.settings;
    settings.delegations.autonomy = Some(Autonomy::NEW_TEAM);
    let change = json!({"request_id":uuid::Uuid::new_v4().to_string(), "team":TEAM,
        "expected_revision":team.revision, "settings":settings});
    let (reply, exit) = crate::teams::fixture_terminal(&f.config, "settings", &change);
    assert_eq!(exit, 0, "{reply}");
    assert_eq!(reply["actor"]["origin"], "cli_interim");
    let card = open(&mut f);
    let answer = json!({"request_id":uuid::Uuid::new_v4().to_string(), "team":TEAM,
        "expected_revision":f.h.store.team(TEAM).unwrap().unwrap().revision, "card":card, "decision":"tab"});
    let (reply, exit) = crate::teams::fixture_terminal(&f.config, "decide", &answer);
    assert_eq!(exit, 0, "{reply}");
    assert_eq!(reply["actor"]["origin"], "cli_interim");
    assert_eq!(read(&f)["chosen_id"], "tab");
    assert_eq!(read(&f)["source"], "person");
}

#[test]
fn manual_id_wins_against_queued_timer_and_replay_cannot_vote_twice() {
    let mut f = setup_choice();
    for actor in [other(), person(), member(&f), service()] {
        assert!(f.h.run(&actor, ask_choice(&f, saved_cards())).is_err());
    }
    let card = open(&mut f);
    assert!(f.h.run(&lead(&f), ask_choice(&f, saved_cards())).is_err());
    let auto = due(&f, DUE).pop().unwrap();
    let early = timed(&f, auto.clone());
    assert!(ops::apply(&mut f.h.store, &service(), &early, DUE - 1).is_err());
    assert!(f.h.run(&lead(&f), auto.clone()).is_err());
    let select = |s: &str| DecideCard {
        card,
        decision: s.into(),
    };
    for id in ["In a separate tab", "TAB", "approve", "tab ", "0"] {
        assert!(f.h.run(&person(), select(id)).is_err());
    }
    let manual = timed(&f, select("tab"));
    assert!(ops::apply(&mut f.h.store, &person(), &timed_request(&manual), DUE).is_err());
    // A replay carries the original native facts, never facts regenerated
    // from a card that has already closed.
    let original = crate::desktop::teams::person_gesture::Admission::fixture(&f.h.store, &manual);
    apply_fixture(&mut f.h.store, &person(), &manual, DUE - 1).unwrap();
    ops::apply_with_gesture(&mut f.h.store, &person(), &manual, DUE + 10, Some(original)).unwrap();
    assert!(apply_fixture(&mut f.h.store, &person(), &manual, DUE + 11).is_err());
    assert!(f.h.run(&person(), select("above_form")).is_err());
    let r = timed(&f, auto);
    assert!(ops::apply(&mut f.h.store, &service(), &r, DUE + 100).is_err());
    assert_eq!(read(&f)["chosen_id"], "tab");
    assert_eq!(read(&f)["source"], "person");
    assert!(due(&f, i64::MAX).is_empty());
    assert_eq!(
        f.h.store
            .journal(TEAM, 100, None)
            .unwrap()
            .rows
            .iter()
            .filter(|e| e.kind == "choice_answered")
            .count(),
        1
    );
}

fn timed_request(r: &ops::Request) -> ops::Request {
    request(r.expected_revision, r.operation.clone())
}

#[test]
fn two_writers_compete_for_one_settlement() {
    let mut f = setup_choice();
    open(&mut f);
    let q = read(&f);
    let manual = timed(
        &f,
        DecideCard {
            card: q["card"].as_u64().unwrap(),
            decision: "tab".into(),
        },
    );
    let service_request = timed(&f, due(&f, DUE).pop().unwrap());
    let barrier = std::sync::Barrier::new(2);
    let winners = std::thread::scope(|s| {
        let writers = [(person(), manual), (service(), service_request)].map(|(actor, request)| {
            let path = &f.config.state;
            let gate = &barrier;
            s.spawn(move || {
                let mut store = Store::open(path).unwrap();
                gate.wait();
                apply_fixture(&mut store, &actor, &request, DUE).is_ok()
            })
        });
        writers
            .into_iter()
            .map(|w| w.join().unwrap())
            .filter(|success| *success)
            .count()
    });
    assert_eq!(winners, 1);
    let q = read(&f);
    assert!(matches!(
        (q["source"].as_str(), q["chosen_id"].as_str()),
        (Some("person"), Some("tab")) | (Some("team_policy"), Some("above_form"))
    ));
    assert_eq!(f.h.store.answer_marks(TEAM, "", 10).unwrap()[0].replies, 1);
    assert!(due(&f, i64::MAX).is_empty());
}

#[test]
fn no_timer_for_legacy_policy_or_missing_opt_in_and_no_revival_after_pause() {
    for case in [
        "legacy",
        "formatting",
        "disabled",
        "manual",
        "missing",
        "pause",
        "delay",
    ] {
        let mut f = running();
        let mut policy = Autonomy::NEW_TEAM;
        if case == "disabled" {
            policy.answer_recommended = false;
        }
        if case == "formatting" {
            policy.choice_minutes = None;
        }
        if case != "legacy" {
            change(&mut f, policy);
        }
        let mut q = saved_cards();
        if case == "manual" {
            q.mode = Mode::Manual;
        }
        if case == "missing" {
            q.recommended = None;
        }
        let card = f.h.run(&lead(&f), ask_choice(&f, q)).unwrap().item.unwrap();
        match case {
            "pause" => {
                f.h.run(&person(), Pause).unwrap();
                assert!(due(&f, i64::MAX).is_empty());
                f.h.run(&person(), Resume).unwrap();
            }
            "delay" => {
                change(
                    &mut f,
                    Autonomy {
                        choice_minutes: Some(5),
                        ..policy
                    },
                );
                change(&mut f, policy);
            }
            "legacy" | "formatting" | "disabled" => change(&mut f, Autonomy::NEW_TEAM),
            _ => {}
        }
        assert!(due(&f, i64::MAX).is_empty(), "{case}");
        assert_eq!(read(&f)["state"], "manual", "{case}");
        assert_eq!(read(&f)["deadline_ms"], Value::Null);
        let late = timed(
            &f,
            AnswerChoice {
                node: f.body.node,
                generation: 1,
                card,
            },
        );
        assert!(ops::apply(&mut f.h.store, &service(), &late, DUE).is_err());
        f.h.run(
            &person(),
            DecideCard {
                card,
                decision: "tab".into(),
            },
        )
        .unwrap();
        assert_eq!(read(&f)["source"], "person");
    }
}

#[test]
fn stale_attempt_changed_task_or_blocked_result_cannot_take_a_recommendation() {
    for case in ["blocked", "observation", "edit", "cancel", "card"] {
        let mut f = setup_choice();
        let card = open(&mut f);
        let auto = due(&f, DUE).pop().unwrap();
        let node = f.body.node;
        match case {
            "blocked" | "observation" => {
                let tasks = crate::tasks::store(&f.config, &f.task.project).unwrap();
                let mut doc = tasks.load(&f.task.uuid).unwrap();
                let holder = doc.attempt(&f.body.id).unwrap().unwrap().executor;
                doc.report_attempt(
                    &f.body.id,
                    "Need input",
                    zerus_replica::execution::ReportKind::Blocked,
                    None,
                    &Actor::Agent(holder),
                    now(),
                )
                .unwrap();
                tasks.save(&mut doc).unwrap();
                drop(tasks);
                if case == "observation" {
                    crate::teams::tasks::observe(&f.config.state, &f.task).unwrap();
                }
            }
            "edit" => {
                let tasks = crate::tasks::store(&f.config, &f.task.project).unwrap();
                let mut doc = tasks.load(&f.task.uuid).unwrap();
                doc.comment("The requirement changed", &Actor::Person, now())
                    .unwrap();
                tasks.save(&mut doc).unwrap();
            }
            "cancel" => {
                f.h.run(
                    &lead(&f),
                    Cancel {
                        node,
                        reason: "Cancelled".into(),
                    },
                )
                .unwrap();
            }
            "card" => {
                // Simulate damaged presentation data with the same IDs in a different order.
                f.h.store
                    .db
                    .as_ref()
                    .unwrap()
                    .execute(
                        "UPDATE cards SET decisions=?1 WHERE seq=?2",
                        rusqlite::params![r#"["above_form","tab"]"#, card],
                    )
                    .unwrap();
            }
            _ => unreachable!(),
        }
        assert!(f
            .h
            .run(
                &person(),
                DecideCard {
                    card,
                    decision: "tab".into()
                }
            )
            .is_err());
        let r = timed(&f, auto);
        let result = ops::apply(&mut f.h.store, &service(), &r, DUE);
        assert_eq!(read(&f)["state"], "superseded", "{case} {result:?}");
        assert!(read(&f)["chosen_id"].is_null());
        assert_eq!(
            f.h.store
                .card(TEAM, card)
                .unwrap()
                .unwrap()
                .decision
                .as_deref(),
            Some("stale")
        );
        assert!(due(&f, i64::MAX).is_empty());
        assert!(f.h.store.answer_marks(TEAM, "", 10).unwrap().is_empty());
        assert!(f.h.run(&lead(&f), Accept { node }).is_err());
    }
}

#[test]
fn required_review_racing_the_decision_cannot_be_answered_or_removed() {
    use zerus_replica::{Document, ReviewAssignment, ReviewOwner::*, Update};
    for owner in [Person, Technical] {
        let f = Fixture::new();
        let mut peer = TaskDoc::from_bytes(&f.document().snapshot().unwrap()).unwrap();
        let key = peer.team().unwrap().unwrap();
        peer.set_team(None, &Actor::Person, now()).unwrap();
        let review = ReviewAssignment::new(owner, "Independent check".into()).unwrap();
        peer.set_review_assignment(Some(&review), &Actor::Person, now())
            .unwrap();
        peer.set_team(Some(&key), &Actor::Person, now()).unwrap();
        let mut f = start(f);
        change(&mut f, Autonomy::NEW_TEAM);
        let card = open(&mut f);
        let auto = due(&f, DUE).pop().unwrap();
        let tasks = crate::tasks::store(&f.config, &f.task.project).unwrap();
        tasks
            .import_updates(vec![Update {
                document: Document::Task(f.task.uuid.clone()),
                bytes: peer.snapshot().unwrap(),
            }])
            .unwrap();
        drop(tasks);
        assert!(f
            .h
            .run(
                &person(),
                DecideCard {
                    card,
                    decision: "tab".into()
                }
            )
            .is_err());
        let r = timed(&f, auto);
        ops::apply(&mut f.h.store, &service(), &r, DUE).unwrap();
        assert_eq!(read(&f)["state"], "superseded");
        assert!(f.h.run(&lead(&f), ask_choice(&f, saved_cards())).is_err());
        assert_eq!(f.document().view().unwrap().review_assignment, Some(review));
    }
}

#[test]
fn bounded_choices_follow_the_attempt_and_cursor_excludes_new_questions() {
    let mut f = setup_choice();
    let mut last = 0;
    for _ in 0..10 {
        last = open(&mut f);
        f.h.run(
            &person(),
            DecideCard {
                card: last,
                decision: "tab".into(),
            },
        )
        .unwrap();
    }
    let page = f.h.store.choices(TEAM, 5, None, false).unwrap();
    let cursor = page.next.unwrap();
    let new = open(&mut f);
    let next = f.h.store.choices(TEAM, 5, Some(&cursor), false).unwrap();
    assert_eq!(next.rows.last().unwrap().card, last);
    assert!(f.h.store.choices(TEAM, 5, Some(&cursor), true).is_err());
    let recent = f.h.store.task_evidence(TEAM, f.body.node).unwrap().recent;
    assert!(recent.more_choices);
    assert_eq!(recent.choices.len(), 8);
    assert_eq!(recent.choices[0].card, new);
    let mine = cli(&f, "team-member", &["current"], "");
    assert_eq!(mine["nodes"][0]["more_choices"], true);
    assert_eq!(mine["nodes"][0]["choices"].as_array().unwrap().len(), 8);
}

#[test]
fn assigned_lead_can_ask_but_cannot_select_or_skip_its_report() {
    let mut f = start(Fixture::with_policy("codex", true, None, true, true));
    change(
        &mut f,
        Autonomy {
            choice_minutes: Some(5),
            ..Autonomy::NEW_TEAM
        },
    );
    let node = f.body.node;
    let card = open(&mut f);
    let at = 1234 + 5 * 60_000;
    assert_eq!(read(&f)["deadline_ms"], at);
    assert!(f
        .h
        .run(
            &lead(&f),
            DecideCard {
                card,
                decision: "tab".into()
            }
        )
        .is_err());
    let op = due(&f, at).pop().unwrap();
    let r = timed(&f, op);
    for time in [at, at + 1] {
        ops::apply(&mut f.h.store, &service(), &r, time).unwrap();
    }
    assert_eq!(read(&f)["chosen_id"], "above_form");
    assert_eq!(f.h.store.answer_marks(TEAM, "", 1).unwrap()[0].replies, 1);
    assert!(f.h.run(&lead(&f), Accept { node }).is_err());
    assert_eq!(f.document().stage().unwrap(), Stage::Active);
}

#[test]
fn refused_stale_and_forged_questions_open_no_card() {
    let mut f = setup_choice();
    let node = f.body.node;
    let stale_attempt = uuid::Uuid::new_v4().to_string();
    for (generation, attempt) in [(1, stale_attempt), (2, f.body.id.clone())] {
        assert!(f
            .h
            .run(
                &lead(&f),
                AskOwner {
                    node,
                    generation,
                    attempt,
                    question: saved_cards()
                }
            )
            .is_err());
    }
    assert!(f
        .h
        .run(
            &lead(&f),
            OpenCard {
                kind: "implementation_choice".into(),
                text: "Use the first answer".into(),
                node: Some(node),
                decisions: Some(vec!["first".into()]),
                parameters: None,
            }
        )
        .is_err());
    let mut q = saved_cards();
    q.recommended = Some("unknown".into());
    assert!(f.h.run(&lead(&f), ask_choice(&f, q)).is_err());
    assert!(f
        .h
        .store
        .choices(TEAM, 1, None, false)
        .unwrap()
        .rows
        .is_empty());
    assert!(due(&f, i64::MAX).is_empty());
}
