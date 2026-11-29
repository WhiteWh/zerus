//! `stream::spawn` against a fake `hgs` (tests/support/fake_hgs.py).
mod common;

use common::{catalog, change_of, hello, status_of, FakeHgs, Seen};
use serde_json::json;
use std::sync::mpsc::channel;
use std::time::Duration;
use zerus_client_core::stream::{self, Probe};
use zerus_client_core::{
    ActivityUpdate, Change, Coalescer, ComputerId, ComputerStatus, SessionRef, StreamEvent, Timing,
};
use zerus_watch_protocol::{Control, Ping};

fn quick() -> Timing {
    Timing {
        stop_grace: Duration::from_millis(500),
        ..Timing::scaled(0.002)
    }
}

fn reconnecting(event: &StreamEvent, attempt: u32) -> bool {
    change_of(event).and_then(|change| status_of(change, &ComputerId::local()))
        == Some(ComputerStatus::Reconnecting { attempt })
}

fn live(event: &StreamEvent) -> bool {
    change_of(event).and_then(|change| status_of(change, &ComputerId::local()))
        == Some(ComputerStatus::Live)
}

#[test]
fn a_stream_delivers_frames_and_writes_controls() {
    let fake = FakeHgs::new(
        "stream_delivers",
        json!({"": {"runs": [[{"file": "basic.ndjson"}, {"serve": true}]]}}),
    );
    let (tx, rx) = channel();
    let mut seen = Seen::new(rx);
    let handle = stream::spawn(&fake.path(), &ComputerId::local(), quick(), tx);
    seen.until("probing", |event| {
        change_of(event).and_then(|change| status_of(change, &ComputerId::local()))
            == Some(ComputerStatus::Probing)
    });
    seen.until("live", live);
    // Its catalog.meta gives this computer's card data.
    seen.until("the machine card", |event| {
        matches!(change_of(event), Some(Change::Machine { computer, machine })
            if computer.is_local() && machine.host.as_deref() == Some("workstation"))
    });
    // The basic fixture's last heartbeat follows its unknown frame type and
    // every other frame kind: the stream stays up through all of them.
    seen.until("peers", |event| matches!(event, StreamEvent::Peers { .. }));
    let peers = seen
        .all
        .iter()
        .find_map(|event| match event {
            StreamEvent::Peers { computer, peers } => Some((computer.clone(), peers.clone())),
            _ => None,
        })
        .unwrap();
    assert_eq!(
        peers,
        (
            ComputerId::local(),
            vec!["studio".into(), "build-01".into()]
        )
    );
    seen.until("the delta", |event| {
        matches!(change_of(event), Some(Change::Remove { key, .. }) if key == "run:run-lint-1")
    });

    let session = SessionRef {
        name: "claude/docs-site/draft".into(),
        run_id: Some("run-draft-1".into()),
        conversation_id: Some("conv-draft".into()),
    };
    assert_eq!(
        handle.follow(session, None, 100).unwrap(),
        "run:run-draft-1"
    );
    seen.until("activity", |event| {
        matches!(change_of(event), Some(Change::Activity { key, update: ActivityUpdate::Events { cursor: 1, .. }, .. })
            if key == "run:run-draft-1")
    });
    assert!(handle.send(Control::Ping(Ping { id: Some(json!(7)) })));
    common::eventually("the ping", || fake.stdin("").len() >= 2);
    assert!(handle.unfollow("run:run-draft-1"));
    common::eventually("the unsubscribe", || fake.stdin("").len() >= 3);
    let controls = fake.stdin("");
    assert_eq!(
        controls[0],
        json!({"op": "subscribe", "topic": "activity", "session": {"name": "claude/docs-site/draft",
            "run_id": "run-draft-1", "conversation_id": "conv-draft"}, "tail": 100})
    );
    assert_eq!(controls[1], json!({"op": "ping", "id": 7}));
    assert_eq!(controls[2]["op"], "unsubscribe");
    assert_eq!(controls[2]["session"]["run_id"], "run-draft-1");

    handle.stop();
    // Stopping closes stdin: the server sees EOF and exits.
    common::eventually("EOF", || fake.eofs("") == 1);
    seen.drain_for(Duration::from_millis(50));
    let tail: Vec<_> = seen.all.iter().rev().take(2).collect();
    assert!(matches!(
        change_of(tail[0]),
        Some(Change::Computer {
            status: ComputerStatus::Ended,
            ..
        })
    ));
    assert!(matches!(change_of(tail[1]), Some(Change::Replace { rows, .. }) if rows.is_empty()));
    assert!(
        !seen.all.iter().any(|event| reconnecting(event, 1)),
        "no frame of the fixture ended the stream"
    );
    assert_eq!(fake.runs("", &["watch", "--json"]).len(), 1);
}

