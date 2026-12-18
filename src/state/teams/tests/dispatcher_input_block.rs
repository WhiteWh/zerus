//! Task 98 (seen 2026-11-06): a member's composer held Zerus's own pasted but
//! unsubmitted delivery, and every later hand-out was refused 26 times with
//! nobody told. A fake terminal answers the hand-outs: Zerus's own leftover
//! paste is finished once and the hand-out goes; any other draft is never
//! submitted and raises one item after three refusals.
use super::support::*;
use super::*;
use std::cell::RefCell;
use std::rc::Rc;

const REFUSED: &str = "agent busy: terminal has a draft, dialog, or unrecognized prompt; open Terminal and return to an empty agent prompt [trace: agent=claude cursor=(2,40) prompt_empty=false row=\"> [Pasted text #17 +62 lines]\"]";
const SCREEN: &str = "\u{1b}[2m✻ Compacted conversation\u{1b}[0m\n\n\u{1b}[33m  Update installed · Restart to apply\u{1b}[0m\n\n\u{1b}]0;title\u{7}╭──────────────╮\n│ > Hello there │\n╰──────────────╯\n";

/// What the fake terminal did: each hgs call's command and terminal action.
type Calls = Rc<RefCell<Vec<String>>>;

/// A fake terminal: the first `refusals` sends are refused for a draft, then
/// they go; `own` says whether the draft is the paste Zerus left.
fn fake_terminal(refusals: usize, own: bool) -> Calls {
    let calls: Calls = Rc::default();
    let seen = calls.clone();
    let mut sends = 0;
    set_fake_hgs(Some(Box::new(move |_, args: &[&str], input| {
        let action = input.and_then(|input| input["action"].as_str()).unwrap_or_default().to_owned();
        seen.borrow_mut().push(if args[0] == "terminal" { format!("terminal {action}") } else { args[0].to_owned() });
        Ok(match (args[0], action.as_str()) {
            ("send", _) => {
                sends += 1;
                if sends <= refusals {
                    fake_output(1, "", REFUSED)
                } else {
                    fake_output(0, r#"{"status":"submitted"}"#, "")
                }
            }
            ("terminal", "submit_own_paste") if own => fake_output(0, r#"{"status":"submitted","delivery":"d-17"}"#, ""),
            ("terminal", "submit_own_paste") => {
                fake_output(0, r#"{"status":"failed","error":"The Terminal draft is not a paste Zerus delivered; nothing was sent"}"#, "")
            }
            ("terminal", "snapshot") => fake_output(0, &json!({"status":"snapshot","screen":SCREEN}).to_string(), ""),
            other => panic!("unexpected hgs {other:?}"),
        })
    })));
    calls
}

fn hand_out_once(store: &mut Store, id: &str) -> Team {
    let team = store.load(id).unwrap().unwrap();
    run_step(store, &team, &Step::HandOut { task: 1, member: "dev".into() }, "").unwrap();
    store.load(id).unwrap().unwrap()
}

fn running() -> (tempfile::TempDir, Store, Team) {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open_at(&dir.path().join("teams.sqlite3"), true).unwrap();
    let mut t = team();
    t.status = TeamStatus::Running;
    stored(&mut store, &t);
    (dir, store, t)
}

#[test]
fn zeruss_own_leftover_paste_is_finished_once_and_the_hand_out_goes() {
    let (_dir, mut store, t) = running();
    let calls = fake_terminal(1, true);
    let after = hand_out_once(&mut store, &t.id);
    // Refused for the draft; the paste Zerus left is finished with its Enter.
    assert_eq!(after.task(1).unwrap().attempts.last().unwrap().state, AttemptState::Refused);
    assert!(after.member("dev").unwrap().input_block.is_none());
    assert!(event_kinds(&store, &t.id).contains(&"own_paste_finished".to_owned()));
    // The next hand-out goes.
    let after = hand_out_once(&mut store, &t.id);
    assert_eq!(after.task(1).unwrap().attempts.last().unwrap().state, AttemptState::Delivered);
    assert_eq!(*calls.borrow(), ["send", "terminal submit_own_paste", "send"]);
    // Never the owner's submit_draft, and never twice.
    assert!(!calls.borrow().iter().any(|call| call.contains("submit_draft")));
    set_fake_hgs(None);
}

#[test]
fn a_foreign_draft_raises_one_item_after_three_refusals_and_is_never_submitted() {
    let (_dir, mut store, t) = running();
    let calls = fake_terminal(4, false);
    for n in 1..=2 {
        let after = hand_out_once(&mut store, &t.id);
        let block = after.member("dev").unwrap().input_block.clone().unwrap();
        assert_eq!((block.count, block.raised), (n, false));
        assert_eq!(block.reason, "agent busy: terminal has a draft, dialog, or unrecognized prompt; open Terminal and return to an empty agent prompt");
        assert!(!super::super::inbox::items(&after).iter().any(|item| item.kind == "input_blocked"));
    }
    let mut after = hand_out_once(&mut store, &t.id);
    let block = after.member("dev").unwrap().input_block.clone().unwrap();
    assert_eq!((block.count, block.raised), (3, true));
    // The screen's last lines, without its colors and titles.
    assert_eq!(block.screen.last().map(String::as_str), Some("╰──────────────╯"));
    assert!(block.screen.contains(&"│ > Hello there │".to_owned()) && block.screen.iter().all(|line| !line.contains('\u{1b}')));
    // One item for the lead, and one for the owner, with what to do.
    let lead: Vec<_> = super::super::inbox::items(&after).into_iter().filter(|item| item.kind == "input_blocked").collect();
    assert_eq!(lead.len(), 1);
    // Task 165: one item per member, saying the terminal is busy and why.
    assert!(lead[0].summary.contains("terminal is busy: agent busy") && lead[0].detail.contains("Hello there"), "{:?}", lead[0]);
    assert_eq!(lead[0].key, "input_blocked:dev");
    assert!(lead[0].detail.contains("never submits a draft it did not paste"));
    let waiting = super::super::owner_waiting::items(std::slice::from_ref(&after), now());
    let owner: Vec<_> = waiting.iter().filter(|item| item["kind"] == "input_blocked").collect();
    assert_eq!((owner.len(), owner[0]["action"].as_str()), (1, Some("open_terminal")));
    // A fourth refusal counts, raises nothing new and reads no screen again.
    after = hand_out_once(&mut store, &t.id);
    assert_eq!(after.member("dev").unwrap().input_block.as_ref().unwrap().count, 4);
    assert_eq!(event_kinds(&store, &t.id).iter().filter(|kind| *kind == "input_blocked").count(), 1);
    let snapshots = calls.borrow().iter().filter(|call| *call == "terminal snapshot").count();
    assert_eq!(snapshots, 1);
    // Zerus only asked whether the draft was its own; it never submitted it.
    assert!(calls.borrow().iter().all(|call| matches!(call.as_str(), "send" | "terminal submit_own_paste" | "terminal snapshot")));
    // The person cleared it: the next hand-out goes and the episode ends.
    after = hand_out_once(&mut store, &t.id);
    assert_eq!(after.task(1).unwrap().attempts.last().unwrap().state, AttemptState::Delivered);
    assert!(after.member("dev").unwrap().input_block.is_none());
    assert!(event_kinds(&store, &t.id).contains(&"input_unblocked".to_owned()));
    set_fake_hgs(None);
}

#[test]
fn another_refusal_is_not_counted_as_a_draft() {
    let (_dir, mut store, t) = running();
    set_fake_hgs(Some(Box::new(|_, args: &[&str], _| {
        assert_eq!(args[0], "send", "no terminal read for another refusal");
        Ok(fake_output(1, "", "session is busy"))
    })));
    let after = hand_out_once(&mut store, &t.id);
    assert!(after.member("dev").unwrap().input_block.is_none());
    set_fake_hgs(None);
}

#[test]
fn last_lines_drop_colors_titles_and_blank_lines() {
    assert_eq!(last_lines(SCREEN, 2), ["│ > Hello there │", "╰──────────────╯"]);
    assert_eq!(last_lines("", 3), Vec::<String>::new());
    assert_eq!(last_lines(&format!("{}\n", "x".repeat(300)), 1)[0].chars().count(), 200);
}

#[test]
fn decided_terminal_blocks_stay_visible_without_waking_the_lead() {
    let mut t = team();
    t.status = TeamStatus::Running;
    for task in &mut t.tasks { task.status = TaskStatus::Accepted; }
    for member in t.members.iter_mut().filter(|m| m.id == "dev" || m.id == "qa") {
        member.input_block = Some(InputBlock {
            raised: true, since: 1.0, at: 2.0, count: 4, reason: REFUSED.into(), ..Default::default()
        });
    }
    let seen = free_sessions();
    let at = now();
    let items = inbox::items(&t);
    assert_eq!(items.iter().filter(|i| i.kind == "input_blocked").count(), 2);
    assert!(steps(&t, &seen, at).contains(&Step::Inbox));
    t.inbox.told = items.iter().map(|i| i.key.clone()).collect();
    t.inbox.told_at = at - 7200.0;
    t.inbox.reminded = 12;
    let due = |team: &Team| steps(team, &seen, at).contains(&Step::InboxReminder);
    assert!(!due(&t));
    assert!(!steps(&t, &seen, at).contains(&Step::Inbox));
    assert_eq!(inbox::items(&t).len(), items.len());

    // A reminder already selected before the final decision must recheck.
    let mut pending = t.clone();
    pending.task_mut(1).unwrap().status = TaskStatus::Pending;
    assert!(due(&pending));
    let root = tempfile::tempdir().unwrap();
    let mut store = Store::open_at(&root.path().join("teams.sqlite3"), true).unwrap();
    stored(&mut store, &t);
    let calls = fake_terminal(0, false);
    remind_lead_inbox(&mut store, &pending).unwrap();
    set_fake_hgs(None);
    assert!(calls.borrow().is_empty());
    assert!(!event_kinds(&store, &t.id).iter().any(|kind| kind == "inbox_reminded"));

    // Other notices keep their count and urgency, and an untold block alerts.
    let mut mixed = items.clone();
    let mut other = items[0].clone();
    other.kind = "report";
    other.key = "report:other".into();
    mixed.push(other);
    assert_eq!(reminder_items(&t, &mixed).map(|i| i.kind).collect::<Vec<_>>(), ["report"]);
    t.inbox.told.retain(|key| key != "input_blocked:dev");
    assert!(steps(&t, &seen, at).contains(&Step::Inbox));
}

#[test]
fn changed_terminal_refusal_alerts_again_but_the_same_reason_does_not() {
    let (_dir, mut store, t) = running();
    let key = "input_blocked:dev";
    let _calls = fake_terminal(0, false);
    let session = t.member("dev").unwrap().session.clone().unwrap();
    let refusal = Sent::Refused(REFUSED.into());
    for _ in 0..InputBlock::RAISE_AFTER {
        input_blocked(&mut store, &t.id, "dev", &session, &refusal).unwrap();
    }
    change(&mut store, &t.id, |team, _| {
        team.inbox.told.push(key.into());
        Ok(())
    }).unwrap();
    input_blocked(&mut store, &t.id, "dev", &session, &refusal).unwrap();
    assert!(store.load(&t.id).unwrap().unwrap().inbox.knows(key, now()));
    let changed = Sent::Refused(format!("changed: {REFUSED}"));
    input_blocked(&mut store, &t.id, "dev", &session, &changed).unwrap();
    assert!(!store.load(&t.id).unwrap().unwrap().inbox.knows(key, now()));
    set_fake_hgs(None);
}

#[test]
fn idle_block_can_be_acknowledged_while_another_member_works_and_rearms_on_refusal() {
    use crate::state::teams::ops::{self, Actor};
    let (_dir, mut store, mut t) = running();
    let key = "input_blocked:dev";
    for task in &mut t.tasks { task.status = TaskStatus::Accepted; }
    t.task_mut(3).unwrap().status = TaskStatus::Pending;
    let dev = t.members.iter_mut().find(|member| member.id == "dev").unwrap();
    dev.input_block = Some(InputBlock {
        raised: true, since: 1.0, at: 2.0, count: 4, reason: REFUSED.into(), ..Default::default()
    });
    dev.seen = Some(MemberSeen { at: 1.0, live: true });
    dev.seen_activity = "idle".into();
    dev.seen_phase = "idle".into();
    dev.seen_event_at = Some(2.0);
    let session = dev.session.clone().unwrap();
    let mark = |team: &mut Team| ops::apply(team, "seen", &json!({"items":[key]}),
        &Actor::Member("lead".into()), &BTreeSet::new(), &mut Vec::new()).unwrap();
    assert_eq!(mark(&mut t)["unknown"], json!([key]));
    t.members.iter_mut().find(|m| m.id == "dev").unwrap().seen_event_at = Some(3.0);
    let items = inbox::items(&t);
    assert!(items.iter().any(|i| i.key == key && inbox::closable(i)));
    assert!(!reminder_items(&t, &items).any(|i| i.key == key));
    t.task_mut(1).unwrap().status = TaskStatus::Pending;
    assert_eq!(mark(&mut t)["unknown"], json!([key]));
    assert!(reminder_items(&t, &inbox::items(&t)).any(|i| i.key == key));
    t.task_mut(1).unwrap().status = TaskStatus::Accepted;
    assert_eq!(mark(&mut t)["seen"], json!([key]));
    assert!(!inbox::items(&t).iter().any(|i| i.key == key));
    t.inbox.told.push(key.into());
    change(&mut store, &t.id, |saved, _| { *saved = t.clone(); Ok(()) }).unwrap();
    let _calls = fake_terminal(0, false);
    input_blocked(&mut store, &t.id, "dev", &session, &Sent::Refused(REFUSED.into())).unwrap();
    set_fake_hgs(None);
    let fresh = store.load(&t.id).unwrap().unwrap();
    assert!(!fresh.inbox.knows(key, now()));
    assert!(inbox::items(&fresh).iter().any(|i| i.key == key && !inbox::closable(i)));
}

#[test]
fn five_decided_proposals_and_a_historical_refusal_never_ring_twice() {
    use crate::state::teams::ops::{self, Actor};
    let mut t = team();
    t.status = TeamStatus::Running;
    for task in &mut t.tasks { task.status = TaskStatus::Accepted; }
    // Even a draft for the affected member has no hand-out yet.
    t.task_mut(1).unwrap().status = TaskStatus::Draft;
    let dev = t.members.iter_mut().find(|m| m.id == "dev").unwrap();
    dev.input_block = Some(InputBlock {
        raised: true, since: 1.0, at: 2.0, count: 4, reason: REFUSED.into(), ..Default::default()
    });
    dev.seen = Some(MemberSeen { at: 1.0, live: true });
    dev.seen_event_at = Some(3.0);
    dev.seen_activity = "idle".into();
    dev.seen_phase = "idle".into();
    let keys: Vec<_> = (1..=5).map(|n| {
        t.proposals.push(json!({"id":format!("p{n}"),"kind":"add-member",
            "state":"accepted","at":1.0,"decided_at":100.0 + f64::from(n)}));
        format!("proposal:p{n}")
    }).collect();
    let at = now();
    let seen = free_sessions();
    let items = inbox::items(&t);
    assert_eq!(items.len(), 6, "{items:?}");
    assert!(steps(&t, &seen, at).contains(&Step::Inbox));
    t.inbox.told = items.iter().map(|item| item.key.clone()).collect();
    t.inbox.told_at = at - 7200.0;
    assert!(!steps(&t, &seen, at).contains(&Step::InboxReminder));
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open_at(&dir.path().join("teams.sqlite3"), true).unwrap();
    stored(&mut store, &t);
    let calls = fake_terminal(0, false);
    remind_lead_inbox(&mut store, &t).unwrap();
    set_fake_hgs(None);
    assert!(calls.borrow().is_empty());
    assert!(!event_kinds(&store, &t.id).iter().any(|kind| kind == "inbox_reminded"));
    let answer = ops::apply(&mut t, "seen", &json!({"items":keys}), &Actor::Member("lead".into()),
        &BTreeSet::new(), &mut Vec::new()).unwrap();
    assert_eq!(answer["seen"], json!(keys));
    let left = inbox::items(&t);
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].value()["notice"], true);
    assert!(left[0].value()["seen"].is_string());
    assert!(!steps(&t, &seen, at).contains(&Step::InboxReminder));
    t.task_mut(1).unwrap().status = TaskStatus::Pending;
    assert!(steps(&t, &seen, at).contains(&Step::InboxReminder));
    assert!(!inbox::closable(&inbox::items(&t).into_iter().find(|i| i.kind == "input_blocked").unwrap()));
}
