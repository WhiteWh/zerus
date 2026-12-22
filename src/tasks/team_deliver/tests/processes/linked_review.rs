//! Real task and team stores, private command children and a synthetic
//! delivery port. Nothing here changes the machine's preview policy.
use super::*;
use completion_tests::{call, finish_report, lead, report_from_cli, reported};
use ops::{
    tests::{service, COMMIT},
    Operation::*,
};
use zerus_replica::ReviewOwner::{self, Person, Technical};

fn target(f: &Fixture, rev: &str, reviewer: Option<&str>, mode: &str) -> Value {
    let mut args = vec![
        "target".into(),
        f.task.uuid.clone(),
        "team".into(),
        TEAM.into(),
        "--project".into(),
        f.task.project.clone(),
        "--retain-review".into(),
        rev.into(),
        "--json".into(),
    ];
    if let Some(id) = reviewer {
        args.extend(["--team-reviewer".into(), id.into()])
    }
    let (child, path) = f.spawn(mode, &args, "", false);
    f.finish(child, path)
}

fn queue(owner: ReviewOwner, lead_works: bool) -> Fixture {
    let mut f = Fixture::with_policy("codex", true, Some(owner), true, lead_works);
    let id = (owner == Technical).then_some("m3");
    if id.is_some() {
        f.bind("m3", &f.lead.machine.clone());
    }
    rename(&f, "Review checkout copy");
    let rev = f.document().revision();
    let result = target(&f, &rev, id, "agent");
    assert_eq!(result["reply"]["team"]["queued"], true, "{result}");
    f.body.node = result["reply"]["team"]["node"].as_u64().unwrap() as u32;
    let after = f.document().revision();
    assert_eq!(
        target(&f, &rev, id, "agent")["reply"]["team"]["node"],
        f.body.node
    );
    assert_eq!(after, f.document().revision());
    if lead_works {
        let mut op = ops::tests::route(f.body.node);
        if let Route { assignee, .. } = &mut op {
            *assignee = Some("lead".into());
        }
        f.h.run(&lead(&f), op).unwrap();
        f.body.member = "lead".into();
    }
    f.body.id = f.h.intent(f.body.node, &f.body.member);
    f
}

fn read(f: &Fixture, mode: &str) -> Value {
    let (child, path) = f.spawn(
        mode,
        &[
            "evidence".into(),
            "--team".into(),
            TEAM.into(),
            "--node".into(),
            f.body.node.to_string(),
            "--json".into(),
        ],
        "",
        false,
    );
    f.finish(child, path)["reply"].clone()
}

fn card(f: &Fixture) -> u64 {
    let e = read(f, "team-lead");
    assert_eq!(e["task_review"]["state"], "awaiting_review", "{e}");
    e["task_review"]["card"].as_u64().unwrap()
}

fn choose(card: u64, pass: bool) -> ops::Operation {
    DecideCard {
        card,
        decision: if pass { "approve" } else { "reject" }.into(),
    }
}

fn integrate(f: &mut Fixture) {
    let decision = f.h.accept_decision(f.body.node);
    assert_ne!(decision, 0);
    f.h.run(
        &service(),
        RecordIntegration {
            node: f.body.node,
            decision,
            commit: COMMIT.into(),
        },
    )
    .unwrap();
}

fn finish(f: &mut Fixture) {
    integrate(f);
    let out = call(f, "team-done");
    assert_eq!(out["reply"]["state"], "done", "{out}");
    let doc = f.document();
    let v = doc.view().unwrap();
    assert_eq!(v.stage, Stage::Done);
    assert_eq!(v.uuid, f.task.uuid);
    assert_eq!(v.review_assignment.unwrap().criterion, "Check proof");
    assert!(v.log.last().unwrap().text.contains("after Tasks review"));
    assert_eq!(call(f, "team-done")["reply"]["state"], "done");
    assert_eq!(doc.revision(), f.document().revision());
}

