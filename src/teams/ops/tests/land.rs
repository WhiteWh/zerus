//! Exercise the real record/use path with an owned linked checkout and two
//! authoritative managed task documents, rather than cached observations.
use super::*;
use crate::teams::integrate::land::tests::Fixture;
use zerus_replica::{
    execution::{NativeRequest, Origin, Receipt as NativeReceipt, ReportKind},
    Actor as NativeActor, NewTask, ProjectStore, SessionKey as NativeSession, Settlement, Stage,
    Target, TaskDoc, TaskTeam,
};
use zerus_team_plan::{
    catalog::{Stage as PipelineStage, StageKind},
    land::{GateReport, Qualification, TaskScope},
    model::Acceptance,
};

fn document(project: &str, id: &str) -> TaskDoc {
    let mut doc = TaskDoc::create(NewTask {
        project,
        id,
        text: "Private Land fixture",
        stage: Stage::Todo,
        target: Target::Any,
        author: NativeActor::Person,
        rank: "V",
        now: 1,
    })
    .unwrap();
    doc.set_team(
        Some(&TaskTeam {
            team: TEAM.into(),
            home: fixture().team.home,
        }),
        &NativeActor::Person,
        2,
    )
    .unwrap();
    doc
}
fn managed(doc: &mut TaskDoc, id: &str, session: &SessionKey, ready: bool) {
    let executor = NativeSession {
        machine: session.machine.clone(),
        session: "fixture/member".into(),
        session_id: session.session_id.clone(),
    };
    let native = NativeRequest {
        machine: session.machine.clone(),
        name: executor.session.clone(),
        run_id: session.session_id.clone(),
        conversation_id: "conversation-fixture".into(),
        digest: "ab".repeat(32),
    };
    let attempt = doc
        .reserve_attempt(
            id,
            Origin::Send,
            &executor,
            native,
            &NativeActor::Person,
            10,
        )
        .unwrap();
    let d = attempt.delivery.unwrap();
    let receipt = NativeReceipt {
        request_id: id.into(),
        name: d.name.clone(),
        run_id: d.run_id.clone(),
        conversation_id: d.conversation_id.clone(),
        digest: d.digest.clone(),
        first_message: false,
        submitted: true,
    };
    doc.settle_attempt(id, Settlement::Receipt(&receipt), &NativeActor::Person, 11)
        .unwrap();
    let actor = NativeActor::Agent(executor);
    doc.begin_attempt(id, &actor, 12).unwrap();
    if ready {
        assert!(
            doc.report_attempt(
                id,
                "Implemented source",
                ReportKind::Ready,
                None,
                &actor,
                13
            )
            .unwrap()
            .moves
        );
    }
}
struct Land {
    h: Harness,
    git: Fixture,
    actor: Actor,
    q: Qualification,
}
impl Land {
    fn new() -> Self {
        let mut h = Harness::empty();
        let git = Fixture::new(h.temp.path());
        let mut op = create();
        let Operation::Create {
            bundle,
            base_commit,
            ..
        } = &mut op
        else {
            unreachable!()
        };
        *base_commit = git.source.main_base.clone();
        bundle.template.settings.land_allowed = true;
        bundle.template.settings.integration = Integration::Branch;
        let pipeline = bundle
            .pipelines
            .iter_mut()
            .find(|p| p.id == bundle.template.default_pipeline)
            .unwrap();
        pipeline.accept = Acceptance::Lead;
        pipeline.stages = vec![PipelineStage {
            kind: StageKind::LandV1,
            role: "reviewer".into(),
        }];
        h.run(&person(), op).unwrap();
        h.bind("lead");
        let implementer = h.bind("m1");
        let m = &git.member;
        let session = m.session.clone().unwrap();
        h.run(
            &service(),
            Operation::SetMemberSession {
                member: m.id.clone(),
                session: session.clone(),
                account: m.account.clone(),
                worktree: m.worktree.clone(),
                ownership_nonce: m.ownership_nonce.clone(),
            },
        )
        .unwrap();
        let actor = Actor::Session {
            person: "local".into(),
            team: TEAM.into(),
            member: m.id.clone(),
            session,
        };
        let project = fixture().team.project;
        ProjectStore::store_id(&h.temp.path().join("replica")).unwrap();
        let tasks = ProjectStore::open(&h.temp.path().join("replica"), &project).unwrap();
        let mut target_doc = document(&project, "T-target");
        tasks.save(&mut target_doc).unwrap();
        let target_task = TaskRef {
            project: project.clone(),
            uuid: target_doc.uuid().into(),
        };
        let target = h
            .run(
                &person(),
                Operation::AddTask {
                    task: target_task.clone(),
                    role: None,
                    pipeline: None,
                },
            )
            .unwrap()
            .node
            .unwrap();
        h.observe(target, TaskStage::Todo);
        let target_attempt = h.submit(target, "m1");
        let Actor::Session {
            session: implementer,
            ..
        } = implementer
        else {
            unreachable!()
        };
        managed(&mut target_doc, &target_attempt, &implementer, true);
        tasks.save(&mut target_doc).unwrap();
        drop(tasks);
        crate::teams::tasks::observe(h.temp.path(), &target_task).unwrap();
        h.run(
            &service(),
            Operation::RecordReport {
                node: target,
                generation: 1,
                member: "m1".into(),
                text: "Implemented source".into(),
                commit: git.source.reported_commit.clone(),
                notes: vec![],
            },
        )
        .unwrap();
        let stage = h
            .store
            .queue(TEAM, 200, None)
            .unwrap()
            .rows
            .into_iter()
            .find(|n| n.kind == NodeKind::Stage && n.stage_of == Some(target))
            .unwrap()
            .id;
        let tasks = ProjectStore::open(&h.temp.path().join("replica"), &project).unwrap();
        let mut stage_doc = document(&project, "T-land00");
        tasks.save(&mut stage_doc).unwrap();
        let stage_task = TaskRef {
            project: project.clone(),
            uuid: stage_doc.uuid().into(),
        };
        let creation = uuid::Uuid::new_v4().to_string();
        h.run(
            &service(),
            Operation::StageTaskIntent {
                node: stage,
                effect_request_id: creation.clone(),
            },
        )
        .unwrap();
        h.run(
            &service(),
            Operation::StageTaskOutcome {
                effect_request_id: creation,
                outcome: StageTaskOutcome::Created {
                    task: stage_task.clone(),
                },
            },
        )
        .unwrap();
        h.observe(stage, TaskStage::Todo);
        let stage_attempt = h.submit(stage, "m3");
        managed(
            &mut stage_doc,
            &stage_attempt,
            git.member.session.as_ref().unwrap(),
            false,
        );
        tasks.save(&mut stage_doc).unwrap();
        drop(tasks);
        let q = Qualification {
            stage: TaskScope {
                node: stage,
                generation: 1,
                task: stage_task,
                attempt_id: stage_attempt,
            },
            target: TaskScope {
                node: target,
                generation: 1,
                task: target_task,
                attempt_id: target_attempt,
            },
            source: git.source.clone(),
            gates: vec![GateReport {
                name: "root unit tests".into(),
                pass: true,
                evidence_sha256: "cd".repeat(32),
            }],
        };
        Self { h, git, actor, q }
    }
    fn run(&mut self, request: &Request) -> Result<Reply> {
        apply_with_repository(&mut self.h.store, &self.actor, request, 2000, &|_| {
            Ok(self.git.repo.clone())
        })
    }
    fn record_request(&self) -> Request {
        request(
            self.h.store.team(TEAM).unwrap().unwrap().revision,
            Operation::RecordLand {
                qualification: Box::new(self.q.clone()),
            },
        )
    }
    fn ready(&self, id: &str) -> serde_json::Value {
        super::super::land::readiness(&self.h.store, &self.actor, TEAM, id, &|_| {
            Ok(self.git.repo.clone())
        })
        .unwrap()
    }
    fn count(&self, table: &str) -> u64 {
        assert!(["land_receipts", "land_verdict_receipts", "verdicts"].contains(&table));
        self.h
            .store
            .db
            .as_ref()
            .unwrap()
            .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
            .unwrap()
    }
}

