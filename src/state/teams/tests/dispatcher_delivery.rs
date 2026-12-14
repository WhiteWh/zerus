use super::super::ops::{self, Actor};
use super::support::*;
use super::*;

#[test]
fn a_task_block_without_a_template_keeps_the_standard_task_text() {
    // C1: the owner moved a block, so the order names "task", but the role's
    // template was never typed (or a U25 import had none).
    let mut t = team();
    t.tasks.iter_mut().find(|task| task.id == 1).unwrap().description = "Build the cards API".into();
    t.tasks.iter_mut().find(|task| task.id == 1).unwrap().criteria = vec!["Paged list".into()];
    let dev = t.members.iter_mut().find(|member| member.id == "dev").unwrap();
    dev.prompt = "Backend prompt".into();
    dev.prompt_snapshot = Some(crate::state::teams::model::PromptSnapshot {
        prompt_order: vec!["role".into(), "task".into(), "protocol".into()],
        task_template: "  ".into(),
        ..Default::default()
    });
    let task = t.task(1).unwrap().clone();
    let attempt = Attempt { n: 1, id: "a1".into(), member: "dev".into(), ..Default::default() };
    let text = hand_off_text(&t, &task, &attempt, "", "");
    assert!(text.contains("\nTask #1: API\nBuild the cards API\n"), "{text}");
    assert!(text.contains("Acceptance criteria:\n- Paged list\n"), "{text}");
    assert!(!text.contains("Task:\n"), "no empty task block: {text}");
    // A typed template still replaces the standard block, once.
    t.members.iter_mut().find(|member| member.id == "dev").unwrap().prompt_snapshot.as_mut().unwrap().task_template =
        "Do #{id} {title}: {criteria}".into();
    let text = hand_off_text(&t, &task, &attempt, "", "");
    assert!(text.contains("Task:\nDo #1 API: Paged list\n"), "{text}");
    assert!(!text.contains("Task #1: API"), "{text}");
}

/// Task 158: a draft's tasks wait for its approval; once approved, the phase
/// runs alongside the open phase 1 and hands out only its independent task.
#[test]
fn an_approved_phase_hands_only_an_independent_task_alongside() {
    let mut t = team();
    // The running phase has no ready work: every task waits for a decision.
    for task in &mut t.tasks {
        if task.phase == 1 {
            task.status = TaskStatus::Submitted;
            task.attempts.push(Attempt { n: 1, state: AttemptState::Reported, member: "dev".into(), ..Default::default() });
        }
    }
    let mut events = Vec::new();
    ops::apply(&mut t, "extend", &json!({"phase_title":"Next","tasks":[
        {"id":4,"title":"Independent docs","assignee":"dev"},
        {"id":5,"title":"Depends on API","assignee":"dev","deps":[{"task":1,"kind":"hard"}]}]}),
        &Actor::Human, &BTreeSet::new(), &mut events).unwrap();
    let seen = vec![session("claude/x/lead", "r0", true), session("codex/x/dev", "r1", true)];
    // A draft: nothing from it is handed out.
    assert!(!steps(&t, &seen, 100.0).iter().any(|step| matches!(step, Step::HandOut { task: 4 | 5, .. })));
    let mut approved = t.clone();
    ops::apply(&mut approved, "approve-phase", &json!({"phase":2}), &Actor::Human, &BTreeSet::new(), &mut events).unwrap();
    let found = steps(&approved, &seen, 100.0);
    assert!(found.contains(&Step::HandOut { task: 4, member: "dev".into() }), "{found:?}");
    assert!(!found.iter().any(|step| matches!(step, Step::HandOut { task: 5, .. })), "{found:?}");
    // U31: an older record's report made ahead of the draft waits Submitted
    // and cannot be accepted before the phase is approved; approval opens it.
    t.task_mut(4).unwrap().status = TaskStatus::Submitted;
    t.task_mut(4).unwrap().attempts.push(Attempt { n: 1, state: AttemptState::Reported, member: "dev".into(), ..Default::default() });
    let mut events = Vec::new();
    let error = ops::apply(&mut t, "accept", &json!({"task":4}), &Actor::Human, &BTreeSet::new(), &mut events).unwrap_err().to_string();
    assert!(error.contains("worked ahead of phase 2"), "{error}");
    // A discarded phase revokes the worked-ahead attempt with its task.
    let mut discarded = t.clone();
    discarded.task_mut(4).unwrap().status = TaskStatus::Draft;
    discarded.task_mut(4).unwrap().attempts.clear();
    ops::apply(&mut discarded, "discard-phase", &json!({"phase":2}), &Actor::Human, &BTreeSet::new(), &mut events).unwrap();
    assert!(discarded.task(4).is_none(), "the discarded draft's worked-ahead task goes");
    t.task_mut(4).unwrap().status = TaskStatus::Draft;
    ops::apply(&mut t, "approve-phase", &json!({"phase":2}), &Actor::Human, &BTreeSet::new(), &mut events).unwrap();
    t.task_mut(4).unwrap().status = TaskStatus::Submitted;
    ops::apply(&mut t, "accept", &json!({"task":4}), &Actor::Human, &BTreeSet::new(), &mut events).unwrap();
}