fn no_accept(f: &mut Fixture) {
    let node = f.body.node;
    for actor in [lead(f), person(), service()] {
        assert!(f.h.run(&actor, Accept { node }).is_err());
    }
    assert_eq!(f.h.accept_decision(node), 0);
    assert_ne!(call(f, "team-done")["reply"]["state"], "done");
    assert_eq!(f.document().stage().unwrap(), Stage::Review);
}

#[test]
fn t44_lead_checkout_copy_requires_an_exact_person_verdict() {
    let mut f = queue(Person, true);
    reported(&mut f);
    let c = card(&f);
    no_accept(&mut f);
    assert!(f.h.run(&lead(&f), choose(c, true)).is_err());
    let mut doc = f.document();
    assert!(doc.set_stage(Stage::Done, &Actor::Person, now()).is_err());
    assert!(doc
        .finish_team_accepted(&Actor::Agent(f.lead.clone()), now())
        .is_err());
    let evidence = read(&f, "team-lead");
    let answer = json!({"request_id":uuid::Uuid::new_v4().to_string(), "team":TEAM,
        "expected_revision":evidence["revision"], "card":c, "decision":"approve"});
    let (reply, exit) = crate::teams::fixture_terminal(&f.config, "decide", &answer);
    assert_ne!(exit, 0, "{reply}");
    assert_eq!(reply["error"]["code"], "not_allowed", "{reply}");
    assert_eq!(card(&f), c);
    let v = &evidence["task_review"];
    assert_eq!(v["task"]["uuid"], f.task.uuid);
    assert_eq!(v["attempt"], f.body.id);
    assert_eq!(v["commit"], COMMIT);
    assert_eq!(v["criterion"], "Check proof");
    let prompt =
        crate::desktop::teams::person_gesture::fixture_card_prompt(&f.h.store, c, "approve");
    assert!(
        prompt.contains("Check proof") && prompt.contains(COMMIT) && prompt.contains(&f.body.id),
        "{prompt}"
    );
    let projection =
        zerus_client_core::upstream_teams::evidence::project(&evidence, TEAM, u64::from(f.body.node))
            .unwrap();
    assert_eq!(projection.task_review.unwrap().card, Some(c));
    let mut stale = evidence.clone();
    stale["task_review"]["attempt"] = json!(uuid::Uuid::new_v4().to_string());
    assert!(
        zerus_client_core::upstream_teams::evidence::project(&stale, TEAM, u64::from(f.body.node)).is_err()
    );
    f.h.run(&person(), choose(c, true)).unwrap();
    assert!(f.h.run(&person(), choose(c, false)).is_err());
    assert_eq!(
        read(&f, "team-lead")["task_review"]["actor"]["kind"],
        "person"
    );
    finish(&mut f);
}

fn verdict_input(f: &Fixture, pass: bool) -> Value {
    let e = read(f, "verdict");
    let v = &e["task_review"];
    assert_eq!(v["reviewer"], "m3", "{e}");
    json!({"request_id":uuid::Uuid::new_v4().to_string(),"team":TEAM,
        "expected_revision":e["revision"],"node":f.body.node,"generation":v["generation"],
        "attempt":v["attempt"],"digest":v["digest"],"commit":v["commit"],
        "pass":pass,"findings":"Reviewed the full checkout copy and fixture proof."})
}
fn verdict(f: &Fixture, mode: &str, input: &Value) -> Value {
    let (child, path) = f.spawn(
        mode,
        &["review-verdict".into(), "--json".into()],
        &input.to_string(),
        false,
    );
    f.finish(child, path)
}