#[test]
fn a_server_without_older_pages_answers_false_and_writes_nothing() {
    let fake = FakeHgs::new(
        "stream_older_old_server",
        json!({"": {"runs": [[{"file": "basic.ndjson"}, {"serve": true}]]}}),
    );
    let (tx, rx) = channel();
    let mut seen = Seen::new(rx);
    let handle = stream::spawn(&fake.path(), &ComputerId::local(), quick(), tx);
    // Before any hello nothing pages, followed or not.
    assert!(!handle.older("run:run-draft-1", 50, 100).unwrap());
    seen.until("live", live);
    let session = SessionRef {
        name: "claude/docs-site/draft".into(),
        run_id: Some("run-draft-1".into()),
        conversation_id: Some("conv-draft".into()),
    };
    handle.follow(session, None, 100).unwrap();
    seen.until("activity", |event| {
        matches!(change_of(event), Some(Change::Activity { update: ActivityUpdate::Events { .. }, .. }))
    });
    // The fixture's hello lacks `activity_older`: the caller reads the old way.
    assert!(!handle.older("run:run-draft-1", 50, 100).unwrap());
    assert!(!handle.older("run:unfollowed", 50, 100).unwrap());
    assert_eq!(fake.stdin("").len(), 1, "only the follow's subscribe");
    handle.stop();
}

#[test]
fn a_stream_that_ends_reconnects_after_growing_delays_and_keeps_its_rows() {
    let fake = FakeHgs::new(
        "stream_reconnects",
        json!({"": {"runs": [[{"lines": [hello("workstation"), catalog(&[("r1", "claude/sample-project/review")])]}]]}}),
    );
    let (tx, rx) = channel();
    let mut seen = Seen::new(rx);
    let timing = quick();
    let handle = stream::spawn(&fake.path(), &ComputerId::local(), timing.clone(), tx);
    seen.until("the fourth failure", |event| reconnecting(event, 4));
    handle.stop();

    let attempts: Vec<u32> = seen
        .all
        .iter()
        .filter_map(|event| {
            match change_of(event).and_then(|c| status_of(c, &ComputerId::local())) {
                Some(ComputerStatus::Reconnecting { attempt }) => Some(attempt),
                _ => None,
            }
        })
        .collect();
    assert_eq!(&attempts[..4], &[1, 2, 3, 4]);
    // Rows stay as last known: every replacement before the stop has the row.
    let stop = seen
        .all
        .iter()
        .position(|event| reconnecting(event, 4))
        .unwrap();
    for event in &seen.all[..stop] {
        match change_of(event) {
            Some(Change::Replace { rows, .. }) => assert_eq!(rows.len(), 1),
            Some(Change::Remove { .. }) => panic!("a removal while reconnecting"),
            _ => {}
        }
    }
    let starts = fake.runs("", &["watch", "--json"]);
    assert!(starts.len() >= 4, "{starts:?}");
    for attempt in 1..4u32 {
        let gap = starts[attempt as usize] - starts[attempt as usize - 1];
        let delay = timing.restart_delay(attempt).as_secs_f64();
        assert!(
            gap >= delay,
            "restart {attempt} after {gap} s, before {delay} s"
        );
    }
    // The default 10 s later delay, scaled by 0.002.
    assert_eq!(timing.restart_delay(4), Duration::from_millis(20));
    assert_eq!(timing.restart_delay(9), Duration::from_millis(20));
    // Each start probed the CLI again.
    assert!(fake.runs("", &["-h"]).len() >= 4);
}