#[test]
fn a_free_member_gets_one_ready_task_and_a_new_member_starts() {
    let team = team();
    let seen = vec![session("claude/x/lead", "r0", true), session("codex/x/dev", "r1", true)];
    let steps = steps(&team, &seen, 100.0);
    // Conversation ids were learned; dev gets #1 only; qa waits for #1.
    assert!(steps.contains(&Step::HandOut { task: 1, member: "dev".into() }));
    assert!(!steps.iter().any(|s| matches!(s, Step::HandOut { task: 2, .. } | Step::Launch { .. })));
}

#[test]
fn an_existing_session_gets_the_first_task_without_a_launch() {
    let mut team = team();
    // The lead adopted an existing dsh session for dev before the plan (F8).
    team.members.iter_mut().find(|member| member.id == "dev").unwrap().session =
        Some(SessionRef { name: "dsh/x/dev".into(), run_id: "r9".into(), conversation_id: "c9".into(), ..Default::default() });
    let seen = vec![session("claude/x/lead", "r0", true), session("dsh/x/dev", "r9", true)];
    let found = steps(&team, &seen, 100.0);
    assert!(found.contains(&Step::HandOut { task: 1, member: "dev".into() }), "{found:?}");
    assert!(!found.iter().any(|step| matches!(step, Step::Launch { .. })), "{found:?}");
}

#[test]
fn a_busy_or_refused_member_gets_nothing() {
    let mut team = team();
    assert!(!steps(&team, &[session("codex/x/dev", "r1", false)], 100.0).iter().any(|s| matches!(s, Step::HandOut { .. })));
    team.task_mut(1).unwrap().attempts.push(Attempt { n: 1, member: "dev".into(), state: AttemptState::Refused, sent_at: 90.0, ..Default::default() });
    assert!(!steps(&team, &[session("codex/x/dev", "r1", true)], 100.0).iter().any(|s| matches!(s, Step::HandOut { .. })));
    assert!(steps(&team, &[session("codex/x/dev", "r1", true)], 130.0).iter().any(|s| matches!(s, Step::HandOut { .. })));
}

#[test]
fn a_desktop_team_starts_its_lead_then_briefs_it_once() {
    let (mut team, _) = ops::create(
        "t",
        &json!({"name":"Checkout","goal":"Ship it","start":true,"lead":{"id":"lead","agent":"claude","prompt":"Plan well"},
            "lead_protocol":"Run the waves in order",
            "members":[{"id":"dev","role":"Backend","agent":"codex"}],"tasks":[{"id":1,"title":"API","assignee":"dev"}]}),
    )
    .unwrap();
    assert_eq!(steps(&team, &[], 1.0), vec![Step::Launch { member: "lead".into() }]);
    team.members[0].launch_id = "L".into();
    let mut started = session("claude/x/lead", "r0", true);
    started.launch_id = "L".into();
    assert!(matches!(&steps(&team, &[started.clone()], 1.0)[..], [Step::Adopt { .. }]));
    team.members[0].session = Some(SessionRef { name: "claude/x/lead".into(), run_id: "r0".into(), conversation_id: "c".into(), ..Default::default() });
    assert_eq!(steps(&team, &[started], 1.0), vec![Step::Brief]);
    let brief = brief_text(&team);
    assert!(brief.contains("Ship it") && brief.contains("Your role: Plan well") && brief.contains("\"assignee\":\"dev\""));
    assert!(brief.contains("Team protocol:\nRun the waves in order"));
    assert!(brief.contains("(hgs guide team-lead)"));
    // U38: the planning brief weighs lanes with the profile's per-role numbers.
    assert!(brief.contains("hgs team profile") && brief.contains("roles[]"), "{brief}");
    // The brief names the reply, hold and release routes (H5), and the
    // inbox with the lead's own report-and-accept route (C1, C2).
    assert!(brief.contains("hgs team reply --json"), "{brief}");
    assert!(brief.contains("hgs team hold --json") && brief.contains("hgs team release --json"), "{brief}");
    assert!(brief.contains("hgs team inbox --json") && brief.contains("\"accept\":true"), "{brief}");
    team.brief = Notice::Sent;
    assert!(steps(&team, &[session("claude/x/lead", "r0", true)], 1.0).is_empty());
}