#[test]
fn technical_reviewer_reads_only_the_assigned_node_and_cannot_accept() {
    let mut f = queue(Technical, false);
    report_from_cli(&mut f, "Checkout copy is ready.", false);
    no_accept(&mut f);
    assert!(read(&f, "team-member")["task_review"].is_null());
    for key in ["attempt", "commit", "digest", "generation", "actor"] {
        let mut wrong = verdict_input(&f, true);
        wrong[key] = if key == "generation" {
            json!(88)
        } else {
            json!("a".repeat(40))
        };
        assert_ne!(verdict(&f, "verdict", &wrong)["exit"], 0);
    }
    for actor in ["team-member", "team-lead"] {
        assert_ne!(verdict(&f, actor, &verdict_input(&f, true))["exit"], 0);
    }
    let input = verdict_input(&f, true);
    let ok = verdict(&f, "verdict", &input);
    assert_eq!(ok["exit"], 0, "{ok}");
    assert_eq!(verdict(&f, "verdict", &input), ok);
    let e = read(&f, "team-lead");
    assert_eq!(e["task_review"]["state"], "passed");
    assert_eq!(e["task_review"]["actor"]["member"], "m3");
    let projection =
        zerus_client_core::upstream_teams::evidence::project(&e, TEAM, u64::from(f.body.node)).unwrap();
    assert_eq!(projection.task_review.unwrap().state, "passed");
    assert_eq!(f.h.accept_decision(f.body.node), 0);
    f.h.run(&lead(&f), Accept { node: f.body.node }).unwrap();
    finish(&mut f);
}

#[test]
fn rejection_reopens_the_same_task_and_invalidates_the_old_verdict() {
    let mut f = queue(Person, false);
    report_from_cli(&mut f, "First checkout copy.", false);
    let c = card(&f);
    f.h.run(&person(), choose(c, false)).unwrap();
    let old = f.body.id.clone();
    reopen(&mut f);
    let fresh = card(&f);
    assert_ne!(fresh, c);
    assert!(f.h.run(&person(), choose(c, true)).is_err());
    no_accept(&mut f);
    let doc = f.document();
    assert!(doc.attempt(&old).unwrap().is_some());
    assert_eq!(doc.queued_team_review().unwrap().0.owner, Person);
    f.h.run(&person(), choose(fresh, true)).unwrap();
    finish(&mut f);
}

fn reopen(f: &mut Fixture) {
    let old = f.body.id.clone();
    f.body.id = f.h.reopen(f.body.node, "m1");
    assert_ne!(old, f.body.id);
    let r = f.run("submitted", false);
    assert_eq!(r["reply"]["state"], "submitted", "{r}");
    f.h.reopen_outcome(
        &f.body.id,
        ops::HandoutOutcome::Submitted {
            receipt: "new".into(),
        },
    );
    crate::teams::tasks::observe(&f.config.state, &f.task).unwrap();
    finish_report(f, "Revised checkout copy.");
}

#[test]
fn blocked_reports_offer_no_review_and_old_intake_does_not_opt_in() {
    for owner in [Person, Technical] {
        let mut f = queue(owner, false);
        report_from_cli(&mut f, "Awaiting copy", true);
        let e = read(&f, "team-lead");
        assert_eq!(e["report"]["outcome"], "blocked", "{e}");
        assert_eq!(e["task_review"]["state"], "no_ready_report");
        no_accept(&mut f);
    }
}

#[test]
fn higher_gates_stale_intake_and_impersonation_cannot_create_links() {
    for staged in [false, true] {
        let f = Fixture::with_review_probe("codex", true, Some(Person), !staged);
        let rev = f.document().revision();
        for (v, member, actor) in [
            ("stale", None, "agent"),
            (&rev, Some("m1"), "agent"),
            (&rev, None, "old-holder"),
        ] {
            assert_ne!(
                target(&f, v, member, actor)["reply"]["team"]["queued"],
                true
            );
        }
        if staged {
            f.h.store.db.as_ref().unwrap().execute(
                "UPDATE teams SET bundle=json_set(bundle,'$.pipelines[0].accept','person') WHERE id=?1",[TEAM]).unwrap();
            assert_ne!(
                target(&f, &rev, None, "agent")["reply"]["team"]["queued"],
                true
            );
        }
        assert_eq!(f.document().revision(), rev);
        assert!(f.document().team().unwrap().is_none());
    }
}