#[test]
fn a_fatal_error_ends_the_stream_and_the_next_one_goes_live() {
    let fake = FakeHgs::new(
        "stream_fatal",
        json!({"": {"runs": [
            [{"file": "fatal.ndjson"}, {"sleep": 0.6}, {"serve": true}],
            [{"lines": [hello("workstation"), catalog(&[("r2", "codex/sample-project/tests")])]}, {"serve": true}]
        ]}}),
    );
    let (tx, rx) = channel();
    let mut seen = Seen::new(rx);
    let timing = Timing {
        // The fake must see EOF before close may kill it, even on a loaded host.
        stop_grace: common::WAIT + Duration::from_secs(1),
        ..quick()
    };
    let handle = stream::spawn(&fake.path(), &ComputerId::local(), timing, tx);
    let failed = seen.until("reconnecting", |event| reconnecting(event, 1));
    // The client closed the failed stream itself.
    common::eventually("EOF of the failed stream", || fake.eofs("") >= 1);
    let back = seen.until_from(failed, "live again", live);
    assert!(back > failed);
    let replaced = seen.all[failed..].iter().any(|event| {
        matches!(change_of(event), Some(Change::Replace { rows, .. })
            if rows.len() == 1 && rows[0].0 == "run:r2")
    });
    assert!(replaced);
    handle.stop();
}

/// zerus-5wmh.66.2.46: a server whose executable was replaced ends with a
/// fatal `hgs_replaced` error. The new executable starts at once, without a
/// failure and with the rows kept; a repeat within a minute (a broken install)
/// waits like a failure, so a replaced stream never restarts in a tight loop.
#[test]
fn a_replaced_executable_restarts_at_once_and_only_once_a_minute() {
    let replaced = json!({"t": "error", "code": "hgs_replaced", "fatal": true,
        "message": "the hgs executable was replaced; start the stream again to run the new version"});
    let row = [("r1", "claude/sample-project/review")];
    let fake = FakeHgs::new(
        "stream_replaced",
        json!({"": {"runs": [
            [{"lines": [hello("workstation"), catalog(&row), replaced.clone()]}, {"serve": true}],
            [{"lines": [hello("workstation"), catalog(&row), replaced]}, {"serve": true}],
            [{"lines": [hello("workstation"), catalog(&row)]}, {"serve": true}]
        ]}}),
    );
    let (tx, rx) = channel();
    let mut seen = Seen::new(rx);
    let timing = Timing {
        // A restart after a failure waits a visible 2 s; the first replaced
        // stream's restart must not.
        restart: [2, 2, 2, 2].map(Duration::from_secs).into(),
        stop_grace: common::WAIT + Duration::from_secs(1),
        ..quick()
    };
    let handle = stream::spawn(&fake.path(), &ComputerId::local(), timing, tx);
    let first = seen.until("live", live);
    let second = seen.until_from(first + 1, "live after the replacement", live);
    let between = &seen.all[first..second];
    assert!(
        !between.iter().any(|event| reconnecting(event, 1)),
        "the first replacement is no failure"
    );
    assert!(between.iter().any(|event| {
        change_of(event).and_then(|change| status_of(change, &ComputerId::local()))
            == Some(ComputerStatus::Probing)
    }));
    // The repeat within the minute counts as a failure and waits its delay.
    let failed = seen.until_from(second, "the repeat reconnects", |event| {
        reconnecting(event, 1)
    });
    seen.until_from(failed, "live after the delay", live);
    // Only what arrived before the stop, whose own replacement is empty.
    let before_stop = seen.all.len();
    handle.stop();
    let starts = fake.runs("", &["watch", "--json"]);
    assert_eq!(starts.len(), 3, "{starts:?}");
    assert!(
        starts[1] - starts[0] < 1.5,
        "the replaced stream restarted at once: {starts:?}"
    );
    assert!(
        starts[2] - starts[1] >= 2.0,
        "the repeat waited the delay: {starts:?}"
    );
    // Rows stay as last known throughout: once the row is known, no
    // replacement drops it, an empty one included.
    let mut known = false;
    for event in &seen.all[..before_stop] {
        match change_of(event) {
            Some(Change::Replace { rows, .. }) => {
                assert!(rows.len() == 1 || (!known && rows.is_empty()), "{rows:?}");
                known |= rows.len() == 1;
            }
            Some(Change::Remove { .. }) => panic!("a removal across the restart"),
            _ => {}
        }
    }
    assert!(known, "the row was never live");
}