#[test]
fn land_record_is_an_immutable_local_observation_without_pipeline_or_git_effects() {
    let mut f = Land::new();
    let original = (
        f.h.node(f.q.stage.node),
        f.h.node(f.q.target.node),
        f.git.refs(),
    );
    let request = f.record_request();
    let reply = f.run(&request).unwrap();
    let receipt = reply.land_receipt.as_ref().unwrap();
    assert_eq!(receipt.qualification, f.q);
    assert_eq!(receipt.session, f.git.member.session.clone().unwrap());
    assert!(receipt.reported_by.starts_with("reported by "));
    assert!(receipt.main_observed_at_ms > 0);
    assert_eq!(
        original,
        (
            f.h.node(f.q.stage.node),
            f.h.node(f.q.target.node),
            f.git.refs()
        )
    );
    assert_eq!((f.count("land_receipts"), f.count("verdicts")), (1, 0));
    assert_eq!(f.ready(&request.request_id)["ready"], true);
    let db = f.h.store.db.as_ref().unwrap();
    for sql in [
        "UPDATE land_receipts SET generation=generation+1",
        "DELETE FROM land_receipts",
    ] {
        assert!(db.execute(sql, []).is_err(), "immutable original: {sql}");
    }
    // A reply lost after commit is recovered by the original request. Main
    // drift does not re-attest it or manufacture a second receipt.
    f.git.advance_main();
    assert_eq!(f.run(&request).unwrap(), reply);
    let readiness = f.ready(&request.request_id);
    assert_eq!(readiness["ready"], false);
    assert!(readiness["reason"]
        .as_str()
        .unwrap()
        .contains("local main changed"));
    assert_eq!(f.count("land_receipts"), 1);
    let mut changed = request.clone();
    let Operation::RecordLand { qualification } = &mut changed.operation else {
        unreachable!()
    };
    qualification.gates[0].pass = false;
    assert!(f.run(&changed).is_err());
}