#[test]
fn a_held_task_is_not_handed_out_until_it_is_released() {
    let mut team = team();
    // Task 2 is the next ready task; the lead keeps it back (A5).
    ops::apply(&mut team, "cancel", &json!({"task":1}), &Actor::Human, &BTreeSet::new(), &mut Vec::new()).unwrap();
    ops::apply(&mut team, "hold", &json!({"task":2,"reason":"The member is busy"}), &Actor::Member("lead".into()), &BTreeSet::new(), &mut Vec::new())
        .unwrap();
    assert_eq!(team.task(2).unwrap().hold.as_ref().map(|hold| hold.by.as_str()), Some("Lead"));
    let lead = session("claude/x/lead", "r0", true);
    let dev = session("codex/x/dev", "r1", true);
    assert!(!plan::ready(&team).contains(&2));
    let found = steps(&team, &[lead.clone(), dev.clone()], 100.0);
    assert!(!found.iter().any(|step| matches!(step, Step::HandOut { task: 2, .. })), "{found:?}");
    // Release gives it out again.
    ops::apply(&mut team, "release", &json!({"task":2}), &Actor::Human, &BTreeSet::new(), &mut Vec::new()).unwrap();
    assert!(team.task(2).unwrap().hold.is_none());
    assert!(plan::ready(&team).contains(&2));
    let found = steps(&team, &[lead, dev], 100.0);
    assert!(found.contains(&Step::HandOut { task: 2, member: "dev".into() }), "{found:?}");
}

#[test]
fn a_paused_member_gets_nothing() {
    let mut team = team();
    team.members[1].state = MemberState::Paused;
    assert!(!steps(&team, &[session("codex/x/dev", "r1", true)], 100.0).iter().any(|s| matches!(s, Step::HandOut { .. })));
}

#[test]
fn an_unconfirmed_hand_off_is_never_sent_again() {
    let mut team = team();
    let task = team.task_mut(1).unwrap();
    task.attempts.push(Attempt { n: 1, member: "dev".into(), state: AttemptState::Unconfirmed, ..Default::default() });
    task.status = TaskStatus::Assigned;
    let steps = steps(&team, &[session("codex/x/dev", "r1", true)], 1000.0);
    // Task #2 waits too: dev still owns the unconfirmed attempt.
    assert!(!steps.iter().any(|s| matches!(s, Step::HandOut { .. })), "{steps:?}");
}


fn uncertain_qwen_handout() -> (Team, Seen, String) {
    use crate::project_tool::team::{NativeRun, Selection, Worktree};
    use crate::state::teams::project_workspace::RunReceipt;
    let mut team = team();
    team.id = uuid::Uuid::new_v4().to_string();
    let recipient = SessionRef {
        host: "peer".into(), name: "qwen/project/dev".into(),
        run_id: "native-run".into(), conversation_id: "conversation".into(),
    };
    let mut found = session(&recipient.name, &recipient.run_id, true);
    found.host = recipient.host.clone();
    found.conversation_id = recipient.conversation_id.clone();
    found.session_id = uuid::Uuid::new_v4().to_string();
    let dev = team.members.iter_mut().find(|member| member.id == "dev").unwrap();
    dev.agent = "qwen".into();
    dev.state = MemberState::Active;
    dev.computer = recipient.host.clone();
    dev.session = Some(recipient.clone());
    dev.project_tools = Some(Selection {
        folder_id: "folder".into(), peer: uuid::Uuid::new_v4(),
        worktree: Worktree::Existing { id: "tree".into() },
    });
    dev.project_tools_run = Some(RunReceipt::Granted { run: NativeRun {
        session_id: found.session_id.clone(), name: recipient.name.clone(),
        run_id: recipient.run_id.clone(), conversation_id: recipient.conversation_id.clone(),
    }});
    let task = team.task_mut(1).unwrap();
    task.status = TaskStatus::Assigned;
    let request = uuid::Uuid::new_v4().to_string();
    task.attempts.push(Attempt { n: 1, id: request.clone(), member: "dev".into(), ..Default::default() });
    reserve_handout_receipt(&mut team, "dev", &recipient, &request, "compact handout").unwrap();
    let attempt = team.task_mut(1).unwrap().open_attempt_mut().unwrap();
    attempt.state = AttemptState::Unconfirmed;
    attempt.error = "timed out".into();
    attempt.qwen_handout.as_mut().unwrap().check_at = 0.0;
    (team, found, request)
}