#[test]
fn fast_executable_replacement_retires_the_pending_activity_state() {
    let name = "codex/example/review";
    let run = "run-with-pending-input";
    let key = format!("run:{run}");
    let row = [(run, name)];
    let summary = |rev, pending| {
        json!({
            "t":"state", "topic":"activity", "key":key, "rev":rev,
            "value":{"run_id":run,"conversation_id":"saved-conversation","previous_message_pending":pending}
        })
    };
    let replaced =
        json!({"t":"error","code":"hgs_replaced","fatal":true,"message":"Executable replaced"});
    let fake = FakeHgs::new(
        "stream_replaced_activity",
        json!({"":{"runs":[
            [{"lines":[hello("fixture"), catalog(&row)]},{"await_file":"first-state"},
             {"lines":[summary(7, true)]},{"await_file":"replace"},{"lines":[replaced]}],
            [{"lines":[hello("fixture"), catalog(&row)]},{"await_file":"second-state"},
             {"lines":[summary(1, false)]},{"serve":true}]
        ]}}),
    );
    let (tx, rx) = channel();
    let mut seen = Seen::new(rx);
    let timing = Timing {
        silence: common::WAIT,
        ..quick()
    };
    let handle = stream::spawn(&fake.path(), &ComputerId::local(), timing, tx);
    seen.until("the first watch", live);
    assert_eq!(
        handle
            .follow(
                SessionRef {
                    name: name.into(),
                    run_id: Some(run.into()),
                    conversation_id: Some("saved-conversation".into()),
                },
                None,
                100
            )
            .unwrap(),
        key
    );
    fake.touch("first-state");
    let initial = seen.until("the old watch's pending state", |event| {
        matches!(change_of(event), Some(Change::Activity { key: route, update: ActivityUpdate::State { rev: 7, .. }, .. }) if route == &key)
    });
    fake.touch("replace");
    seen.until_from(initial + 1, "the new watch before its first state", live);
    fake.touch("second-state");
    let fresh = seen.until_from(initial + 1, "the new watch's cleared state", |event| {
        matches!(change_of(event), Some(Change::Activity { key: route, update: ActivityUpdate::State { rev: 1, .. }, .. }) if route == &key)
    });
    handle.stop();
    let events = &seen.all[initial..=fresh];
    assert!(!events.iter().any(|event| reconnecting(event, 1)));
    let mut coalescer = Coalescer::new();
    let mut activity = Vec::new();
    for change in events.iter().filter_map(change_of) {
        coalescer.push(change.clone());
        activity.extend(coalescer.take().activity);
    }
    let order: Vec<_> = activity
        .iter()
        .filter(|out| out.key == key)
        .map(|out| match out.kind.as_str() {
            "connection" => out.payload["ready"].clone(),
            "state" => out.payload["rev"].clone(),
            other => panic!("unexpected Activity frame {other}"),
        })
        .collect();
    assert_eq!(order, [json!(7), json!(false), json!(true), json!(1)]);
    assert_eq!(
        activity.last().unwrap().payload["value"]["previous_message_pending"],
        false
    );
}

#[test]
fn a_silent_stream_restarts() {
    let fake = FakeHgs::new(
        "stream_silent",
        json!({"": {"runs": [[{"lines": [hello("workstation")]}, {"await_file": "never"}]]}}),
    );
    let (tx, rx) = channel();
    let mut seen = Seen::new(rx);
    let timing = Timing {
        silence: Duration::from_millis(300),
        ..quick()
    };
    let handle = stream::spawn(&fake.path(), &ComputerId::local(), timing, tx);
    seen.until("reconnecting after silence", |event| reconnecting(event, 1));
    common::eventually("a second stream", || {
        fake.runs("", &["watch", "--json"]).len() >= 2
    });
    handle.stop();
}