#[test]
fn qualified_land_use_rechecks_the_original_and_keeps_merge_authority_separate() {
    for changed in [false, true] {
        let mut f = Land::new();
        let request = f.record_request();
        f.run(&request).unwrap();
        if changed {
            f.git.advance_main();
        }
        let before = f.git.refs();
        let request = request_fn(
            &f,
            Operation::LandVerdict {
                node: f.q.stage.node,
                generation: 1,
                receipt_id: request.request_id,
                text: "Reported gates reviewed; coordinator decides the PR".into(),
            },
        );
        let result = f.run(&request);
        if changed {
            assert!(result.unwrap_err().message.contains("local main changed"));
            assert_eq!(
                (f.count("verdicts"), f.count("land_verdict_receipts")),
                (0, 0)
            );
        } else {
            result.unwrap();
            assert_eq!(
                (f.count("verdicts"), f.count("land_verdict_receipts")),
                (1, 1)
            );
            assert_eq!(
                f.h.node(f.q.target.node).decided_by,
                None,
                "lead acceptance is still separate"
            );
        }
        assert_eq!(
            f.git.refs(),
            before,
            "Land never merges or writes a Git ref"
        );
    }
}
fn request_fn(f: &Land, op: Operation) -> Request {
    request(f.h.store.team(TEAM).unwrap().unwrap().revision, op)
}

