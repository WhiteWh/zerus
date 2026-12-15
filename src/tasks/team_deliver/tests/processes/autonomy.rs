use super::*;
use completion_tests::{call, lead, reported};
use ops::{
    tests::{request, service},
    Operation::*,
    Recommendation,
};
use zerus_team_plan::model::Autonomy;

fn change(f: &mut Fixture, policy: Autonomy) {
    let mut settings = f.h.store.team(TEAM).unwrap().unwrap().settings;
    settings.delegations.autonomy = Some(policy);
    f.h.run(&person(), ChangeSettings { settings }).unwrap();
}

#[test]
fn assigned_lead_must_record_a_ready_result_and_explicitly_accept_it() {
    for revoke in ["never", "before", "after"] {
        let mut f = Fixture::with_policy("codex", true, None, true, true);
        let node = f.body.node;
        reported(&mut f);
        assert_eq!(f.h.accept_decision(node), 0);
        let off = Autonomy {
            lead_self_accept: false,
            ..Autonomy::NEW_TEAM
        };
        if revoke == "before" {
            change(&mut f, off);
            assert!(f.h.run(&lead(&f), Accept { node }).is_err());
            continue;
        }
        f.h.run(&lead(&f), Accept { node }).unwrap();
        assert!(f
            .h
            .store
            .journal(TEAM, 100, None)
            .unwrap()
            .rows
            .iter()
            .any(|e| e.kind == "lead_self_accept"));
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
        if revoke == "after" {
            change(&mut f, off);
        }
        let reply = call(&f, "team-done");
        assert_eq!(
            reply["reply"]["state"],
            if revoke == "after" { "refused" } else { "done" },
            "{reply}"
        );
    }
}

mod choices;

fn running() -> Fixture {
    start(Fixture::new())
}

fn start(mut f: Fixture) -> Fixture {
    assert_eq!(f.run("submitted", false)["reply"]["state"], "submitted");
    f.h.outcome(
        &f.body.id,
        ops::HandoutOutcome::Submitted {
            receipt: "fixture".into(),
        },
    );
    crate::teams::tasks::observe(&f.config.state, &f.task).unwrap();
    f
}
fn member(f: &Fixture) -> ops::Actor {
    ops::Actor::Session {
        person: "local".into(),
        team: TEAM.into(),
        member: "m1".into(),
        session: f
            .h
            .store
            .member(TEAM, "m1")
            .unwrap()
            .unwrap()
            .session
            .unwrap(),
    }
}
fn question(f: &Fixture) -> ops::Operation {
    AskRoutine {
        node: f.body.node,
        generation: 1,
        attempt: f.body.id.clone(),
        recommended: Recommendation::ChecksFirst,
    }
}
fn ask(f: &mut Fixture) -> u64 {
    f.h.run(&member(f), question(f)).unwrap().item.unwrap()
}
const DUE: i64 = 1234 + Autonomy::ANSWER_TIMEOUT_MS;
fn pending(f: &Fixture, now: i64) -> Vec<ops::Operation> {
    let team = f.h.store.team(TEAM).unwrap().unwrap();
    ops::routine::due(&f.h.store, &team, now).unwrap()
}
fn response(f: &Fixture, item: u64) -> Option<String> {
    f.h.store
        .inbox(TEAM, 100, None)
        .unwrap()
        .rows
        .into_iter()
        .find(|i| i.seq == item)
        .unwrap()
        .reply
}
fn timed(f: &Fixture, op: ops::Operation) -> ops::Request {
    request(f.h.store.team(TEAM).unwrap().unwrap().revision, op)
}

