use super::*;

pub(super) fn call(f: &Fixture, action: &str) -> Value {
    let body = json!({"schema":1,"team":TEAM,"node":f.body.node});
    let (child, path) = f.spawn(action, &f.args(false), &body.to_string(), false);
    f.finish(child, path)
}
pub(super) fn reported(f: &mut Fixture) {
    reported_text(f, "Ready");
}
pub(super) fn reported_text(f: &mut Fixture, text: &str) {
    assert_eq!(f.run("submitted", false)["reply"]["state"], "submitted");
    f.h.run(
        &ops::tests::service(),
        ops::Operation::HandoutOutcome {
            effect_request_id: f.body.id.clone(),
            outcome: ops::HandoutOutcome::Submitted {
                receipt: "fixture".into(),
            },
        },
    )
    .unwrap();
    crate::teams::tasks::observe(&f.config.state, &f.task).unwrap();
    finish_report(f, text);
}
pub(super) fn finish_report(f: &mut Fixture, text: &str) {
    let store = crate::tasks::store(&f.config, &f.task.project).unwrap();
    let mut doc = store.load(&f.task.uuid).unwrap();
    let holder = doc.attempt(&f.body.id).unwrap().unwrap().executor;
    doc.report_attempt(
        &f.body.id,
        text,
        zerus_replica::execution::ReportKind::Ready,
        None,
        &Actor::Agent(holder),
        now(),
    )
    .unwrap();
    store.save(&mut doc).unwrap();
    drop(store);
    crate::teams::tasks::observe(&f.config.state, &f.task).unwrap();
    let generation = f.h.store.generation(TEAM, f.body.node).unwrap().unwrap();
    f.h.run(
        &ops::tests::service(),
        ops::Operation::RecordReport {
            node: f.body.node,
            generation,
            member: f.body.member.clone(),
            text: text.into(),
            commit: ops::tests::COMMIT.into(),
            notes: Vec::new(),
        },
    )
    .unwrap();
}
pub(super) fn accepted(f: &mut Fixture) {
    reported(f);
    f.h.run(&person(), ops::Operation::Accept { node: f.body.node })
        .unwrap();
    let decision = f.h.accept_decision(f.body.node);
    f.h.run(
        &ops::tests::service(),
        ops::Operation::RecordIntegration {
            node: f.body.node,
            decision,
            commit: ops::tests::COMMIT.into(),
        },
    )
    .unwrap();
}

#[test]
fn accepted_done_records_the_lead_and_a_restart_repeats_without_history() {
    let mut f = Fixture::new();
    accepted(&mut f);
    let before = f.h.store.team(TEAM).unwrap().unwrap().revision;
    let out = call(&f, "team-done");
    assert_eq!(out["reply"]["state"], "done", "{out}");
    let doc = f.document();
    assert_eq!(doc.stage().unwrap(), Stage::Done);
    assert_eq!(
        doc.view().unwrap().log.last().unwrap().actor,
        Actor::Agent(f.lead.clone())
    );
    let revision = doc.revision();
    assert_eq!(call(&f, "team-done")["reply"]["state"], "done");
    assert_eq!(f.document().revision(), revision);
    assert_eq!(f.h.store.team(TEAM).unwrap().unwrap().revision, before);
}

#[test]
fn done_refuses_each_missing_authority_without_a_task_write() {
    for change in 0..11 {
        let mut f = Fixture::new();
        accepted(&mut f);
        let db = f.h.store.db.as_ref().unwrap();
        match change {
            0 => {
                db.execute("DELETE FROM integration_facts", []).unwrap();
            }
            1 => {
                db.execute("UPDATE decisions SET generation=generation+1", [])
                    .unwrap();
            }
            2 => {
                db.execute("UPDATE decisions SET state='awaiting_owner'", [])
                    .unwrap();
            }
            3 => {
                db.execute(
                    "UPDATE teams SET home=?1",
                    [uuid::Uuid::new_v4().to_string()],
                )
                .unwrap();
            }
            4..=6 => {
                db.execute(
                    "UPDATE teams SET status=?1",
                    [format!(
                        "\"{}\"",
                        ["paused", "stopped", "archived"][change - 4]
                    )],
                )
                .unwrap();
            }
            7 => {
                db.execute(
                    "UPDATE node_identity SET task_uuid=?1",
                    [uuid::Uuid::new_v4().to_string()],
                )
                .unwrap();
            }
            8 => {
                db.execute("UPDATE decisions SET kind='return'", [])
                    .unwrap();
            }
            9 => {
                let store = crate::tasks::store(&f.config, &f.task.project).unwrap();
                let mut doc = store.load(&f.task.uuid).unwrap();
                doc.set_team(None, &Actor::Person, now()).unwrap();
                store.save(&mut doc).unwrap();
            }
            10 => {
                db.execute("INSERT INTO decisions(team,node,generation,actor,kind,text,state,stopped_ready) SELECT team,node,0,actor,kind,text,'settled',1 FROM decisions WHERE kind='accept'",[]).unwrap();
                let other = db.last_insert_rowid();
                db.execute("UPDATE integration_facts SET decision=?1", [other])
                    .unwrap();
            }
            _ => unreachable!(),
        }
        let before = f.document().revision();
        let out = call(&f, "team-done");
        assert_eq!(out["reply"]["state"], "refused", "{change}: {out}");
        assert_eq!(f.document().revision(), before, "{change}");
    }
}