fn qwen_proof(query: &Value) -> Value {
    json!({"schema":1, "status":"submitted", "queued":false, "agent_id":"", "submitted_at":12.0,
        "native":"qwen_prompt_hook", "proof":"original_receipt", "provider":"qwen",
        "name":"qwen/project/dev", "request_id":query["request_id"], "message_request_id":query["message_request_id"],
        "machine_id":query["expected_machine_id"], "session_id":query["expected_session_id"],
        "run_id":query["expected_run_id"], "conversation_id":query["expected_conversation_id"],
        "native_digest":query["native_digest"]})
}

#[test]
fn scoped_qwen_late_proof_only_settles_the_original_submission_once() {
    use sha2::{Digest, Sha256};
    let (team, found, request) = uncertain_qwen_handout();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("teams.sqlite3");
    let mut store = Store::open_at(&path, true).unwrap();
    stored(&mut store, &team);
    drop(store);
    let mut store = Store::open_at(&path, true).unwrap();
    let saved = store.load(&team.id).unwrap().unwrap();
    let step = Step::CheckHandoutReceipt { task: 1, attempt: request.clone() };
    assert!(steps(&saved, std::slice::from_ref(&found), now()).contains(&step));
    let session = saved.member("dev").unwrap().session.as_ref().unwrap();
    let prompt = hand_off_text_rules(&saved, saved.task(1).unwrap(), saved.task(1).unwrap().open_attempt().unwrap(),
        "executor", "peer", "", "");
    let query = json!({"team":team.id,"attempt":request});
    assert!(prompt.contains(&format!("'{query}' | hgs team current --json")), "{prompt}");
    let original = send_input(session, &request, "compact handout").to_string();
    let expected = format!("{:x}", Sha256::digest(original.as_bytes()));
    let reads = std::rc::Rc::new(std::cell::Cell::new(0));
    let counter = reads.clone();
    set_fake_hgs(Some(Box::new(move |host, args, input| {
        let query = input.unwrap();
        assert_eq!(host, "peer");
        assert_eq!(args, ["--expect-machine", query["expected_machine_id"].as_str().unwrap(),
            "delivery", "receipt", "qwen/project/dev", "--json"]);
        assert_eq!(query["native_digest"], expected);
        counter.set(counter.get() + 1);
        Ok(fake_output(0, &qwen_proof(query).to_string(), ""))
    })));
    run_step(&mut store, &saved, &step, "").unwrap();
    run_step(&mut store, &saved, &step, "").unwrap();
    set_fake_hgs(None);
    let settled = store.load(&team.id).unwrap().unwrap();
    let task = settled.task(1).unwrap();
    assert_eq!(task.status, TaskStatus::InProgress);
    assert_eq!(task.attempts.len(), 1);
    assert_eq!(task.attempts[0].id, request);
    assert_eq!(task.attempts[0].state, AttemptState::Delivered);
    assert!(task.attempts[0].started_at.is_none());
    assert_eq!(reads.get(), 1);
}

