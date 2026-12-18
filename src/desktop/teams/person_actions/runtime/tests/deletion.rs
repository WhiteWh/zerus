use super::placement::{execute, labelled, plan, review};
use super::*;
use crate::teams::ops::tests::{create, person, TEAM_B};
use zerus_team_plan::model::ArchivedTeam;

fn target(h: &Harness, id: &str) -> ArchivedTeam {
    let team = h.store.team(id).unwrap().unwrap();
    ArchivedTeam {
        id: team.id,
        name: team.name,
        revision: team.revision,
    }
}

fn archives() -> Harness {
    let mut h = Harness::new();
    h.bind("lead");
    h.run(&person(), ops::Operation::Stop).unwrap();
    h.run(&person(), ops::Operation::Archive).unwrap();
    h.run_for(TEAM_B, &person(), create()).unwrap();
    h.run_for(TEAM_B, &person(), ops::Operation::Stop).unwrap();
    h.run_for(TEAM_B, &person(), ops::Operation::Archive)
        .unwrap();
    h
}

#[test]
fn deletion_reviews_both_identities_retires_archives_and_preserves_receipts() {
    let (h, mut runtime, _, _owner) = sample_for(archives());
    let targets = vec![target(&h, TEAM), target(&h, TEAM_B)];
    assert_eq!(targets[0].name, targets[1].name);
    let request = plan(&h, TeamAction::DeleteArchived { targets });
    let text = labelled(&mut runtime, &request);
    assert!(
        text.contains(TEAM) && text.contains(TEAM_B) && text.contains("Permanently"),
        "{text}"
    );
    let review = review(&mut runtime, &request);
    let reply = execute(&mut runtime, review.intent.clone());
    assert_eq!(reply["ok"], true, "{reply}");
    assert!(h.store.teams(10, None).unwrap().rows.is_empty());
    for id in [TEAM, TEAM_B] {
        assert!(h.store.team(id).unwrap().is_none());
        for table in [
            "members",
            "journal",
            "phases",
            "nodes",
            "node_archive",
            "cards",
        ] {
            let count: i64 = h
                .store
                .db
                .as_ref()
                .unwrap()
                .query_row(
                    &format!("SELECT count(*) FROM {table} WHERE team=?1"),
                    [id],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(count, 0, "{table}");
        }
    }
    let previous = super::super::lookup(&runtime.config, &runtime.scope, &review.intent).unwrap();
    assert_eq!(previous["reply"], reply);
    let reopened = Store::open(h.temp.path()).unwrap();
    assert!(reopened.teams(10, None).unwrap().rows.is_empty());
}

#[test]
fn deletion_needs_native_consent_and_revalidates_the_second_archive_in_the_writer() {
    let (mut h, mut runtime, _, _owner) = sample_for(archives());
    let targets = vec![target(&h, TEAM), target(&h, TEAM_B)];
    let raw = crate::teams::ops::tests::request(
        targets[0].revision,
        ops::Operation::DeleteArchived {
            targets: targets.clone(),
        },
    );
    assert!(ops::apply(&mut h.store, &person(), &raw, 1234).is_err());
    let request = plan(&h, TeamAction::DeleteArchived { targets });
    let review = review(&mut runtime, &request);
    let db = h.store.db.as_ref().unwrap();
    db.execute("UPDATE teams SET revision=revision+1 WHERE id=?1", [TEAM_B])
        .unwrap();
    let reply = execute(&mut runtime, review.intent);
    assert_ne!(reply["ok"], true);
    assert_eq!(h.store.teams(10, None).unwrap().rows.len(), 2);
    assert!(h.store.team(TEAM).unwrap().is_some());
}

#[test]
fn deletion_rejects_live_duplicates_and_unsettled_work() {
    let (mut h, runtime, _, _owner) = sample();
    let change = |h: &Harness| {
        Arc::new(plan(
            h,
            TeamAction::DeleteArchived {
                targets: vec![target(h, TEAM)],
            },
        ))
    };
    assert!(super::super::review(&runtime.config, &runtime.scope, change(&h), true).is_err());
    let member = target(&h, TEAM);
    assert!(!plan(
        &h,
        TeamAction::DeleteArchived {
            targets: vec![member.clone(), member]
        }
    )
    .valid());
    h.add(&person(), 1);
    h.run(&person(), ops::Operation::Stop).unwrap();
    h.run(&person(), ops::Operation::Archive).unwrap();
    assert!(super::super::review(&runtime.config, &runtime.scope, change(&h), true).is_err());
}

#[test]
fn deletion_waits_for_closed_keys_then_keeps_the_done_task_and_its_report() {
    use crate::teams::ops::tests::{fixture, service};
    use zerus_replica::{Actor, Position, ProjectStore, Stage, Target};
    use zerus_team_plan::model::TaskRef;
    let (mut h, mut runtime, _, _owner) = sample();
    let task = {
        let tasks = ProjectStore::open(&h.temp.path().join("replica"), "example-project").unwrap();
        let mut doc = tasks
            .new_task(
                "Keep this task",
                Stage::Todo,
                Target::Any,
                Actor::Person,
                &Position::End,
                "example",
                1,
            )
            .unwrap();
        let session = zerus_replica::SessionKey {
            machine: fixture().team.home,
            session: "codex/example".into(),
            session_id: "run_id:example".into(),
        };
        doc.record_send(&session, "request", &Actor::Person, 2)
            .unwrap();
        doc.report(
            "Ready",
            zerus_replica::execution::ReportKind::Ready,
            None,
            &Actor::Person,
            3,
        )
        .unwrap();
        doc.set_stage(Stage::Done, &Actor::Person, 4).unwrap();
        tasks.save(&mut doc).unwrap();
        (
            TaskRef {
                project: "example-project".into(),
                uuid: doc.uuid().into(),
            },
            doc.version(),
        )
    };
    h.bind("m1");
    let node = h
        .run(
            &person(),
            ops::Operation::AddTask {
                task: task.0.clone(),
                role: None,
                pipeline: None,
            },
        )
        .unwrap()
        .node
        .unwrap();
    h.observe(node, ops::TaskStage::Todo);
    h.submit(node, "m1");
    h.run(&person(), ops::Operation::Stop).unwrap();
    let decision = h.store.pending_cancels(TEAM, 1, 0).unwrap()[0].decision;
    h.run(
        &service(),
        ops::Operation::RecordCancel {
            node,
            decision,
            state: ops::CancelState::Released,
            reason: String::new(),
            attempt: 0,
            attempt_id: String::new(),
        },
    )
    .unwrap();
    h.run(
        &service(),
        ops::Operation::RecordKeyClear {
            node,
            state: ops::KeyClearState::Cleared,
            reason: String::new(),
        },
    )
    .unwrap();
    h.run(&person(), ops::Operation::Archive).unwrap();
    let request = plan(
        &h,
        TeamAction::DeleteArchived {
            targets: vec![target(&h, TEAM)],
        },
    );
    assert!(super::super::review(
        &runtime.config,
        &runtime.scope,
        Arc::new(request.clone()),
        true
    )
    .is_err());
    assert!(ops::deletion::pending(h.store.db.as_ref().unwrap(), TEAM).unwrap());
    h.store.mark_sweep_finished(TEAM).unwrap();
    assert!(!ops::deletion::pending(h.store.db.as_ref().unwrap(), TEAM).unwrap());
    let review = review(&mut runtime, &request);
    let response = execute(&mut runtime, review.intent);
    assert_eq!(response["ok"], true, "{response}");
    assert!(h.store.team(TEAM).unwrap().is_none());
    let tasks = ProjectStore::open(&h.temp.path().join("replica"), "example-project").unwrap();
    let doc = tasks.load(&task.0.uuid).unwrap();
    assert_eq!(doc.stage().unwrap(), Stage::Done);
    assert_eq!(doc.version(), task.1);
}

#[test]
fn deletion_rolls_back_both_teams_if_storage_refuses_the_second() {
    let (h, mut runtime, _, _owner) = sample_for(archives());
    let request = plan(
        &h,
        TeamAction::DeleteArchived {
            targets: vec![target(&h, TEAM), target(&h, TEAM_B)],
        },
    );
    let review = review(&mut runtime, &request);
    let db = h.store.db.as_ref().unwrap();
    db.execute_batch(&format!("CREATE TRIGGER refuse_delete BEFORE DELETE ON members WHEN OLD.team='{TEAM_B}' BEGIN SELECT RAISE(ABORT,'test refusal'); END;")).unwrap();
    let reply = execute(&mut runtime, review.intent);
    assert_ne!(reply["ok"], true);
    for id in [TEAM, TEAM_B] {
        assert!(h.store.team(id).unwrap().is_some());
        assert!(h.store.member(id, "lead").unwrap().is_some());
    }
}