#[test]
fn a_main_change_at_the_final_commit_boundary_rolls_back_audit_and_verdict() {
    for use_receipt in [false, true] {
        let mut f = Land::new();
        let record = f.record_request();
        if use_receipt {
            f.run(&record).unwrap();
        }
        let request = if use_receipt {
            request_fn(
                &f,
                Operation::LandVerdict {
                    node: f.q.stage.node,
                    generation: 1,
                    receipt_id: record.request_id,
                    text: "Reported gate evidence reviewed".into(),
                },
            )
        } else {
            record
        };
        let before = (
            f.h.node(f.q.stage.node),
            f.h.node(f.q.target.node),
            f.h.store.team(TEAM).unwrap().unwrap().revision,
            f.count("land_receipts"),
        );
        f.git.advance_main();
        let next = f
            .git
            .git(f.git.repo.git_dir.parent().unwrap(), &["rev-parse", "HEAD"]);
        f.git.git(
            f.git.repo.git_dir.parent().unwrap(),
            &["update-ref", "refs/heads/main", &f.q.source.main_base],
        );
        let repo = f.git.repo.git_dir.clone();
        super::super::land::FINAL_CHECK.with(|slot| {
            *slot.borrow_mut() = Some(Box::new(move || {
                let status = std::process::Command::new("/usr/bin/git")
                    .arg("--git-dir")
                    .arg(repo)
                    .args(["update-ref", "refs/heads/main", &next])
                    .status()
                    .unwrap();
                assert!(status.success());
            }))
        });
        let error = f.run(&request).unwrap_err();
        assert!(error.message.contains("local main changed"), "{error:?}");
        assert_eq!(
            (
                f.h.node(f.q.stage.node),
                f.h.node(f.q.target.node),
                f.h.store.team(TEAM).unwrap().unwrap().revision,
                f.count("land_receipts")
            ),
            before
        );
        assert_eq!(
            (f.count("verdicts"), f.count("land_verdict_receipts")),
            (0, 0)
        );
        assert!(
            f.run(&request).is_err(),
            "the original refusal never replays the work"
        );
    }
}

#[test]
fn a_changed_native_task_or_store_copy_invalidates_readiness_without_adoption() {
    for change in ["task", "copy"] {
        let mut f = Land::new();
        let record = f.record_request();
        f.run(&record).unwrap();
        if change == "task" {
            let tasks =
                ProjectStore::open(&f.h.temp.path().join("replica"), &f.q.target.task.project)
                    .unwrap();
            let mut doc = tasks.load(&f.q.target.task.uuid).unwrap();
            let identity = doc.managed_identity().unwrap();
            doc.comment("Additional review evidence", &NativeActor::Person, 99)
                .unwrap();
            assert_eq!(doc.managed_identity().unwrap(),identity,"the changed task version, not a changed execution label, must invalidate the receipt");
            tasks.save(&mut doc).unwrap();
        } else {
            std::fs::write(
                f.h.temp.path().join("replica/store-id"),
                uuid::Uuid::new_v4().to_string(),
            )
            .unwrap();
        }
        assert_eq!(f.ready(&record.request_id)["ready"], false, "{change}");
        let req = request_fn(
            &f,
            Operation::LandVerdict {
                node: f.q.stage.node,
                generation: 1,
                receipt_id: record.request_id,
                text: "Must refuse changed native evidence".into(),
            },
        );
        assert!(f.run(&req).is_err(), "{change}");
        assert_eq!(
            (f.count("verdicts"), f.count("land_verdict_receipts")),
            (0, 0)
        );
    }
}

#[test]
fn qualified_land_delivery_explains_the_receipt_boundary_and_original_scope() {
    let f = Land::new();
    let team = f.h.store.team(TEAM).unwrap().unwrap();
    let stage = f.h.node(f.q.stage.node);
    let text = crate::teams::tasks::context::build_delivery(
        &f.h.store,
        &team,
        &stage,
        &f.git.member,
        &team.base_commit,
        None,
    )
    .unwrap();
    for expected in [
        "Qualified landing",
        "hgs team record-land",
        "hgs team land-ready",
        "hgs team land-verdict",
        "reported by your member session",
        "plain pass cannot",
        "writes no Git ref",
        "coordinator keeps PR and merge decisions",
        "Never substitute a latest attempt",
    ] {
        assert!(text.contains(expected), "missing {expected}: {text}");
    }
    assert!(text.contains(&format!("node {} of team {}", stage.id, TEAM)));
    assert!(text.len() <= 12_000);
}