#[test]
fn scoped_qwen_late_proof_rejects_mismatches_and_bounds_reads_for_the_current_run() {
    let (mut team, found, request) = uncertain_qwen_handout();
    let receipt = team.task(1).unwrap().attempts[0].qwen_handout.as_deref().unwrap();
    for field in ["schema", "status", "native", "proof", "queued", "name", "provider", "agent_id",
        "submitted_at", "request_id", "message_request_id", "machine_id", "session_id", "run_id",
        "conversation_id", "native_digest"] {
        set_fake_hgs(Some(Box::new(move |_, _, input| {
            let mut proof = qwen_proof(input.unwrap());
            proof[field] = json!("mismatch");
            Ok(fake_output(0, &proof.to_string(), ""))
        })));
        assert!(!qwen_submission(receipt, &request), "{field}");
    }
    set_fake_hgs(None);
    let step = Step::CheckHandoutReceipt { task: 1, attempt: request.clone() };
    let mut stale = found.clone();
    stale.run_id = "different".into();
    assert!(!steps(&team, &[stale], now()).contains(&step));
    let mut status = json!(team);
    crate::state::teams::commands::strip_stage_facts(&mut status);
    assert!(status["tasks"][0]["attempts"][0].get("qwen_handout").is_none());
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open_at(&dir.path().join("teams.sqlite3"), true).unwrap();
    stored(&mut store, &team);
    let reads = std::rc::Rc::new(std::cell::Cell::new(0));
    let counter = reads.clone();
    set_fake_hgs(Some(Box::new(move |_, args, _| {
        assert_eq!(args[2], "delivery");
        counter.set(counter.get() + 1);
        Ok(fake_output(0, r#"{"status":"unknown"}"#, ""))
    })));
    for _ in 0..RECEIPT_READS {
        run_step(&mut store, &team, &step, "").unwrap();
        team = store.load(&team.id).unwrap().unwrap();
        assert!(!steps(&team, std::slice::from_ref(&found), now()).contains(&step));
        change(&mut store, &team.id, |team, _| {
            team.task_mut(1).unwrap().attempts[0].qwen_handout.as_mut().unwrap().check_at = 0.0;
            Ok(())
        }).unwrap();
    }
    run_step(&mut store, &team, &step, "").unwrap();
    assert_eq!(reads.get(), usize::from(RECEIPT_READS));
    assert_eq!(store.load(&team.id).unwrap().unwrap().task(1).unwrap().attempts[0].state, AttemptState::Unconfirmed);
    set_fake_hgs(None);
}

#[test]
fn scoped_qwen_late_proof_never_overrides_the_owner_while_reading() {
    let (team, _, request) = uncertain_qwen_handout();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("teams.sqlite3");
    let mut store = Store::open_at(&path, true).unwrap();
    stored(&mut store, &team);
    let team_id = team.id.clone();
    set_fake_hgs(Some(Box::new(move |_, args, input| {
        assert_eq!(args[2], "delivery");
        let mut concurrent = Store::open_at(&path, true).unwrap();
        change(&mut concurrent, &team_id, |team, events| {
            ops::apply(team, "check", &json!({"task":1, "outcome":"not_delivered"}),
                &Actor::Human, &BTreeSet::new(), events)?;
            Ok(())
        }).unwrap();
        Ok(fake_output(0, &qwen_proof(input.unwrap()).to_string(), ""))
    })));
    check_handout_receipt(&mut store, &team.id, 1, &request).unwrap();
    set_fake_hgs(None);
    let saved = store.load(&team.id).unwrap().unwrap();
    let task = saved.task(1).unwrap();
    assert_eq!(task.status, TaskStatus::Pending);
    assert_eq!(task.attempts[0].state, AttemptState::Refused);
    assert!(!event_kinds(&store, &team.id).iter().any(|event| event == "delivered"));
}

#[test]
fn a_soft_dependency_starts_a_member_once_its_task_is_in_progress() {
    let mut team = team();
    let task = team.task_mut(1).unwrap();
    task.attempts.push(Attempt { n: 1, member: "dev".into(), state: AttemptState::Delivered, sent_at: 10.0, delivered_at: Some(10.0), ..Default::default() });
    task.status = TaskStatus::InProgress;
    let steps = steps(&team, &[session("codex/x/dev", "r1", false)], 20.0);
    assert!(steps.contains(&Step::Launch { member: "qa".into() }));
    team.settings.all_hard = true;
    assert!(!super::steps(&team, &[], 20.0).contains(&Step::Launch { member: "qa".into() }));
}

#[test]
fn a_member_without_a_report_is_marked_after_its_turn_ends() {
    let mut team = team();
    let task = team.task_mut(1).unwrap();
    task.attempts.push(Attempt { n: 1, member: "dev".into(), state: AttemptState::Delivered, sent_at: 10.0, delivered_at: Some(10.0), ..Default::default() });
    task.status = TaskStatus::InProgress;
    let mut idle = session("codex/x/dev", "r1", true);
    idle.reply_at = Some(50.0);
    assert!(steps(&team, &[idle.clone()], 60.0).contains(&Step::TurnEnded { task: 1, at: 50.0, reply: "".into() }));
    team.task_mut(1).unwrap().attempts[0].turn_ended_at = Some(50.0);
    // Without a recorded gate time the timeout starts from the next tick
    // that sees the gate open, never from the reply time (C2).
    assert!(steps(&team, &[idle.clone()], 100.0).contains(&Step::GateOpen { task: 1 }));
    team.task_mut(1).unwrap().attempts[0].report_ready_at = Some(100.0);
    assert!(!steps(&team, &[idle.clone()], 210.0).contains(&Step::NoReport { task: 1 }));
    assert!(steps(&team, &[idle], 221.0).contains(&Step::NoReport { task: 1 }));
}
#[test]
fn real_task_delivery_carries_four_rule_levels_locally_and_remotely() {
    for remote in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        crate::state::with_test_state_root(dir.path(), || {
            crate::state::iron_rules::run("set", &json!({"by":"human","scope":"project","project":"p1","expected_revision":0,
                "request_id":"11111111-1111-4111-8111-111111111111","rules":["Project requirement"]})).unwrap();
            let mut t = team();
            t.project_id = "p1".into();
            t.settings.iron_rules = vec!["Team addition".into()];
            let m = t.members.iter_mut().find(|m| m.id == "dev").unwrap();
            m.iron_rules = vec!["Member addition".into()];
            let session = m.session.as_mut().unwrap();
            session.conversation_id = "c1".into();
            if remote {
                session.host = "peer".into();
            } else {
                crate::state::storage::atomic(&crate::state::storage::record_path(&session.name), &json!({"version":1,"agent":"codex",
                "name":session.name,"run_id":"r1","conversation_id":"c1","iron_rules":["Session addition"]}).to_string()).unwrap();
            }
            let mut store = Store::open(true).unwrap();
            stored(&mut store, &t);
            let captured = std::rc::Rc::new(std::cell::RefCell::new(String::new()));
            let sent = captured.clone();
            set_fake_hgs(Some(Box::new(move |_, args, input| {
                if args == ["--help"] {
                    return Ok(fake_output(0, "iron-rules-v1", ""));
                }
                if args.first() == Some(&"rules") {
                    return Ok(fake_output(0, &json!({"scope":"session","name":"codex/x/dev","run_id":"r1","conversation_id":"c1",
                    "rules":["Session addition"],"effective_rules":"Session addition","start_delivery_supported":true}).to_string(), ""));
                }
                assert_eq!(args.first(), Some(&"send"));
                *sent.borrow_mut() = crate::state::teams::doorbell::posted_text(input.unwrap());
                Ok(fake_output(0, r#"{"status":"submitted"}"#, ""))
            })));
            if remote {
                let value = crate::state::iron_rules::run("get", &json!({"scope":"session","host":"peer","name":"codex/x/dev","expected_run_id":"r1","expected_conversation_id":"c1"})).unwrap();
                assert_eq!(value["start_delivery_supported"], false);
                assert!(value["effective_rules"]
                    .as_str()
                    .unwrap()
                    .contains("Member addition"));
                assert!(store
                    .rules_session("another-peer", "codex/x/dev", "r1", "c1", "")
                    .unwrap()
                    .is_none());
            }
            let result = run_step(
                &mut store,
                &t,
                &Step::HandOut {
                    task: 1,
                    member: "dev".into(),
                },
                "",
            );
            set_fake_hgs(None);
            result.unwrap();
            let text = captured.borrow();
            let mut previous = 0;
            for rule in [
                "Project requirement",
                "Team addition",
                "Member addition",
                "Session addition",
            ] {
                assert_eq!(text.matches(rule).count(), 1, "{text}");
                let at = text.find(rule).unwrap();
                assert!(at >= previous);
                previous = at;
            }
            assert_eq!(
                store
                    .load(&t.id)
                    .unwrap()
                    .unwrap()
                    .task(1)
                    .unwrap()
                    .attempts
                    .last()
                    .unwrap()
                    .state,
                AttemptState::Delivered
            );
        });
    }
}
