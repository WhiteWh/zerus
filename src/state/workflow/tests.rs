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

/// The canvas layout and role bindings ride with the draft; the designer
/// asks the chat's agent and keeps its proposal for the person; a project
/// keeps named templates; a run can be stopped, a held list resumed and an
/// unknown delivery settled by the person.
#[test]
fn designer_templates_bindings_and_run_control_go_through_the_journal() {
    if lore().is_none() {
        eprintln!("skipped: no lore binary on this computer");
        return;
    }
    use super::super::teams::dispatcher::{fake_output, set_fake_hgs};
    let dir = tempfile::tempdir().unwrap();
    std::env::set_var("LORE_CACHE", dir.path().join("cache"));
    super::super::with_test_state_root(dir.path(), || {
        let name = "claude/example/design";
        let helper = "codex/example/helper";
        for (session, id, run) in [(name, "33333333-3333-4333-8333-333333333333", "run-3"), (helper, "44444444-4444-4444-8444-444444444444", "run-4")] {
            let mut record = json!({"version":1,"name":session,"agent":"claude","run_id":run,
                "session_id":id,"conversation_id":format!("conv-{run}"),"state":"running"});
            super::super::write(&mut record).unwrap();
        }
        let run = |op: &str, extra: Value| {
            let mut input = json!({"session": name});
            input.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            super::run(op, &input)
        };
        let definition = json!({"schema":1,"revision":0,"nodes":[
            {"id":"start","label":"","kind":{"type":"start"}},
            {"id":"analyse","label":"Analyse","kind":{"type":"agent","role":"analyst","outcomes":["listed"]}},
            {"id":"each","label":"Each","kind":{"type":"for_each","input":"analyse","field":"list","max_items":1}},
            {"id":"try","label":"Try","parent":"each","kind":{"type":"agent","role":"engineer","outcomes":["done"]}},
            {"id":"finish","label":"","kind":{"type":"finish"}}],
            "edges":[{"from":"start","outcome":"next","to":"analyse"},{"from":"analyse","outcome":"listed","to":"each"},
            {"from":"each","outcome":"enter","to":"try"},{"from":"each","outcome":"done","to":"finish"},{"from":"try","outcome":"done","to":"each"}]});
        let layout = json!({"try": {"x": 40, "y": 80}});
        let saved = run("draft-save", json!({"definition": definition, "layout": layout, "executors": {"engineer": helper}, "heads": []})).unwrap();
        assert_eq!(saved["problems"], json!([]));
        let draft = run("draft-get", json!({})).unwrap();
        assert_eq!((draft["layout"].clone(), draft["executors"]["engineer"].clone()), (layout, json!(helper)));
        assert!(run("draft-save", json!({"definition": definition, "executors": {"engineer": 5}, "heads": draft["heads"]})).is_err());

        // Templates: by name in the session's store, a second save of the name refused.
        let tpl = run("template-save", json!({"name": "Try each idea", "description": "One at a time", "definition": definition})).unwrap();
        assert_eq!(tpl["key"], "try-each-idea");
        assert!(run("template-save", json!({"name": "Try each idea", "definition": definition})).unwrap_err().to_string().contains("exists"));
        let listed = run("template-list", json!({})).unwrap();
        assert_eq!((listed["templates"][0]["key"].clone(), listed["templates"][0]["steps"].clone()), (json!("try-each-idea"), json!(5)));
        assert_eq!(run("template-get", json!({"key": "try-each-idea"})).unwrap()["definition"]["nodes"][2]["kind"]["type"], "for_each");

        // The designer: the request goes to the chat's agent once, the answer is a proposal.
        let sends = std::rc::Rc::new(std::cell::RefCell::new(Vec::<(String, Value)>::new()));
        let seen = sends.clone();
        set_fake_hgs(Some(Box::new(move |_, args: &[&str], input: Option<&Value>| {
            seen.borrow_mut().push((args[1].to_owned(), input.cloned().unwrap_or_default()));
            Ok(fake_output(0, r#"{"status":"submitted"}"#, ""))
        })));
        let asked = run("design", json!({"text": "Try each idea twice", "selection": ["try"]})).unwrap();
        assert_eq!(asked["delivery"], "delivered");
        {
            let sends = sends.borrow();
            let text = sends[0].1["text"].as_str().unwrap();
            assert_eq!(sends[0].0, name);
            assert!(text.contains("Try each idea twice") && text.contains("Selected steps: try") && text.contains("propose --json") && text.contains("for_each"), "{text}");
        }
        let request = asked["id"].as_str().unwrap().to_owned();
        let mut proposed = definition.clone();
        proposed["nodes"][3]["label"] = json!("Try twice");
        let answer = super::run("propose", &json!({"session": name, "request": request, "summary": "Renamed the step", "definition": proposed})).unwrap();
        assert_eq!(answer["problems"], json!([]));
        let thread = run("design-get", json!({})).unwrap();
        let items = thread["items"].as_array().unwrap();
        assert_eq!((items.len(), items[0]["who"].clone(), items[1]["proposal"]["status"].clone()), (2, json!("person"), json!("open")));
        assert_eq!(items[1]["proposal"]["base"]["nodes"][3]["label"], "Try", "the base is the draft the request saw");
        let decided = run("proposal-decide", json!({"proposal": answer["id"], "decision": "accepted", "heads": thread["heads"]})).unwrap();
        assert!(run("proposal-decide", json!({"proposal": answer["id"], "decision": "rejected", "heads": decided["heads"]})).unwrap_err().to_string().contains("accepted already"));
        assert!(super::run("propose", &json!({"session": name, "summary": ""})).is_err(), "a proposal says what it changes");

        // A run: the engineer role goes to the bound session; a list too long holds.
        let applied = run("apply", json!({"draft_heads": draft["heads"]})).unwrap();
        let on = run("enable", json!({"enabled": true, "heads": applied["heads"]})).unwrap();
        let started = run("start", json!({"request": "Try ideas", "heads": on["heads"]})).unwrap();
        let id = started["run"].as_str().unwrap().to_owned();
        let listed = run("report", json!({"run": id, "node": "analyse", "outcome": "listed", "result": {"list": [{"idea": "a"}, {"idea": "b"}]}, "heads": started["heads"]})).unwrap();
        assert_eq!(listed["next"]["next"], "ask_person");
        let resumed = run("resume", json!({"run": id, "heads": listed["heads"]})).unwrap();
        assert_eq!(resumed["next"]["node"], "try");
        let shown = run("show", json!({})).unwrap();
        assert_eq!((shown["run"]["lists"]["each"]["count"].clone(), shown["run"]["lists"]["each"]["item"]["idea"].clone()), (json!(1), json!("a")));
        assert_eq!(shown["attachment"]["definition"]["nodes"].as_array().unwrap().len(), 5);
        let sent = run("execute", json!({"run": id, "heads": resumed["heads"]})).unwrap();
        assert_eq!(sent["delivery"], "delivered");
        {
            let sends = sends.borrow();
            let (target, body) = sends.last().unwrap();
            assert_eq!((target.as_str(), body["expected_run_id"].clone()), (helper, json!("run-4")), "the engineer's bound session");
            let text = body["text"].as_str().unwrap();
            assert!(text.contains("Item 1 of 1 in each") && text.contains(r#""idea":"a""#) && text.contains(name), "{text}");
        }
        set_fake_hgs(None);

        // The person settles a delivery whose outcome is unknown.
        let place = super::Place::of(&json!({"session": name})).unwrap();
        let key = format!("{id}/v000002");
        let visit = place.ledger.get("workflow-visit", &key).unwrap().unwrap();
        let attempt = visit.set["attempt"].as_str().unwrap().to_owned();
        assert!(run("delivery", json!({"run": id, "visit": 2, "attempt": attempt, "arrived": false})).unwrap_err().to_string().contains("already known"));
        let mut unsure = visit.set.clone();
        unsure.insert("delivery".into(), json!("uncertain: timed out"));
        place.ledger.write("workflow-visit", &key, unsure, &visit.heads).unwrap();
        let lost = run("delivery", json!({"run": id, "visit": 2, "attempt": attempt, "arrived": false})).unwrap();
        assert!(lost["delivery"].as_str().unwrap().starts_with("refused"));

        // Stopped: no report moves it, and a new run may start.
        let stopped = run("stop", json!({"run": id, "heads": resumed["heads"]})).unwrap();
        assert_eq!(stopped["next"]["next"], "stopped");
        assert!(run("report", json!({"run": id, "node": "try", "outcome": "done", "heads": stopped["heads"]})).is_err());
        let attachment = run("show", json!({})).unwrap()["attachment"]["heads"].clone();
        run("start", json!({"request": "Again", "heads": attachment})).unwrap();
    });
    std::env::remove_var("LORE_CACHE");
}

/// Reading a chat's workflow (the chat's status panel does it on every
/// selection) creates no store and declares nothing; the first write does.
#[test]
fn reads_before_the_first_write_create_nothing() {
    if lore().is_none() {
        eprintln!("skipped: no lore binary on this computer");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    std::env::set_var("LORE_CACHE", dir.path().join("cache"));
    super::super::with_test_state_root(dir.path(), || {
        let name = "claude/example/reader";
        let mut record = json!({"version":1,"name":name,"agent":"claude","run_id":"run-5",
            "session_id":"55555555-5555-4555-8555-555555555555","conversation_id":"","state":"running"});
        super::super::write(&mut record).unwrap();
        for op in ["show", "draft-get", "design-get", "template-list"] {
            let reply = super::run(op, &json!({"session": name})).unwrap_or_else(|error| panic!("{op}: {error:#}"));
            assert!(reply.get("attachment").map_or(true, Value::is_null), "{op}: {reply}");
        }
        assert!(super::run("template-get", &json!({"session": name, "key": "x"})).is_err());
        assert!(!super::local_store().exists(), "a read created the local workflow store");
        let fixture: Value = serde_json::from_str(include_str!("../../../crates/workflow/fixtures/measurement-loop.json")).unwrap();
        super::run("draft-save", &json!({"session": name, "definition": fixture, "heads": []})).unwrap();
        assert!(super::local_store().join("lore.toml").is_file());
        assert_eq!(super::run("draft-get", &json!({"session": name})).unwrap()["definition"]["nodes"][1]["id"], "measure-loop");
    });
    std::env::remove_var("LORE_CACHE");
}

#[test]
fn a_role_binding_is_one_of_four_ways_and_is_checked() {
    use super::roles::{launch_args, parse, validate, Mode, Spec};
    assert_eq!(parse(None).mode, Mode::Chat);
    assert_eq!(parse(Some(&json!("codex/example/helper"))).mode, Mode::Session("codex/example/helper".into()));
    assert_eq!(parse(Some(&json!({"mode": "chat-clean", "persona": " Careful "}))).persona, "Careful");
    let fresh = parse(Some(&json!({"mode": "new", "agent": "claude", "model": "opus", "effort": "high"})));
    assert_eq!(fresh.mode, Mode::New(Spec { agent: "claude".into(), account: String::new(), model: "opus".into(), effort: "high".into() }));
    assert!(validate("auditor", &json!({"mode": "new", "agent": "codex", "persona": "Strict."})).is_ok());
    for refused in [json!({"mode": "new"}), json!({"mode": "session"}), json!({"mode": "bogus"}), json!({"mode": "chat", "colour": "red"}),
        json!({"mode": "new", "agent": "rm -rf"}), json!({"mode": "chat", "persona": "x".repeat(4001)}), json!(5)] {
        assert!(validate("auditor", &refused).is_err(), "{refused}");
    }
    let spec = Spec { agent: "codex".into(), account: "work".into(), model: "gpt-x".into(), effort: "high".into() };
    let args = launch_args(&spec, "/srv/example", "wf-auditor", "L1", "Ready?");
    assert_eq!(args, ["codex", "/srv/example", "--new", "-n", "wf-auditor", "--launch-id", "L1", "-d", "--account", "work",
        "--", "--model", "gpt-x", "-c", "model_reasoning_effort=\"high\"", "Ready?"]);
    let open = Spec { agent: "opencode".into(), account: String::new(), model: "local/qwen".into(), effort: "max".into() };
    assert_eq!(launch_args(&open, "/srv/example", "wf-dev", "L2", "Ready?"),
        ["opencode", "/srv/example", "--new", "-n", "wf-dev", "--launch-id", "L2", "--model", "local/qwen", "--effort", "max"]);
}

#[test]
fn roles_run_in_a_cleared_chat_or_their_own_new_session_and_a_role_reviews() {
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
        let name = "claude/example/roles";
        let auditor = "codex/example/wf-auditor";
        let mut record = json!({"version":1,"name":name,"agent":"claude","run_id":"run-5","cwd":folder.display().to_string(),
            "session_id":"55555555-5555-4555-8555-555555555555","conversation_id":"conv-5","state":"running"});
        super::super::write(&mut record).unwrap();
        let run = |op: &str, extra: Value| {
            let mut input = json!({"session": name});
            input.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            super::run(op, &input)
        };
        let definition = json!({"schema":1,"revision":0,"nodes":[
            {"id":"start","label":"","kind":{"type":"start"}},
            {"id":"work","label":"Work","kind":{"type":"agent","role":"engineer","outcomes":["done"]}},
            {"id":"check","label":"Check","kind":{"type":"review","reviewer":{"type":"role","role":"auditor"},"outcomes":["accept","return"]}},
            {"id":"finish","label":"","kind":{"type":"finish"}}],
            "edges":[{"from":"start","outcome":"next","to":"work"},{"from":"work","outcome":"done","to":"check"},
            {"from":"check","outcome":"accept","to":"finish"},{"from":"check","outcome":"return","to":"work"}]});
        let executors = json!({"engineer": {"mode": "chat-clean", "persona": "Careful engineer."},
            "auditor": {"mode": "new", "agent": "codex", "model": "gpt-x", "effort": "high", "persona": "Strict auditor."}});
        assert!(run("draft-save", json!({"definition": definition, "executors": {"auditor": {"mode": "new"}}, "heads": []})).is_err());
        let saved = run("draft-save", json!({"definition": definition, "executors": executors, "heads": []})).unwrap();
        let applied = run("apply", json!({"draft_heads": saved["heads"]})).unwrap();
        let on = run("enable", json!({"enabled": true, "heads": applied["heads"]})).unwrap();
        let started = run("start", json!({"request": "Make it right", "heads": on["heads"]})).unwrap();
        let id = started["run"].as_str().unwrap().to_owned();

        let calls = std::rc::Rc::new(std::cell::RefCell::new(Vec::<(Vec<String>, Value)>::new()));
        let seen = calls.clone();
        let launched = std::rc::Rc::new(std::cell::RefCell::new(String::new()));
        let launch = launched.clone();
        set_fake_hgs(Some(Box::new(move |_, args: &[&str], input: Option<&Value>| {
            seen.borrow_mut().push((args.iter().map(|arg| arg.to_string()).collect(), input.cloned().unwrap_or_default()));
            Ok(match args[0] {
                "clear-context" => fake_output(0, r#"{"status":"confirmed"}"#, ""),
                "send" => fake_output(0, r#"{"status":"submitted"}"#, ""),
                "codex" => {
                    *launch.borrow_mut() = args[args.iter().position(|arg| *arg == "--launch-id").unwrap() + 1].to_owned();
                    fake_output(0, "", "")
                }
                "ls" => fake_output(0, &json!([{"sessions": [{"name": auditor, "launch_id": launch.borrow().clone(), "run_id": "run-6",
                    "conversation_id": "conv-6", "state": "running", "activity": "idle", "phase": "idle"}]}]).to_string(), ""),
                other => panic!("unexpected hgs {other}"),
            })
        })));
        // The engineer: the chat's context is cleared, then the step arrives with the persona.
        let sent = run("execute", json!({"run": id, "heads": started["heads"]})).unwrap();
        assert_eq!(sent["delivery"], "delivered", "{sent}");
        {
            let calls = calls.borrow();
            assert_eq!((calls[0].0[0].as_str(), calls[0].0[1].as_str(), calls[0].1["expected_conversation_id"].clone()), ("clear-context", name, json!("conv-5")));
            assert_eq!(calls[1].0, ["send", name, "--json"]);
            assert!(calls[1].1["text"].as_str().unwrap().contains("You are engineer: Careful engineer."));
        }
        let done = run("report", json!({"run": id, "node": "work", "outcome": "done", "result": {"patch": "p1"}, "heads": started["heads"]})).unwrap();
        assert_eq!(done["next"]["node"], "check");

        // The auditor: its own session is started once, then judges the work it is shown.
        let mut started_record = json!({"version":1,"name":auditor,"agent":"codex","run_id":"run-6","cwd":folder.display().to_string(),
            "session_id":"66666666-6666-4666-8666-666666666666","conversation_id":"conv-6","state":"running"});
        super::super::write(&mut started_record).unwrap();
        let reviewed = run("execute", json!({"run": id, "heads": done["heads"]})).unwrap();
        assert_eq!(reviewed["delivery"], "delivered", "{reviewed}");
        {
            let calls = calls.borrow();
            let start = calls.iter().find(|(args, _)| args[0] == "codex").expect("the auditor's session started");
            assert_eq!(&start.0[..7], ["codex", folder.display().to_string().as_str(), "--new", "-n", "wf-auditor", "--launch-id", launched.borrow().as_str()]);
            assert!(start.0.contains(&"gpt-x".to_owned()) && start.0.contains(&"model_reasoning_effort=\"high\"".to_owned()), "{:?}", start.0);
            let (args, body) = calls.last().unwrap();
            assert_eq!(args, &["send", auditor, "--json"]);
            let text = body["text"].as_str().unwrap();
            assert!(text.contains("Strict auditor.") && text.contains("Judge the work of step \"Work\"") && text.contains(r#""patch":"p1""#)
                && text.contains("Results so far") && text.contains("return"), "{text}");
        }
        let shown = run("show", json!({})).unwrap();
        assert_eq!(shown["roles"]["auditor"], auditor);
        set_fake_hgs(None);
        let verdict = run("report", json!({"run": id, "node": "check", "outcome": "accept", "result": {"reason": "Fine", "by": "auditor"}, "heads": done["heads"]})).unwrap();
        assert_eq!(verdict["next"]["next"], "finished");
    });
    std::env::remove_var("LORE_CACHE");
}