#[test]
fn opposite_person_decisions_have_one_winner_and_one_replayable_receipt() {
    let mut f = queue(Person, false);
    reported(&mut f);
    let c = card(&f);
    let rev = f.h.store.team(TEAM).unwrap().unwrap().revision;
    let requests = [true, false].map(|pass| ops::tests::request(rev, choose(c, pass)));
    let admissions = requests.each_ref().map(|request| {
        crate::desktop::teams::person_gesture::Admission::fixture(&f.h.store, request)
    });
    let barrier = std::sync::Barrier::new(2);
    let winners = std::thread::scope(|s| {
        let writers = requests.each_ref().map(|request| {
            let path = &f.config.state;
            let gate = &barrier;
            s.spawn(move || {
                let mut store = Store::open(path).unwrap();
                gate.wait();
                ops::tests::apply_fixture(&mut store, &person(), request, 555).is_ok()
            })
        });
        writers.map(|w| w.join().unwrap())
    });
    assert_ne!(winners[0], winners[1]);
    let winner = &requests[usize::from(!winners[0])];
    let mut store = Store::open(&f.config.state).unwrap();
    // Only the original gesture can replay. Rebuilding one from the closed
    // card would silently change its evidence.
    let proof = admissions
        .into_iter()
        .nth(usize::from(!winners[0]))
        .unwrap();
    ops::apply_with_gesture(&mut store, &person(), winner, 666, Some(proof)).unwrap();
    let evidence = store
        .task_evidence(TEAM, f.body.node)
        .unwrap()
        .task_review
        .unwrap();
    assert_eq!(evidence["verdict"], winner.request_id);
    assert_eq!(
        evidence["state"],
        if winners[0] { "passed" } else { "returned" }
    );
    assert_eq!(f.h.accept_decision(f.body.node) != 0, winners[0]);
}

fn rename(f: &Fixture, title: &str) {
    let store = crate::tasks::store(&f.config, &f.task.project).unwrap();
    let mut doc = store.load(&f.task.uuid).unwrap();
    doc.set_title(title, &Actor::Person, now()).unwrap();
    store.save(&mut doc).unwrap();
}

#[test]
fn changed_result_is_refused_before_verdict_acceptance_and_done() {
    for when in ["pending", "passed", "integrated"] {
        let mut f = queue(Technical, false);
        reported(&mut f);
        let v = verdict_input(&f, true);
        if when != "pending" {
            let result = verdict(&f, "verdict", &v);
            assert_eq!(result["exit"], 0, "{result}");
        }
        if when == "integrated" {
            f.h.run(&lead(&f), Accept { node: f.body.node }).unwrap();
            integrate(&mut f);
        }
        let title = f.document().title();
        rename(&f, "Different checkout wording");
        rename(&f, &title);
        if when == "pending" {
            assert_ne!(verdict(&f, "verdict", &v)["exit"], 0);
        }
        if when == "integrated" {
            assert_ne!(call(&f, "team-done")["reply"]["state"], "done");
            assert_eq!(f.document().stage().unwrap(), Stage::Review);
        } else {
            no_accept(&mut f);
        }
    }
}

#[test]
fn paused_held_and_superseded_reviews_stay_closed_to_approval() {
    let mut f = queue(Person, false);
    reported(&mut f);
    let node = f.body.node;
    let c = card(&f);
    for (hold, release) in [(Pause, Resume), (Hold { node }, Release { node })] {
        f.h.run(&person(), hold).unwrap();
        assert!(f.h.run(&person(), choose(c, true)).is_err());
        f.h.run(&person(), release).unwrap();
    }
    f.h.run(
        &lead(&f),
        Return {
            node,
            reason: "Revise the wording".into(),
        },
    )
    .unwrap();
    assert!(f.h.run(&person(), choose(c, true)).is_err());
    assert_eq!(f.h.accept_decision(node), 0);
}