#[test]
fn done_cutover_and_preview_off_write_nothing() {
    let mut f = Fixture::new();
    accepted(&mut f);
    let store = crate::tasks::store(&f.config, &f.task.project).unwrap();
    let mut project = store.project().unwrap();
    project
        .set_cutover_hold(true, &Actor::Person, now())
        .unwrap();
    store.save_project(&project).unwrap();
    drop(store);
    let before = f.document().revision();
    for _ in 0..2 {
        let out = call(&f, "team-done");
        assert_eq!(out["reply"]["state"], "cutting_over", "{out}");
        assert_eq!(out["reply"]["team"], TEAM);
        assert_eq!(out["reply"]["node"], f.body.node);
    }
    assert_eq!(f.document().revision(), before);
    std::fs::remove_file(f.config.state.join("teams/preview")).unwrap();
    for action in ["team-done", "team-clear"] {
        let (child, path) = f.spawn(action, &[], "not JSON", false);
        let out = f.finish(child, path);
        assert!(
            out["error"].as_str().unwrap().contains("teams_inactive"),
            "{out}"
        );
    }
    assert_eq!(f.document().revision(), before);
}

#[test]
fn a_restart_after_done_was_written_recovers_done_without_another_entry() {
    let mut f = Fixture::new();
    accepted(&mut f);
    let input = json!({"schema":1,"team":TEAM,"node":f.body.node});
    let (child, path) = f.spawn("crash-team-done", &f.args(false), &input.to_string(), false);
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(79));
    assert!(!path.exists());
    let revision = f.document().revision();
    let out = call(&f, "team-done");
    assert_eq!(out["reply"]["state"], "done", "{out}");
    assert_eq!(f.document().revision(), revision);
}

#[test]
fn an_accept_of_an_older_attempt_cannot_finish_a_persons_new_execution() {
    use zerus_replica::{
        execution::{NativeRequest, Origin, Receipt, ReportKind},
        Settlement,
    };
    for missing in [false, true] {
        let mut f = Fixture::new();
        accepted(&mut f);
        let store = crate::tasks::store(&f.config, &f.task.project).unwrap();
        let mut doc = store.load(&f.task.uuid).unwrap();
        let old = doc.attempt(&f.body.id).unwrap().unwrap();
        let native = old.delivery.unwrap();
        let id = uuid::Uuid::new_v4().to_string();
        doc.set_stage(Stage::Todo, &Actor::Person, now()).unwrap();
        doc.reserve_attempt(
            &id,
            Origin::Send,
            &old.executor,
            NativeRequest {
                machine: native.machine.clone(),
                name: native.name.clone(),
                run_id: native.run_id.clone(),
                conversation_id: native.conversation_id.clone(),
                digest: native.digest.clone(),
            },
            &Actor::Person,
            now(),
        )
        .unwrap();
        doc.settle_attempt(
            &id,
            Settlement::Receipt(&Receipt {
                request_id: id.clone(),
                name: native.name,
                run_id: native.run_id,
                conversation_id: native.conversation_id.clone(),
                first_message: native.conversation_id.is_empty(),
                digest: native.digest,
                submitted: true,
            }),
            &Actor::Person,
            now(),
        )
        .unwrap();
        doc.report_attempt(
            &id,
            "A different result",
            ReportKind::Ready,
            None,
            &Actor::Agent(old.executor),
            now(),
        )
        .unwrap();
        store.save(&mut doc).unwrap();
        let revision = doc.revision();
        drop(store);
        if missing {
            f.h.store
                .db
                .as_ref()
                .unwrap()
                .execute(
                    "DELETE FROM effects WHERE team=?1 AND node=?2",
                    params![TEAM, f.body.node],
                )
                .unwrap();
        }
        let out = call(&f, "team-done");
        assert_eq!(out["reply"]["state"], "refused", "{out}");
        assert_eq!(f.document().revision(), revision);
    }
}