#[test]
fn land_refuses_changed_attempts_failed_gate_claims_and_nonholders() {
    for change in [
        "stage_attempt",
        "target_attempt",
        "target_generation",
        "head",
        "gate",
        "lead",
    ] {
        let mut f = Land::new();
        if change == "gate" {
            f.q.gates[0].pass = false;
            let request = f.record_request();
            f.run(&request).unwrap();
            assert_eq!(f.ready(&request.request_id)["ready"], false);
            let request = request_fn(
                &f,
                Operation::LandVerdict {
                    node: f.q.stage.node,
                    generation: 1,
                    receipt_id: request.request_id,
                    text: "Must refuse".into(),
                },
            );
            assert!(f.run(&request).is_err());
            assert_eq!(f.count("verdicts"), 0);
            continue;
        }
        match change {
            "stage_attempt" => f.q.stage.attempt_id = uuid::Uuid::new_v4().to_string(),
            "target_attempt" => f.q.target.attempt_id = uuid::Uuid::new_v4().to_string(),
            "target_generation" => f.q.target.generation += 1,
            "head" => {
                f.git.git(
                    &f.git.worktree,
                    &[
                        "commit",
                        "-q",
                        "--allow-empty",
                        "-m",
                        "changed qualification",
                    ],
                );
            }
            "lead" => {
                f.actor = Actor::Session {
                    person: "local".into(),
                    team: TEAM.into(),
                    member: "lead".into(),
                    session: f
                        .h
                        .store
                        .member(TEAM, "lead")
                        .unwrap()
                        .unwrap()
                        .session
                        .unwrap(),
                }
            }
            _ => unreachable!(),
        }
        let before = (
            f.h.node(f.q.stage.node),
            f.h.node(f.q.target.node),
            f.git.refs(),
        );
        let request = f.record_request();
        assert!(f.run(&request).is_err(), "{change}");
        assert_eq!(f.count("land_receipts"), 0, "{change}");
        assert_eq!(
            (
                f.h.node(f.q.stage.node),
                f.h.node(f.q.target.node),
                f.git.refs()
            ),
            before,
            "{change}"
        );
    }
}

#[test]
#[ignore = "requires the pinned predecessor reader and private runner"]
fn land_two_engines_candidate_keeps_the_versioned_stage_until_old_refusal() {
    use std::io::Read;
    let root = std::path::PathBuf::from(std::env::var_os("ZERUS_TEAMS_LAND_PROBE").unwrap());
    let mut f = Land::new();
    let request = f.record_request();
    f.run(&request).unwrap();
    let before = (
        f.h.node(f.q.stage.node),
        f.h.node(f.q.target.node),
        f.count("verdicts"),
        f.count("land_receipts"),
        f.git.refs(),
    );
    let ready = serde_json::json!({"state":f.h.temp.path(),"actor":f.actor,"node":f.q.stage.node});
    std::fs::write(root.join("ready.tmp"), serde_json::to_vec(&ready).unwrap()).unwrap();
    std::fs::rename(root.join("ready.tmp"), root.join("ready.json")).unwrap();
    let mut release = Vec::new();
    std::io::stdin().take(32).read_to_end(&mut release).unwrap();
    assert_eq!(
        release, b"release\n",
        "only the private owner can finish this fixture"
    );
    assert!(root.join("old-refusal.json").is_file());
    assert_eq!(
        (
            f.h.node(f.q.stage.node),
            f.h.node(f.q.target.node),
            f.count("verdicts"),
            f.count("land_receipts"),
            f.git.refs()
        ),
        before
    );
}