fn pipeline_verdict(f: &Fixture, pass: bool) -> Value {
    let v = json!({"request_id":uuid::Uuid::new_v4().to_string(),"team":TEAM,
        "expected_revision":f.h.store.team(TEAM).unwrap().unwrap().revision,"node":f.body.node,
        "generation":f.h.store.generation(TEAM,f.body.node).unwrap().unwrap(),"pass":pass,
        "text":"Independent stage findings for the exact checkout copy."});
    let (child, path) = f.spawn(
        "verdict",
        &["verdict".into(), "--json".into()],
        &v.to_string(),
        false,
    );
    f.finish(child, path)
}

#[test]
fn pipeline_review_is_bound_to_the_packet_and_never_substitutes_for_the_owner() {
    for case in ["pass", "fail", "changed"] {
        let mut f = Fixture::with_review_probe("codex", true, Some(Person), false);
        f.bind("m3", &f.lead.machine.clone());
        let res = target(&f, &f.document().revision(), None, "agent");
        assert_eq!(res["reply"]["team"]["queued"], true, "{res}");
        f.body.node = res["reply"]["team"]["node"].as_u64().unwrap() as u32;
        f.body.id = f.h.intent(f.body.node, "m1");
        reported(&mut f);
        let parent = f.task.clone();
        let node = f.body.node;
        no_accept(&mut f);
        assert_eq!(
            read(&f, "team-lead")["task_review"]["state"],
            "awaiting_stages"
        );
        let stage =
            f.h.store
                .queue(TEAM, 200, None)
                .unwrap()
                .rows
                .into_iter()
                .find(|n| n.stage_of == Some(node))
                .unwrap();
        f.body.node = stage.id;
        f.body.id = uuid::Uuid::new_v4().to_string();
        f.body.member = "m3".into();
        f.h.run(
            &service(),
            StageTaskIntent {
                node: stage.id,
                effect_request_id: f.body.id.clone(),
            },
        )
        .unwrap();
        f.task = stage_tests::created(&mut f);
        crate::teams::tasks::observe(&f.config.state, &f.task).unwrap();
        f.body.id = f.h.intent(stage.id, "m3");
        assert_eq!(f.run("submitted", false)["reply"]["state"], "submitted");
        f.h.outcome(
            &f.body.id,
            ops::HandoutOutcome::Submitted {
                receipt: "stage".into(),
            },
        );
        crate::teams::tasks::observe(&f.config.state, &f.task).unwrap();
        assert_ne!(pipeline_verdict(&f, true)["exit"], 0);
        finish_report(&mut f, "Checked the wording.");
        let result = pipeline_verdict(&f, case != "fail");
        assert_eq!(result["exit"], 0, "{result}");
        if case == "pass" {
            let completed = call(&f, "team-done");
            assert_eq!(completed["reply"]["state"], "done", "{completed}");
            crate::teams::tasks::observe(&f.config.state, &f.task).unwrap();
        }
        f.task = parent;
        f.body.node = node;
        no_accept(&mut f);
        if case == "fail" {
            assert!(read(&f, "team-lead")["task_review"]["card"].is_null());
            continue;
        }
        let c = card(&f);
        if case == "changed" {
            f.h.store
                .db
                .as_ref()
                .unwrap()
                .execute(
                    "UPDATE verdicts SET text='changed' WHERE team=?1 AND node=?2",
                    params![TEAM, stage.id],
                )
                .unwrap();
            assert!(f.h.run(&person(), choose(c, true)).is_err());
            no_accept(&mut f);
            continue;
        }
        f.h.run(&person(), choose(c, true)).unwrap();
        finish(&mut f);
    }
}

