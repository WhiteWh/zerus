use super::ledger::{self, Ledger, WriteError};
use serde_json::{json, Map, Value};
use std::path::PathBuf;

const BASE: &str = "version = 1\ndir = \"lore\"\nareas = []\n\n[commit]\nmode = \"none\"\n\n[embed]\nprovider = \"none\"\n";

/// The lore binary these tests drive, when this computer has one.
fn lore() -> Option<PathBuf> {
    super::super::teams::lore_sync::lore_bin()
}

fn set(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap()
}

#[test]
fn the_kinds_are_declared_once_and_keep_what_a_store_already_has() {
    let first = ledger::with_kinds(BASE).unwrap();
    assert!(first.contains("[ledger.kinds.workflow-run]"), "{first}");
    assert!(first.contains("dir = \"ledger\""));
    assert_eq!(ledger::with_kinds(&first).unwrap(), first, "declaring twice changes nothing");
    let own = format!("{BASE}\n[ledger]\ndir = \"journals\"\n\n[ledger.kinds.item]\nlabel = \"string\"\n");
    let merged = ledger::with_kinds(&own).unwrap();
    assert!(merged.contains("dir = \"journals\"") && merged.contains("[ledger.kinds.item]"), "{merged}");
}

#[test]
fn a_write_names_the_heads_it_read_and_a_stale_one_writes_nothing() {
    let Some(bin) = lore() else {
        eprintln!("skipped: no lore binary on this computer");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("store/lore")).unwrap();
    std::fs::write(dir.path().join("store/lore.toml"), ledger::with_kinds(BASE).unwrap()).unwrap();
    let ledger = Ledger { bin, store: dir.path().join("store"), pending: dir.path().join("pending.jsonl") };
    let cache = dir.path().join("cache");
    std::env::set_var("LORE_CACHE", &cache);

    assert_eq!(ledger.get("workflow-attachment", "s1").unwrap(), None);
    let first = ledger
        .write("workflow-attachment", "s1", set(json!({"session": "s1", "revision": 1, "enabled": false, "run": ""})), &[])
        .unwrap();
    let entry = ledger.get("workflow-attachment", "s1").unwrap().unwrap();
    assert_eq!(entry.heads, [first.clone()]);
    assert_eq!(entry.set["enabled"], false);

    // A writer that read before the first line is refused, and nothing moves.
    let stale = ledger.write("workflow-attachment", "s1", set(json!({"enabled": true})), &[]);
    assert!(matches!(stale, Err(WriteError::Stale)), "{stale:?}");
    assert_eq!(ledger.get("workflow-attachment", "s1").unwrap().unwrap().heads, [first.clone()]);

    let second = ledger.write("workflow-attachment", "s1", set(json!({"enabled": true})), &[first]).unwrap();
    let entry = ledger.get("workflow-attachment", "s1").unwrap().unwrap();
    assert_eq!((entry.heads, entry.set["enabled"].clone(), entry.set["revision"].clone()), (vec![second], json!(true), json!(1)));

    for visit in [2, 1] {
        ledger
            .write("workflow-visit", &format!("r1/v{visit:06}"), set(json!({"run": "r1", "visit": visit, "node": "measure"})), &[])
            .unwrap();
    }
    let visits = ledger.find("workflow-visit", "run", "r1").unwrap();
    assert_eq!(visits.iter().map(|(key, _)| key.as_str()).collect::<Vec<_>>(), ["r1/v000001", "r1/v000002"]);
    std::env::remove_var("LORE_CACHE");
}