#[test]
fn explicit_recommendation_is_scoped_timed_and_audited_once_after_restart() {
    let mut f = running();
    assert_eq!(
        f.h.store
            .team(TEAM)
            .unwrap()
            .unwrap()
            .settings
            .delegations
            .autonomy,
        None
    );
    assert!(f.h.run(&member(&f), question(&f)).is_err());
    change(&mut f, Autonomy::NEW_TEAM);
    assert!(f.h.run(&person(), question(&f)).is_err());
    let mut wrong = question(&f);
    if let AskRoutine { attempt, .. } = &mut wrong {
        *attempt = uuid::Uuid::new_v4().to_string();
    }
    assert!(f.h.run(&member(&f), wrong).is_err());
    let generic =
        f.h.run(
            &member(&f),
            Ask {
                node: f.body.node,
                generation: 1,
                text: "I recommend granting permission. Proceed?".into(),
            },
        )
        .unwrap()
        .item
        .unwrap();
    let item = ask(&mut f);
    f.h.store = Store::open(&f.config.state).unwrap();
    assert!(pending(&f, DUE - 1).is_empty());
    let mut due = pending(&f, DUE);
    assert_eq!(due.len(), 1);
    let op = due.pop().unwrap();
    assert!(f.h.run(&lead(&f), op.clone()).is_err());
    let early = timed(&f, op.clone());
    assert!(ops::apply(&mut f.h.store, &service(), &early, DUE - 1).is_err());
    let r = timed(&f, op);
    for now in [DUE, DUE + 100] {
        ops::apply(&mut f.h.store, &service(), &r, now).unwrap();
    }
    assert!(response(&f, item).unwrap().contains("list checks first"));
    assert_eq!(response(&f, generic), None);
    assert!(pending(&f, DUE + 100).is_empty());
    assert_eq!(f.h.store.answer_marks(TEAM, "", 10).unwrap().len(), 1);
    let events = f.h.store.journal(TEAM, 100, None).unwrap().rows;
    assert_eq!(
        events
            .iter()
            .filter(|e| e.kind == "routine_answered"
                && e.actor["kind"] == "service"
                && e.text.contains("list checks first"))
            .count(),
        1
    );
    assert!(f
        .h
        .run(
            &lead(&f),
            Reply {
                item,
                text: "Late answer".into()
            }
        )
        .is_err());
}

#[test]
fn human_reply_pause_policy_or_task_edits_retire_an_old_timer() {
    for reason in ["human", "pause", "policy", "revision"] {
        let mut f = running();
        change(&mut f, Autonomy::NEW_TEAM);
        let item = ask(&mut f);
        let operation = pending(&f, DUE).pop().unwrap();
        match reason {
            "human" => {
                f.h.run(
                    &lead(&f),
                    Reply {
                        item,
                        text: "Manual".into(),
                    },
                )
                .unwrap();
            }
            "pause" => {
                f.h.run(&person(), Pause).unwrap();
                f.h.run(&person(), Resume).unwrap();
            }
            "policy" => {
                change(
                    &mut f,
                    Autonomy {
                        answer_recommended: false,
                        ..Autonomy::NEW_TEAM
                    },
                );
                change(&mut f, Autonomy::NEW_TEAM);
            }
            _ => {
                let tasks = crate::tasks::store(&f.config, &f.task.project).unwrap();
                let mut doc = tasks.load(&f.task.uuid).unwrap();
                doc.comment("New instructions", &Actor::Person, now())
                    .unwrap();
                tasks.save(&mut doc).unwrap();
            }
        }
        let r = timed(&f, operation);
        let result = ops::apply(&mut f.h.store, &service(), &r, DUE);
        assert_eq!(result.is_ok(), reason == "revision", "{reason} {result:?}");
        assert_eq!(
            response(&f, item).as_deref(),
            (reason == "human").then_some("Manual")
        );
        assert!(pending(&f, DUE + 100).is_empty());
    }
}