#[test]
fn technical_rework_preserves_history_and_an_old_pass_cannot_release_another_attempt() {
    let mut f = queue(Technical, false);
    reported(&mut f);
    let mut stale = verdict_input(&f, true);
    let returned = verdict(&f, "verdict", &verdict_input(&f, false));
    assert_eq!(returned["exit"], 0, "{returned}");
    assert_eq!(read(&f, "verdict")["task_review"]["state"], "returned");
    reopen(&mut f);
    let new = verdict_input(&f, true);
    assert_ne!(stale["attempt"], new["attempt"]);
    stale["expected_revision"] = new["expected_revision"].clone();
    assert_ne!(verdict(&f, "verdict", &stale)["exit"], 0);
    no_accept(&mut f);
    let passed = verdict(&f, "verdict", &verdict_input(&f, true));
    assert_eq!(passed["exit"], 0, "{passed}");
    let log = f.h.store.journal(TEAM, 100, None).unwrap();
    for (event, attempt) in [
        ("task_review_returned", &stale["attempt"]),
        ("task_review_passed", &new["attempt"]),
    ] {
        assert!(log.rows.iter().any(|e| e.kind == event
            && e.text.contains(attempt.as_str().unwrap())
            && e.actor["member"] == "m3"));
    }
    f.h.run(&lead(&f), Accept { node: f.body.node }).unwrap();
    finish(&mut f);
}

#[test]
fn no_blanket_grant_and_missing_or_changed_approval_blocks_the_last_write() {
    for case in ["missing", "changed", "commit"] {
        let mut f = queue(Person, false);
        reported(&mut f);
        let c = card(&f);
        let mut settings = f.h.store.team(TEAM).unwrap().unwrap().settings;
        settings.delegations.merge_accepted = false;
        f.h.run(&person(), ChangeSettings { settings }).unwrap();
        f.h.run(&person(), choose(c, true)).unwrap();
        let db = f.h.store.db.as_ref().unwrap();
        let integration:u64=db.query_row("SELECT seq FROM cards WHERE kind='integration' AND state='open' AND team=?1 AND node=?2", params![TEAM,f.body.node],|r|r.get(0)).unwrap();
        assert_ne!(c, integration);
        if case == "commit" {
            db.execute("UPDATE task_reviews SET commit_id=?1", ["a".repeat(40)])
                .unwrap();
            assert!(f.h.run(&person(), choose(integration, true)).is_err());
            continue;
        }
        f.h.run(&person(), choose(integration, true)).unwrap();
        integrate(&mut f);
        let db = f.h.store.db.as_ref().unwrap();
        db.execute(
            if case == "changed" {
                "UPDATE task_reviews SET actor='{}'"
            } else {
                "DELETE FROM task_reviews"
            },
            [],
        )
        .unwrap();
        let rev = f.document().revision();
        assert_ne!(call(&f, "team-done")["reply"]["state"], "done");
        assert_eq!(f.document().revision(), rev);
    }
}

#[test]
fn reviewer_replacement_cannot_inherit_the_original_seats_authority() {
    let mut f = queue(Technical, false);
    reported(&mut f);
    let proof = verdict_input(&f, true);
    let db = f.h.store.db.as_ref().unwrap();
    // Model the completed replacement under the same seat ID. Neither
    // session is the one named by both the assignment and current roster.
    let replacement = "launch_id:00000000-0000-4000-8000-000000000033";
    db.execute("UPDATE members SET session_id=?1,data=json_set(data,'$.session.session_id',?1) WHERE team=?2 AND id='m3'",params![replacement,TEAM]).unwrap();
    let mut actor = lead(&f);
    if let ops::Actor::Session {
        member, session, ..
    } = &mut actor
    {
        *member = "m3".into();
        session.session_id = replacement.into();
    }
    let input = ReviewVerdict {
        node: f.body.node,
        generation: proof["generation"].as_u64().unwrap() as u32,
        attempt: f.body.id.clone(),
        digest: proof["digest"].as_str().unwrap().into(),
        commit: COMMIT.into(),
        pass: true,
        findings: "A new seat cannot adopt this review".into(),
    };
    assert!(f.h.run(&actor, input).is_err());
    assert_ne!(verdict(&f, "verdict", &proof)["exit"], 0);
    no_accept(&mut f);
}