/// The whole first slice through the operations, on this computer's local
/// workflow store: draft, apply (off), enable, start, two reports, show.
#[test]
fn a_session_runs_its_attached_workflow_through_the_journal() {
    if lore().is_none() {
        eprintln!("skipped: no lore binary on this computer");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    std::env::set_var("LORE_CACHE", dir.path().join("cache"));
    super::super::with_test_state_root(dir.path(), || {
        let name = "codex/example/workflow";
        let mut record = json!({"version":1,"name":name,"agent":"codex","run_id":"run-1",
            "session_id":"11111111-1111-4111-8111-111111111111","conversation_id":"","state":"running"});
        super::super::write(&mut record).unwrap();
        let run = |op: &str, extra: Value| {
            let mut input = json!({"session": name});
            input.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            super::run(op, &input).unwrap_or_else(|error| panic!("{op}: {error:#}"))
        };
        let fixture: Value = serde_json::from_str(include_str!("../../../crates/workflow/fixtures/measurement-loop.json")).unwrap();
        assert_eq!(run("draft-get", json!({}))["definition"], Value::Null);
        let saved = run("draft-save", json!({"definition": fixture, "heads": []}));
        assert_eq!(saved["problems"], json!([]));
        // A second editor that read the empty draft is refused.
        let stale = super::run("draft-save", &json!({"session": name, "definition": fixture, "heads": []}));
        assert!(stale.unwrap_err().to_string().contains("changed meanwhile"));

        let applied = run("apply", json!({"draft_heads": saved["heads"]}));
        assert_eq!((applied["revision"].clone(), applied["enabled"].clone()), (json!(1), json!(false)));
        let off = super::run("start", &json!({"session": name, "request": "Speed up", "heads": applied["heads"]}));
        assert!(off.unwrap_err().to_string().contains("off"), "an attachment starts off");
        let on = run("enable", json!({"enabled": true, "heads": applied["heads"]}));
        let started = run("start", json!({"request": "Speed up the import", "heads": on["heads"]}));
        assert_eq!(started["next"]["node"], "measure");
        let id = started["run"].as_str().unwrap().to_owned();

        let hot = run("report", json!({"run": id, "node": "measure", "outcome": "ok",
            "result": {"interval_ms": 40, "share": 0.2}, "heads": started["heads"]}));
        assert_eq!(hot["next"]["node"], "fix");
        // A late duplicate of the same report moves nothing.
        assert!(super::run("report", &json!({"session": name, "run": id, "node": "measure", "outcome": "ok", "heads": started["heads"]})).is_err());

        let shown = run("show", json!({}));
        assert_eq!(shown["attachment"]["enabled"], true);
        assert_eq!(shown["run"]["next"]["node"], "fix");
        assert_eq!(shown["run"]["visit_total"], 2);
        let visits = shown["run"]["visits"].as_array().unwrap();
        assert_eq!(visits[0]["visit"]["outcome"], "ok");
        assert_eq!(visits[0]["visit"]["result"]["share"], 0.2);
        assert_eq!(visits[1]["visit"]["node"], "fix");
        assert_eq!(shown["run"]["iterations"]["measure-loop"], 1);
        // Another run cannot start while this one is active.
        let busy = super::run("start", &json!({"session": name, "request": "again", "heads": shown["attachment"]["heads"]}));
        assert!(busy.unwrap_err().to_string().contains("still active"));

        // A crash after the visit's write and before the run's: the same
        // report with the same run heads finishes it, without a second line.
        let place = super::Place::of(&json!({"session": name})).unwrap();
        let key = format!("{id}/v000002");
        let visit = place.ledger.get("workflow-visit", &key).unwrap().unwrap();
        let mut reported = visit.set.clone();
        reported.insert("outcome".into(), json!("done"));
        reported.insert("result".into(), json!({}));
        place.ledger.write("workflow-visit", &key, reported, &visit.heads).unwrap();
        let other = super::run("report", &json!({"session": name, "run": id, "node": "fix", "outcome": "blocked", "heads": hot["heads"]}));
        assert!(other.unwrap_err().to_string().contains("already reported done"));
        let resumed = run("report", json!({"run": id, "node": "fix", "outcome": "done", "heads": hot["heads"]}));
        assert_eq!(resumed["next"]["node"], "measure");
        assert_eq!(run("show", json!({}))["run"]["visit_total"], 3);

        // A result measured at a commit the store does not hold stays in the journal only.
        let clear = run("report", json!({"run": id, "node": "measure", "outcome": "ok",
            "result": {"interval_ms": 5, "share": 0.01, "commit": "0123456789abcdef0123456789abcdef01234567"}, "heads": resumed["heads"]}));
        assert_eq!((clear["next"]["node"].clone(), clear["record"].clone()), (json!("review"), json!("")));
        assert!(clear["note"].as_str().unwrap_or_default().contains("CodeLore"), "{clear}");

        // The person's verdict is a CodeLore decision citing the run.
        let verdict = run("report", json!({"run": id, "node": "review", "outcome": "accept",
            "result": {"reason": "Import is 30% faster"}, "heads": clear["heads"]}));
        assert_eq!(verdict["next"]["next"], "finished");
        let record = verdict["record"].as_str().unwrap().to_owned();
        assert!(!record.is_empty(), "{verdict}");
        let shown = std::process::Command::new(lore().unwrap()).arg("-C").arg(&place.ledger.store)
            .args(["--json", "show", &record]).output().unwrap();
        let shown: Value = serde_json::from_slice(&shown.stdout).unwrap();
        let text = shown.to_string();
        assert!(text.contains("\"decision\"") && text.contains("Import is 30% faster") && text.contains(&id[..8]), "{text}");
        // The run is over: a new one may start.
        let attachment = run("show", json!({}))["attachment"]["heads"].clone();
        run("start", json!({"request": "Again", "heads": attachment}));

        // The local store is a private repository: every write is committed.
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git").arg("-C").arg(&place.ledger.store).args(args).output().unwrap();
            String::from_utf8_lossy(&out.stdout).into_owned()
        };
        assert!(place.ledger.store.join(".git").exists(), "the local store is its own repository");
        assert_eq!(git(&["status", "--porcelain", "--", "ledger", "lore"]), "", "nothing left uncommitted");
        assert!(git(&["log", "--format=%s"]).contains("lore: Session Workflow report"));
    });
    std::env::remove_var("LORE_CACHE");
}