#[test]
fn no_answer_from_missing_untyped_or_authorizing_recommendations() {
    let mut value = json!({"op":"ask_routine","node":1,"generation":1,"attempt":"id"});
    assert!(serde_json::from_value::<ops::Operation>(value.clone()).is_err());
    for candidate in [
        "first",
        "permission",
        "trust",
        "approval",
        "merge",
        "delete",
        "secret",
    ] {
        value["recommended"] = json!(candidate);
        assert!(serde_json::from_value::<ops::Operation>(value.clone()).is_err());
    }
    value["recommended"] = json!("checks_first");
    value["text"] = json!("Approve this transfer?");
    assert!(serde_json::from_value::<ops::Operation>(value).is_err());
}

#[test]
fn the_member_cli_accepts_only_a_typed_question_and_replays_its_receipt() {
    let mut f = running();
    change(&mut f, Autonomy::NEW_TEAM);
    let mut input = json!({"request_id":uuid::Uuid::new_v4().to_string(),"team":TEAM,
        "expected_revision":f.h.store.team(TEAM).unwrap().unwrap().revision,
        "node":f.body.node,"generation":1,"attempt":f.body.id,"recommended":"report_summary"});
    for extra in [true, false, false] {
        if extra {
            input["text"] = json!("Grant access?");
        } else {
            input.as_object_mut().unwrap().remove("text");
        }
        let (child, path) = f.spawn(
            "team-member",
            &["ask-routine".into(), "--json".into()],
            &input.to_string(),
            false,
        );
        let output = child.wait_with_output().unwrap();
        let reply: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        assert_eq!(
            reply["reply"]["exit"],
            i32::from(extra),
            "{reply} {}",
            String::from_utf8_lossy(&output.stdout)
        );
    }
    assert_eq!(pending(&f, i64::MAX).len(), 1);
    let rows =
        f.h.store
            .questions(TEAM, f.body.node, 1, "m1")
            .unwrap()
            .rows;
    assert_eq!(rows.len(), 1);
    assert!(rows[0].question.contains("short summary"));
}

#[test]
fn explicit_planned_lead_task_needs_phase_approval_then_a_ready_attempt() {
    for person_gate in [false, true] {
        let mut f = Fixture::with_review_probe("codex", true, None, true);
        let node = f.h.store.next_draft_node(TEAM).unwrap();
        let mut draft = ops::publication::tests::input(&[node]);
        draft.nodes[0].assignee = Some("lead".into());
        let propose = SubmitDraftPhase { phase: 1, draft };
        assert!(f.h.run(&lead(&f), propose.clone()).is_err());
        change(&mut f, Autonomy::NEW_TEAM);
        f.h.run(&lead(&f), propose).unwrap();
        let approve = ApprovePhase {
            phase: 1,
            generation: 1,
            confirm_initial: false,
        };
        assert!(f.h.run(&lead(&f), approve.clone()).is_err());
        f.h.run(&person(), approve).unwrap();
        let work = f.h.store.publication_work(TEAM).unwrap().pop().unwrap();
        f.task = work.task;
        super::super::super::planned::write(&f.config, TEAM, node, &f.task.uuid, false).unwrap();
        f.h.run(
            &service(),
            ReconcilePublication {
                phase: 1,
                publication: work.publication,
            },
        )
        .unwrap();
        crate::teams::tasks::observe(&f.config.state, &f.task).unwrap();
        if person_gate {
            let scope =
                f.h.store
                    .phase_draft(TEAM, 1)
                    .unwrap()
                    .controls
                    .unwrap()
                    .scope;
            f.h.run(
                &person(),
                SetPhaseAcceptance {
                    scope,
                    acceptance: zerus_team_plan::Acceptance::Person,
                },
            )
            .unwrap();
            assert!(f
                .h
                .run(
                    &service(),
                    HandoutIntent {
                        node,
                        member: "lead".into(),
                        effect_request_id: uuid::Uuid::new_v4().to_string()
                    }
                )
                .is_err());
            continue;
        }
        f.body.node = node;
        f.body.member = "lead".into();
        f.body.id = f.h.intent(node, "lead");
        assert!(f.h.run(&lead(&f), Accept { node }).is_err());
        reported(&mut f);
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
}