#[test]
fn the_real_task_dispatch_finishes_the_stored_accepted_generation() {
    let mut f = Fixture::new();
    accepted(&mut f);
    let args: Vec<String> = std::iter::once("team-done".into())
        .chain(f.args(false))
        .collect();
    let body = json!({"schema":1,"team":TEAM,"node":f.body.node});
    let (child, path) = f.spawn("command", &args, &body.to_string(), false);
    let out = f.finish(child, path);
    assert_eq!(out["reply"]["state"], "done", "{out}");
    assert_eq!(out["exit"], 0);
    assert_eq!(f.document().stage().unwrap(), Stage::Done);
}

pub(super) fn report_from_cli(f: &mut Fixture, text: &str, blocked: bool) {
    assert_eq!(f.run("submitted", false)["reply"]["state"], "submitted");
    f.h.run(
        &ops::tests::service(),
        ops::Operation::HandoutOutcome {
            effect_request_id: f.body.id.clone(),
            outcome: ops::HandoutOutcome::Submitted {
                receipt: "fixture".into(),
            },
        },
    )
    .unwrap();
    crate::teams::tasks::observe(&f.config.state, &f.task).unwrap();
    let mut args = vec![
        "report-attempt".into(),
        f.task.uuid.clone(),
        "--attempt".into(),
        f.body.id.clone(),
        "--project".into(),
        f.task.project.clone(),
        "--json".into(),
    ];
    if blocked {
        args.push("--blocked".into());
    }
    let (child, path) = f.spawn("old-holder", &args, text, false);
    let response = f.finish(child, path);
    assert_eq!(response["ok"], true, "{response}");
    assert_eq!(
        response["reply"]["report"],
        if blocked { "blocked" } else { "ready" }
    );
    assert_eq!(response["reply"]["moved_to_review"], true);
    if blocked {
        args.pop();
        let (child, path) = f.spawn("old-holder", &args, "History only", false);
        let retry = f.finish(child, path);
        assert_eq!(retry["reply"]["outcome"], "not_applied", "{retry}");
    }
    crate::teams::tasks::observe(&f.config.state, &f.task).unwrap();
    let actual = crate::teams::tasks::report(&f.config.state, &f.task)
        .unwrap()
        .unwrap();
    assert_eq!(actual, text);
    let generation = f.h.store.generation(TEAM, f.body.node).unwrap().unwrap();
    f.h.run(
        &ops::tests::service(),
        ops::Operation::RecordReport {
            node: f.body.node,
            generation,
            member: "m1".into(),
            text: actual,
            commit: if blocked {
                String::new()
            } else {
                ops::tests::COMMIT.into()
            },
            notes: Vec::new(),
        },
    )
    .unwrap();
}

pub(super) fn lead(f: &Fixture) -> ops::Actor {
    ops::Actor::Session {
        person: "local".into(),
        team: TEAM.into(),
        member: "lead".into(),
        session: zerus_team_plan::model::SessionKey {
            machine: f.lead.machine.clone(),
            session_id: f.lead.session_id.clone(),
        },
    }
}

#[test]
fn explicit_reviews_survive_refused_native_and_session_intake() {
    use zerus_replica::ReviewOwner::*;
    for owner in [Person, Technical] {
        for native in [true, false] {
            let f = Fixture::with_review_probe("codex", native, Some(owner), true);
            let task = f.document().view().unwrap();
            assert!(task.team.is_none());
            assert_eq!(task.stage, Stage::Todo);
            let review = task.review_assignment.unwrap();
            assert_eq!(review.owner, owner);
            assert_eq!(review.criterion, "Check proof");
            assert!(f.h.store.queue(TEAM, 200, None).unwrap().rows.is_empty());
        }
    }
}

#[test]
fn blocked_cli_report_and_ready_retry_cannot_start_stages_or_finish_after_restart() {
    for lead_only in [true, false] {
        let mut f = Fixture::with_review_probe("codex", true, None, lead_only);
        report_from_cli(&mut f, "Deliberately neutral text", true);
        f.h.store = Store::open(&f.config.state).unwrap();
        let node = f.body.node;
        let view = f.document().view().unwrap();
        let report = &view.log[view.team_report_index().unwrap()];
        assert_eq!(
            report.report_outcome,
            Some(zerus_replica::execution::ReportKind::Blocked)
        );
        let evidence = f.h.store.task_evidence(TEAM, node).unwrap();
        assert!(evidence.stages.is_empty());
        assert_eq!(evidence.report.unwrap().outcome, "blocked");
        let items = f.h.store.inbox(TEAM, 200, None).unwrap().rows;
        assert!(items
            .iter()
            .any(|i| i.notes.iter().any(|n| n.code == "report_blocked")));
        for actor in [lead(&f), person()] {
            assert!(f.h.run(&actor, ops::Operation::Accept { node }).is_err());
        }
        assert_eq!(f.h.accept_decision(node), 0);
        assert_eq!(call(&f, "team-done")["reply"]["state"], "refused");
        assert_eq!(f.document().stage().unwrap(), Stage::Review);
        f.h.run(
            &lead(&f),
            ops::Operation::Return {
                node,
                reason: "Blocker resolved".into(),
            },
        )
        .unwrap();
        let next = f.h.reopen(node, "m1");
        assert_ne!(next, f.body.id);
    }
}

