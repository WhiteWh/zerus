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
        // A display name the desktop passes picks no store: the session's
        // catalog project does, else this computer's workflow store.
        let named = run("show", json!({"project": "example"}));
        assert!(named["store"].as_str().unwrap().replace('\\', "/").ends_with("lore/workflows"), "{named}");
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

        // A step not reached yet changes: revision 2 raises the threshold, and
        // the run moves to it where it stands.
        let mut edited = fixture.clone();
        edited["nodes"][3]["kind"]["rules"][0]["when"][1]["value"] = json!(0.15);
        let draft = run("draft-get", json!({}));
        let saved2 = run("draft-save", json!({"definition": edited, "heads": draft["heads"]}));
        let applied2 = run("apply", json!({"draft_heads": saved2["heads"]}));
        assert_eq!(applied2["revision"], 2);
        let moved = run("rebase", json!({"run": id, "heads": hot["heads"]}));
        assert_eq!((moved["revision"].clone(), moved["next"]["node"].clone()), (json!(2), json!("fix")));
        assert_eq!(run("show", json!({}))["run"]["revision"], 2);
        let hot = json!({"heads": moved["heads"]});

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
        // Revision 2 was applied with execution off: on again, then a new run.
        let attachment = run("show", json!({}))["attachment"]["heads"].clone();
        let on = run("enable", json!({"enabled": true, "heads": attachment}));
        run("start", json!({"request": "Again", "heads": on["heads"]}));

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

/// A command step runs in the session's folder and reports by its exit; an
/// agent step is delivered once as a guarded message, again only after a
/// refusal that reached nothing.
#[test]
fn execute_runs_a_command_and_delivers_an_agent_step_once() {
    if lore().is_none() {
        eprintln!("skipped: no lore binary on this computer");
        return;
    }
    use super::super::teams::dispatcher::{fake_output, set_fake_hgs};
    let dir = tempfile::tempdir().unwrap();
    std::env::set_var("LORE_CACHE", dir.path().join("cache"));
    let folder = dir.path().join("work");
    std::fs::create_dir_all(&folder).unwrap();
    super::super::with_test_state_root(dir.path(), || {
        let name = "claude/example/exec";
        let mut record = json!({"version":1,"name":name,"agent":"claude","run_id":"run-9","cwd":folder.display().to_string(),
            "session_id":"22222222-2222-4222-8222-222222222222","conversation_id":"conv-9","state":"running"});
        super::super::write(&mut record).unwrap();
        let run = |op: &str, extra: Value| {
            let mut input = json!({"session": name});
            input.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            super::run(op, &input)
        };
        #[cfg(windows)]
        let command = r#"echo {"share":0.5}"#;
        #[cfg(not(windows))]
        let command = r#"printf '%s\n' '{"share":0.5}'"#;
        let definition = json!({"schema":1,"revision":0,"nodes":[
            {"id":"start","label":"","kind":{"type":"start"}},
            {"id":"measure","label":"Measure","kind":{"type":"command","command":command,"outcomes":["ok","failed"]}},
            {"id":"fix","label":"Fix it","kind":{"type":"agent","role":"optimizer","instructions":"Make it faster.","outcomes":["done","blocked"]}},
            {"id":"finish","label":"","kind":{"type":"finish"}}],
            "edges":[{"from":"start","outcome":"next","to":"measure"},{"from":"measure","outcome":"ok","to":"fix"},
            {"from":"measure","outcome":"failed","to":"finish"},{"from":"fix","outcome":"done","to":"finish"},{"from":"fix","outcome":"blocked","to":"finish"}]});
        let saved = run("draft-save", json!({"definition": definition, "heads": []})).unwrap();
        let applied = run("apply", json!({"draft_heads": saved["heads"]})).unwrap();
        let on = run("enable", json!({"enabled": true, "heads": applied["heads"]})).unwrap();
        let started = run("start", json!({"request": "Faster", "heads": on["heads"]})).unwrap();
        let id = started["run"].as_str().unwrap().to_owned();

        let shown = run("show", json!({})).unwrap();
        let off = run("enable", json!({"enabled": false, "heads": shown["attachment"]["heads"]})).unwrap();
        assert!(run("execute", json!({"run": id, "heads": started["heads"]})).unwrap_err().to_string().contains("off"));
        run("enable", json!({"enabled": true, "heads": off["heads"]})).unwrap();
        let measured = run("execute", json!({"run": id, "heads": started["heads"]})).unwrap();
        assert_eq!((measured["outcome"].clone(), measured["next"]["node"].clone()), (json!("ok"), json!("fix")), "{measured}");
        let shown = run("show", json!({})).unwrap();
        let first = &shown["run"]["visits"][0]["visit"];
        assert_eq!((first["result"]["share"].clone(), first["result"]["exit"].clone(), first["delivery"].clone()), (json!(0.5), json!(0), json!("ran")));

        // The terminal holds a draft: refused, nothing reached the agent.
        let sends = std::rc::Rc::new(std::cell::RefCell::new(Vec::<Value>::new()));
        let seen = sends.clone();
        set_fake_hgs(Some(Box::new(move |_, args: &[&str], input: Option<&Value>| {
            assert_eq!(args, ["send", name, "--json"]);
            seen.borrow_mut().push(input.cloned().unwrap_or_default());
            Ok(if seen.borrow().len() == 1 { fake_output(1, "", "terminal has a draft, dialog, or unrecognized prompt") }
               else { fake_output(0, r#"{"status":"submitted"}"#, "") })
        })));
        let refused = run("execute", json!({"run": id, "heads": measured["heads"]})).unwrap();
        assert!(refused["delivery"].as_str().unwrap().starts_with("refused"), "{refused}");
        let delivered = run("execute", json!({"run": id, "heads": measured["heads"]})).unwrap();
        assert_eq!(delivered["delivery"], "delivered");
        let again = run("execute", json!({"run": id, "heads": measured["heads"]}));
        set_fake_hgs(None);
        assert!(again.unwrap_err().to_string().contains("already has attempt"));
        let sends = sends.borrow();
        assert_eq!(sends.len(), 2, "a delivered step is never sent again");
        assert_eq!((sends[1]["request_id"].clone(), sends[1]["expected_run_id"].clone(), sends[1]["expected_conversation_id"].clone()),
            (delivered["attempt"].clone(), json!("run-9"), json!("conv-9")));
        let text = sends[1]["text"].as_str().unwrap();
        assert!(text.contains("Make it faster.") && text.contains("hgs project workflow report --json") && text.contains(&id), "{text}");

        // The agent reports through the command it was given.
        let done = run("report", json!({"run": id, "node": "fix", "outcome": "done", "heads": measured["heads"]})).unwrap();
        assert_eq!(done["next"]["next"], "finished");
    });
    std::env::remove_var("LORE_CACHE");
}

#[test]
fn show_reads_only_the_pages_of_the_last_visits() {
    for (total, first, pages) in [(0, 1, 0..=0), (1, 1, 0..=0), (49, 1, 0..=0), (50, 1, 0..=1), (51, 2, 0..=1), (120, 71, 1..=2), (150, 101, 2..=3)] {
        let (got_first, got_pages) = super::last_pages(total);
        assert_eq!((got_first, got_pages.clone()), (first, pages), "total {total}");
        assert!(got_pages.count() <= 2);
        assert_eq!(total.saturating_sub(got_first) + 1, total.min(50).max(1));
    }
}