#[test]
fn a_computer_without_the_marker_is_unsupported_and_never_watched() {
    let fake = FakeHgs::new(
        "stream_unsupported",
        json!({"": {"marker": false, "runs": [[{"serve": true}]]}}),
    );
    let (tx, rx) = channel();
    let mut seen = Seen::new(rx);
    let timing = Timing {
        reprobe: Duration::from_millis(50),
        ..quick()
    };
    let handle = stream::spawn(&fake.path(), &ComputerId::local(), timing, tx);
    seen.until("unsupported", |event| {
        change_of(event).and_then(|change| status_of(change, &ComputerId::local()))
            == Some(ComputerStatus::Unsupported)
    });
    common::eventually("a second probe", || fake.runs("", &["-h"]).len() >= 2);
    let session = SessionRef {
        name: "claude/sample-project/review".into(),
        ..SessionRef::default()
    };
    // A follow waits for a stream that never starts.
    assert!(handle.follow(session, None, 100).is_ok());
    handle.stop();
    assert!(fake.runs("", &["watch", "--json"]).is_empty());
    assert!(fake.stdin("").is_empty());
    assert!(!seen.all.iter().any(live));
}

#[test]
fn a_failing_probe_backs_off_without_a_stream() {
    let fake = FakeHgs::new("stream_probe_fails", json!({"": {"probe_exit": 3}}));
    let (tx, rx) = channel();
    let mut seen = Seen::new(rx);
    let handle = stream::spawn(&fake.path(), &ComputerId::local(), quick(), tx);
    seen.until("the second failure", |event| reconnecting(event, 2));
    handle.stop();
    assert!(fake.runs("", &["watch", "--json"]).is_empty());
}

#[test]
fn probes_read_the_marker_of_the_selected_computer() {
    let fake = FakeHgs::new(
        "stream_probe",
        json!({"": {}, "studio": {"marker": false}, "build-01": {"probe_exit": 1}}),
    );
    let wait = Duration::from_secs(10);
    assert_eq!(
        stream::probe(&fake.path(), &ComputerId::local(), wait),
        Probe::Supported
    );
    assert_eq!(
        stream::probe(&fake.path(), &ComputerId::from("studio"), wait),
        Probe::Unsupported
    );
    assert!(matches!(
        stream::probe(&fake.path(), &ComputerId::from("build-01"), wait),
        Probe::Failed(_)
    ));
    assert!(matches!(
        stream::probe(&fake.dir.join("missing"), &ComputerId::local(), wait),
        Probe::Failed(_)
    ));
    assert_eq!(fake.runs("studio", &["-h"]).len(), 1);
}

#[test]
fn confirmed_notification_preferences_reach_the_row_before_the_next_listing() {
    let preferences = |muted: bool, revision: i64| {
        json!({"conversation_id": "conversation", "muted": muted, "revision": revision, "suppressed": {
            "reply_id": null, "attention_signature": null, "optional_question_ids": [],
            "main_attention": null, "child_attention": {}}})
    };
    let row = json!({"name": "codex/project/session", "cmd": "codex", "run_id": "run",
        "conversation_id": "conversation", "tracked": true, "phase": "idle", "activity": "idle",
        "notification_preferences": preferences(false, 2)});
    let catalog = json!({"t": "snapshot", "topic": "catalog", "items": [{"key": "run:run", "row": row}],
        "page": 0, "last": true, "cursor": 1});
    let fake = FakeHgs::new(
        "notifications_apply",
        json!({"": {"runs": [[{"lines": [hello("workstation"), catalog]}, {"serve": true}]]}}),
    );
    let (tx, rx) = channel();
    let mut seen = Seen::new(rx);
    let handle = stream::spawn(&fake.path(), &ComputerId::local(), quick(), tx);
    seen.until("live", live);
    let target = zerus_client_core::Target {
        computer: String::new(),
        name: "codex/project/session".into(),
        run_id: "run".into(),
        conversation_id: "conversation".into(),
    };
    assert!(handle.apply_notifications(target, preferences(true, 3)));
    seen.until("the muted row", |event| {
        matches!(change_of(event), Some(Change::Upsert { key, row, .. })
            if key == "run:run" && row.muted && row.notification_revision == Some(3))
    });
    handle.stop();
}