#[test]
fn a_changed_result_or_missing_pre_upgrade_proof_cannot_authorize_accept_or_done() {
    for after_accept in [false, true] {
        for legacy in [false, true] {
            let mut f = Fixture::with_review_probe("codex", true, None, true);
            report_from_cli(&mut f, "Ready", false);
            let node = f.body.node;
            if after_accept {
                f.h.run(&lead(&f), ops::Operation::Accept { node }).unwrap();
                let decision = f.h.accept_decision(node);
                f.h.run(
                    &ops::tests::service(),
                    ops::Operation::RecordIntegration {
                        node,
                        decision,
                        commit: ops::tests::COMMIT.into(),
                    },
                )
                .unwrap();
            }
            if legacy {
                f.h.store
                    .db
                    .as_ref()
                    .unwrap()
                    .execute("DELETE FROM task_results", [])
                    .unwrap();
            } else {
                let tasks = crate::tasks::store(&f.config, &f.task.project).unwrap();
                let mut doc = tasks.load(&f.task.uuid).unwrap();
                doc.set_title("Changed scope", &Actor::Person, now())
                    .unwrap();
                tasks.save(&mut doc).unwrap();
            }
            if !after_accept {
                assert!(f.h.run(&lead(&f), ops::Operation::Accept { node }).is_err());
            }
            assert_eq!(call(&f, "team-done")["reply"]["state"], "refused");
            assert_eq!(f.document().stage().unwrap(), Stage::Review);
        }
    }
}

#[test]
fn concurrent_review_assignments_are_visible_and_block_each_remaining_transition() {
    use zerus_replica::{Document, ReviewAssignment, ReviewOwner::*, Update};
    for owner in [Person, Technical] {
        for boundary in ["before_delivery", "before_accept", "before_done"] {
            let mut f = Fixture::with_review_probe("codex", true, None, true);
            let mut peer = TaskDoc::from_bytes(&f.document().snapshot().unwrap()).unwrap();
            let key = peer.team().unwrap().unwrap();
            peer.set_team(None, &Actor::Person, now()).unwrap();
            let review = ReviewAssignment::new(owner, "Check this independently".into()).unwrap();
            peer.set_review_assignment(Some(&review), &Actor::Person, now())
                .unwrap();
            peer.set_team(Some(&key), &Actor::Person, now()).unwrap();
            match boundary {
                "before_done" => accepted(&mut f),
                "before_accept" => reported(&mut f),
                _ => {}
            }
            let tasks = crate::tasks::store(&f.config, &f.task.project).unwrap();
            tasks
                .import_updates(vec![Update {
                    document: Document::Task(f.task.uuid.clone()),
                    bytes: peer.snapshot().unwrap(),
                }])
                .unwrap();
            drop(tasks);
            let task = f.document().view().unwrap();
            assert_eq!(task.team, Some(key));
            assert_eq!(task.review_assignment, Some(review));
            let node = f.body.node;
            match boundary {
                "before_delivery" => {
                    let out = f.run("submitted", false);
                    assert_ne!(out["reply"]["state"], "submitted", "{out}");
                    assert!(!f.config.state.join("submissions").exists());
                }
                "before_accept" => {
                    assert!(f.h.run(&lead(&f), ops::Operation::Accept { node }).is_err())
                }
                _ => assert_eq!(call(&f, "team-done")["reply"]["state"], "refused"),
            }
            assert_ne!(f.document().stage().unwrap(), Stage::Done);
        }
    }
}

#[test]
fn a_persons_classification_on_a_detached_copy_still_protects_the_exact_report() {
    use zerus_replica::{ReviewAssignment, ReviewOwner};
    let mut f = Fixture::with_review_probe("codex", true, None, true);
    reported(&mut f);
    let tasks = crate::tasks::store(&f.config, &f.task.project).unwrap();
    let mut doc = tasks.load(&f.task.uuid).unwrap();
    let key = doc.team().unwrap().unwrap();
    doc.set_team(None, &Actor::Person, now()).unwrap();
    let policy = ReviewAssignment::new(ReviewOwner::Technical, "Retest".into()).unwrap();
    doc.classify_review(&doc.revision(), Some(&policy), &Actor::Person, now())
        .unwrap();
    doc.set_team(Some(&key), &Actor::Person, now()).unwrap();
    tasks.save(&mut doc).unwrap();
    drop(tasks);
    assert_eq!(f.document().view().unwrap().review_assignment, Some(policy));
    assert!(f
        .h
        .run(&lead(&f), ops::Operation::Accept { node: f.body.node })
        .is_err());
}
